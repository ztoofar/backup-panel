use bytes::Bytes;
use md5::{Digest, Md5};
use reqwest::multipart;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::error::Error;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tracing::{error, info, warn};
use walkdir::WalkDir;

use crate::config::{BaiduConfig, BaiduToken, DataStore, UploadFileResult};
use crate::state::{AppState, CancelToken, UploadProgress};

pub const CANCELLED_ERR: &str = "任务已被手动终止";

pub fn effective_chunk_size(cfg: &BaiduConfig) -> usize {
    let mb = match cfg.chunk_size_mb {
        16 => 16,
        32 => 32,
        _ => 4,
    };
    mb * 1024 * 1024
}

pub fn effective_concurrency(cfg: &BaiduConfig) -> usize {
    cfg.upload_concurrency.clamp(1, 8)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteFileItem {
    pub fs_id: u64,
    pub path: String,
    pub server_filename: String,
    pub size: u64,
    pub isdir: i32,
    pub server_mtime: i64,
}

fn format_err_chain(e: &dyn Error) -> String {
    let mut parts = vec![e.to_string()];
    let mut cur = e.source();
    while let Some(src) = cur {
        parts.push(src.to_string());
        cur = src.source();
    }
    parts.join(" -> ")
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn build_auth_url(cfg: &BaiduConfig) -> Result<String, String> {
    if cfg.client_id.trim().is_empty() {
        return Err("请先配置百度网盘 Client ID".into());
    }
    let redirect = if cfg.redirect_uri.trim().is_empty() {
        "oob"
    } else {
        cfg.redirect_uri.trim()
    };
    Ok(format!(
        "https://openapi.baidu.com/oauth/2.0/authorize?response_type=code&client_id={}&redirect_uri={}&scope=basic,netdisk",
        urlencoding::encode(cfg.client_id.trim()),
        urlencoding::encode(redirect),
    ))
}

pub async fn exchange_code(
    client: &reqwest::Client,
    cfg: &BaiduConfig,
    store: &DataStore,
    code: &str,
) -> Result<BaiduToken, String> {
    if cfg.client_id.trim().is_empty() || cfg.client_secret.trim().is_empty() {
        return Err("请先保存百度网盘 Client ID 与 Client Secret".into());
    }
    let redirect = if cfg.redirect_uri.trim().is_empty() {
        "oob"
    } else {
        cfg.redirect_uri.trim()
    };

    let resp = client
        .post("https://openapi.baidu.com/oauth/2.0/token")
        .query(&[
            ("grant_type", "authorization_code"),
            ("code", code.trim()),
            ("client_id", cfg.client_id.trim()),
            ("client_secret", cfg.client_secret.trim()),
            ("redirect_uri", redirect),
        ])
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("请求百度授权接口失败: {}", format_err_chain(&e)))?;

    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("授权失败 ({status}): {text}"));
    }

    let mut token: BaiduToken =
        serde_json::from_str(&text).map_err(|e| format!("解析 Token 失败: {e} | 原始响应: {text}"))?;
    token.timestamp = now_unix();
    store.save_token(&token)?;
    info!("百度网盘 OAuth 授权成功并已保存 Token");
    Ok(token)
}

async fn refresh_token(
    client: &reqwest::Client,
    cfg: &BaiduConfig,
    store: &DataStore,
    refresh_tok: &str,
) -> Result<BaiduToken, String> {
    let resp = client
        .post("https://openapi.baidu.com/oauth/2.0/token")
        .query(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_tok),
            ("client_id", cfg.client_id.trim()),
            ("client_secret", cfg.client_secret.trim()),
        ])
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("刷新 Token 请求失败: {}", format_err_chain(&e)))?;

    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("刷新 Token 失败 ({status}): {text}"));
    }

    let mut token: BaiduToken =
        serde_json::from_str(&text).map_err(|e| format!("解析刷新 Token 失败: {e}"))?;
    token.timestamp = now_unix();
    store.save_token(&token)?;
    info!("百度网盘 Token 刷新成功");
    Ok(token)
}

pub async fn get_valid_token(
    cfg: &BaiduConfig,
    state: &AppState,
) -> Result<BaiduToken, String> {
    let token = state
        .store
        .load_token()
        .ok_or_else(|| "尚未授权百度网盘，请在面板“百度网盘”中完成 OAuth 授权".to_string())?;

    if now_unix() - token.timestamp <= token.expires_in - 60 {
        return Ok(token);
    }

    // 串行化刷新，防止并发上传重复刷新导致竞态
    let _guard = state.token_refresh_lock.lock().await;
    let latest = state
        .store
        .load_token()
        .ok_or_else(|| "尚未授权百度网盘".to_string())?;
    if now_unix() - latest.timestamp <= latest.expires_in - 60 {
        return Ok(latest);
    }

    info!("百度网盘 Token 即将过期，正在自动刷新...");
    refresh_token(&state.direct_client, cfg, &state.store, &latest.refresh_token).await
}

pub fn token_status(store: &DataStore) -> Value {
    match store.load_token() {
        Some(t) => {
            let expire_at = t.timestamp + t.expires_in;
            let remaining = expire_at - now_unix();
            serde_json::json!({
                "authorized": true,
                "expires_at": expire_at,
                "remaining_seconds": remaining.max(0),
                "expired": remaining <= 60
            })
        }
        None => serde_json::json!({
            "authorized": false,
            "expires_at": null,
            "remaining_seconds": 0,
            "expired": true
        }),
    }
}

fn scan_file_chunks_md5(
    path: &Path,
    chunk_size: usize,
    cancel: Option<&CancelToken>,
) -> Result<(u64, Vec<String>), String> {
    let mut file = File::open(path).map_err(|e| format!("打开文件失败: {e}"))?;
    let size = file
        .metadata()
        .map_err(|e| format!("读取文件元数据失败: {e}"))?
        .len();

    let mut block_md5s = Vec::new();
    let mut buf = vec![0u8; chunk_size];

    loop {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return Err(CANCELLED_ERR.into());
        }
        let mut read_total = 0;
        while read_total < chunk_size {
            let n = file
                .read(&mut buf[read_total..])
                .map_err(|e| format!("读取文件分片失败: {e}"))?;
            if n == 0 {
                break;
            }
            read_total += n;
        }
        if read_total == 0 {
            break;
        }
        let mut hasher = Md5::new();
        hasher.update(&buf[..read_total]);
        block_md5s.push(hex::encode(hasher.finalize()));
    }

    // 兼容 0 字节空文件
    if block_md5s.is_empty() {
        let mut hasher = Md5::new();
        hasher.update([]);
        block_md5s.push(hex::encode(hasher.finalize()));
    }

    Ok((size, block_md5s))
}

fn read_chunk_at(path: &Path, part_index: usize, chunk_size: usize) -> Result<Bytes, String> {
    let mut file = File::open(path).map_err(|e| format!("打开文件失败: {e}"))?;
    let offset = (part_index as u64) * (chunk_size as u64);
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("定位分片偏移失败: {e}"))?;

    let mut buf = vec![0u8; chunk_size];
    let mut read_total = 0;
    while read_total < chunk_size {
        let n = file
            .read(&mut buf[read_total..])
            .map_err(|e| format!("读取分片数据失败: {e}"))?;
        if n == 0 {
            break;
        }
        read_total += n;
    }
    buf.truncate(read_total);
    Ok(Bytes::from(buf))
}

async fn precreate(
    client: &reqwest::Client,
    remote_path: &str,
    size: u64,
    block_list: &[String],
    access_token: &str,
    overwrite: bool,
) -> Result<String, String> {
    let rtype = if overwrite { "3" } else { "1" };
    let block_json = serde_json::to_string(block_list).unwrap_or_else(|_| "[]".into());

    let resp = client
        .post("https://pan.baidu.com/rest/2.0/xpan/file?method=precreate")
        .form(&[
            ("path", remote_path),
            ("size", &size.to_string()),
            ("isdir", "0"),
            ("autoinit", "1"),
            ("rtype", rtype),
            ("block_list", &block_json),
            ("access_token", access_token),
        ])
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("precreate 请求失败: {e}"))?;

    let json: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析 precreate 响应失败: {e}"))?;

    if let Some(uploadid) = json.get("uploadid").and_then(|v| v.as_str()) {
        Ok(uploadid.to_string())
    } else {
        Err(format!("precreate 失败: {json}"))
    }
}

async fn upload_part(
    client: &reqwest::Client,
    remote_path: &str,
    uploadid: &str,
    partseq: usize,
    chunk: Bytes,
    access_token: &str,
) -> Result<(), String> {
    let retries = 3;
    let mut last_err = String::new();
    let chunk_len = chunk.len() as u64;

    for attempt in 1..=retries {
        // Bytes::clone 为 O(1) 引用计数共享，避免重试或构造表单时整块拷贝分片数据
        let body = reqwest::Body::from(chunk.clone());
        let part = multipart::Part::stream_with_length(body, chunk_len).file_name("blob");
        let form = multipart::Form::new().part("file", part);

        let res = client
            .post("https://d.pcs.baidu.com/rest/2.0/pcs/superfile2")
            .query(&[
                ("method", "upload"),
                ("access_token", access_token),
                ("type", "tmpfile"),
                ("path", remote_path),
                ("uploadid", uploadid),
                ("partseq", &partseq.to_string()),
            ])
            .multipart(form)
            .timeout(Duration::from_secs(90))
            .send()
            .await;

        match res {
            Ok(resp) => match resp.json::<Value>().await {
                Ok(data) if data.get("md5").is_some() => return Ok(()),
                Ok(data) => {
                    last_err = format!("响应缺少 md5: {data}");
                    warn!("分片 {partseq} 第 {attempt} 次上传失败: {last_err}");
                }
                Err(e) => {
                    last_err = format!("解析响应失败: {e}");
                    warn!("分片 {partseq} 第 {attempt} 次解析异常: {last_err}");
                }
            },
            Err(e) => {
                last_err = format!("网络异常: {e}");
                warn!("分片 {partseq} 第 {attempt} 次请求异常: {last_err}");
            }
        }

        if attempt < retries {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    Err(format!("分片 {partseq} 重试 {retries} 次后仍失败: {last_err}"))
}

async fn create_file(
    client: &reqwest::Client,
    remote_path: &str,
    size: u64,
    uploadid: &str,
    block_list: &[String],
    access_token: &str,
    overwrite: bool,
) -> Result<(), String> {
    let rtype = if overwrite { "3" } else { "1" };
    let block_json = serde_json::to_string(block_list).unwrap_or_else(|_| "[]".into());

    let resp = client
        .post("https://pan.baidu.com/rest/2.0/xpan/file?method=create")
        .form(&[
            ("path", remote_path),
            ("size", &size.to_string()),
            ("isdir", "0"),
            ("rtype", rtype),
            ("uploadid", uploadid),
            ("block_list", &block_json),
            ("access_token", access_token),
        ])
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("create 请求失败: {e}"))?;

    let json: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析 create 响应失败: {e}"))?;

    if json.get("fs_id").is_some() {
        Ok(())
    } else {
        Err(format!("合并文件失败: {json}"))
    }
}

pub fn normalize_remote_path(base_path: &str, rel_path: &str) -> String {
    let base = base_path.trim().trim_end_matches('/');
    let rel = rel_path.replace('\\', "/");
    let rel = rel.trim_start_matches('/');
    if base.is_empty() {
        format!("/{rel}")
    } else if base.starts_with('/') {
        format!("{base}/{rel}")
    } else {
        format!("/{base}/{rel}")
    }
}

#[derive(Clone)]
pub struct ProgressTracker {
    pub state: Arc<AppState>,
    pub upload_id: String,
    pub file_index: usize,
    pub total_files: usize,
}

impl ProgressTracker {
    async fn update(
        &self,
        file_name: &str,
        remote_path: &str,
        phase: &str,
        uploaded_parts: usize,
        total_parts: usize,
        uploaded_bytes: u64,
        total_bytes: u64,
        percent: u8,
        message: impl Into<String>,
    ) {
        self.state
            .set_upload_progress(UploadProgress {
                id: self.upload_id.clone(),
                file_name: file_name.to_string(),
                remote_path: remote_path.to_string(),
                phase: phase.to_string(),
                current_file_index: self.file_index,
                total_files: self.total_files,
                uploaded_parts,
                total_parts,
                uploaded_bytes,
                total_bytes,
                percent,
                message: message.into(),
            })
            .await;
    }
}

async fn wait_cancel(cancel: Option<&CancelToken>) {
    match cancel {
        Some(c) => c.cancelled().await,
        None => std::future::pending().await,
    }
}

/// 流式分片上传单个文件到百度网盘（支持实时进度回报与手动终止）
pub async fn upload_single_file(
    local_path: &Path,
    remote_path: &str,
    cfg: &BaiduConfig,
    state: &AppState,
    tracker: Option<&ProgressTracker>,
    cancel: Option<&CancelToken>,
) -> Result<(), String> {
    if cancel.is_some_and(|c| c.is_cancelled()) {
        return Err(CANCELLED_ERR.into());
    }

    let file_name = local_path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| remote_path.to_string());

    if let Some(t) = tracker {
        t.update(
            &file_name,
            remote_path,
            "hashing",
            0,
            0,
            0,
            0,
            5,
            "正在校验 Token 并计算分片 MD5...",
        )
        .await;
    }

    let chunk_size = effective_chunk_size(cfg);
    let concurrency = effective_concurrency(cfg);
    let token = tokio::select! {
        biased;
        _ = wait_cancel(cancel) => return Err(CANCELLED_ERR.into()),
        res = get_valid_token(cfg, state) => res?,
    };
    let local_owned = local_path.to_path_buf();
    let cancel_scan = cancel.cloned();

    let (size, block_list) = tokio::task::spawn_blocking(move || {
        scan_file_chunks_md5(&local_owned, chunk_size, cancel_scan.as_ref())
    })
    .await
    .map_err(|e| format!("扫描文件任务异常: {e}"))??;

    if cancel.is_some_and(|c| c.is_cancelled()) {
        return Err(CANCELLED_ERR.into());
    }

    let total_parts = block_list.len();
    if let Some(t) = tracker {
        t.update(
            &file_name,
            remote_path,
            "uploading",
            0,
            total_parts,
            0,
            size,
            10,
            format!(
                "正在预创建文件（{}MB 分片 × {total_parts}，{concurrency} 并发）...",
                chunk_size / (1024 * 1024)
            ),
        )
        .await;
    }

    let client = &state.direct_client;
    let uploadid = tokio::select! {
        biased;
        _ = wait_cancel(cancel) => return Err(CANCELLED_ERR.into()),
        res = precreate(
            client,
            remote_path,
            size,
            &block_list,
            &token.access_token,
            cfg.overwrite,
        ) => res?,
    };

    let sem = Arc::new(Semaphore::new(concurrency));
    let done_parts = Arc::new(AtomicUsize::new(0));
    let done_bytes = Arc::new(AtomicU64::new(0));
    let mut join_set: JoinSet<(usize, Result<(), String>)> = JoinSet::new();

    for part_idx in 0..total_parts {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            join_set.abort_all();
            return Err(CANCELLED_ERR.into());
        }

        let permit = tokio::select! {
            biased;
            _ = wait_cancel(cancel) => {
                join_set.abort_all();
                return Err(CANCELLED_ERR.into());
            }
            p = sem.clone().acquire_owned() => p.map_err(|e| format!("并发信号量异常: {e}"))?,
        };

        let p = local_path.to_path_buf();
        let client_cloned = client.clone();
        let remote_owned = remote_path.to_string();
        let uploadid_owned = uploadid.clone();
        let token_owned = token.access_token.clone();
        let file_name_owned = file_name.clone();
        let tracker_cloned = tracker.cloned();
        let done_parts_c = done_parts.clone();
        let done_bytes_c = done_bytes.clone();
        let cancel_cloned = cancel.cloned();

        join_set.spawn(async move {
            let _permit = permit;
            if cancel_cloned.as_ref().is_some_and(|c| c.is_cancelled()) {
                return (part_idx, Err(CANCELLED_ERR.into()));
            }
            let chunk = match tokio::task::spawn_blocking(move || {
                read_chunk_at(&p, part_idx, chunk_size)
            })
            .await
            {
                Ok(Ok(c)) => c,
                Ok(Err(e)) => return (part_idx, Err(e)),
                Err(e) => return (part_idx, Err(format!("读取分片任务异常: {e}"))),
            };
            let chunk_len = chunk.len() as u64;
            info!(
                "正在并发上传 {remote_owned} 分片 {}/{total_parts}",
                part_idx + 1
            );
            let res = tokio::select! {
                biased;
                _ = wait_cancel(cancel_cloned.as_ref()) => Err(CANCELLED_ERR.into()),
                r = upload_part(
                    &client_cloned,
                    &remote_owned,
                    &uploadid_owned,
                    part_idx,
                    chunk,
                    &token_owned,
                ) => r,
            };

            if res.is_ok() {
                let dp = done_parts_c.fetch_add(1, Ordering::SeqCst) + 1;
                let db = (done_bytes_c.fetch_add(chunk_len, Ordering::SeqCst) + chunk_len).min(size);
                if let Some(t) = tracker_cloned {
                    let pct = 10 + ((dp * 85) / total_parts.max(1)) as u8;
                    t.update(
                        &file_name_owned,
                        &remote_owned,
                        "uploading",
                        dp,
                        total_parts,
                        db,
                        size,
                        pct.min(95),
                        format!("并发上传分片 {dp}/{total_parts} ({concurrency} 路)"),
                    )
                    .await;
                }
            }
            (part_idx, res)
        });
    }

    let mut failed_parts = Vec::new();
    loop {
        let next = tokio::select! {
            biased;
            _ = wait_cancel(cancel) => {
                join_set.abort_all();
                return Err(CANCELLED_ERR.into());
            }
            joined = join_set.join_next() => joined,
        };
        let Some(joined) = next else {
            break;
        };
        match joined {
            Ok((_, Ok(()))) => {}
            Ok((idx, Err(e))) => {
                if cancel.is_some_and(|c| c.is_cancelled()) {
                    join_set.abort_all();
                    return Err(CANCELLED_ERR.into());
                }
                error!("{e}");
                failed_parts.push(idx);
            }
            Err(e) => {
                if cancel.is_some_and(|c| c.is_cancelled()) {
                    return Err(CANCELLED_ERR.into());
                }
                return Err(format!("分片上传协程异常: {e}"));
            }
        }
    }

    // 失败分片补传一轮
    if !failed_parts.is_empty() {
        warn!(
            "文件 {remote_path} 有 {} 个分片失败，尝试补传...",
            failed_parts.len()
        );
        let mut still_failed = Vec::new();
        for part_idx in failed_parts {
            if cancel.is_some_and(|c| c.is_cancelled()) {
                return Err(CANCELLED_ERR.into());
            }
            let p = local_path.to_path_buf();
            let chunk =
                tokio::task::spawn_blocking(move || read_chunk_at(&p, part_idx, chunk_size))
                    .await
                    .map_err(|e| format!("补传读取分片失败: {e}"))??;

            let retry_res = tokio::select! {
                biased;
                _ = wait_cancel(cancel) => return Err(CANCELLED_ERR.into()),
                r = upload_part(
                    client,
                    remote_path,
                    &uploadid,
                    part_idx,
                    chunk,
                    &token.access_token,
                ) => r,
            };
            if retry_res.is_err() {
                still_failed.push(part_idx);
            }
        }
        if !still_failed.is_empty() {
            return Err(format!("分片 {:?} 补传后仍失败", still_failed));
        }
    }

    if cancel.is_some_and(|c| c.is_cancelled()) {
        return Err(CANCELLED_ERR.into());
    }

    if let Some(t) = tracker {
        t.update(
            &file_name,
            remote_path,
            "creating",
            total_parts,
            total_parts,
            size,
            size,
            98,
            "正在合并分片文件...",
        )
        .await;
    }

    tokio::select! {
        biased;
        _ = wait_cancel(cancel) => return Err(CANCELLED_ERR.into()),
        res = create_file(
            client,
            remote_path,
            size,
            &uploadid,
            &block_list,
            &token.access_token,
            cfg.overwrite,
        ) => res?,
    }

    info!("文件上传成功: {remote_path}");
    Ok(())
}

/// 遍历本地目录并保持结构上传到百度网盘
pub async fn upload_directory(
    local_dir: &Path,
    cfg: &BaiduConfig,
    state: &Arc<AppState>,
    upload_id: Option<String>,
    cancel: Option<&CancelToken>,
) -> Result<Vec<UploadFileResult>, String> {
    if cancel.is_some_and(|c| c.is_cancelled()) {
        return Err(CANCELLED_ERR.into());
    }
    if !local_dir.exists() {
        return Err(format!("本地备份目录不存在: {}", local_dir.display()));
    }

    // 提前校验一次 Token，避免每个文件都报同样错误
    let _ = tokio::select! {
        biased;
        _ = wait_cancel(cancel) => return Err(CANCELLED_ERR.into()),
        res = get_valid_token(cfg, state) => res?,
    };

    let files: Vec<std::path::PathBuf> = WalkDir::new(local_dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .collect();

    let total_files = files.len();
    let mut results = Vec::new();
    let mut was_cancelled = false;

    for (idx, path) in files.iter().enumerate() {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            was_cancelled = true;
            break;
        }

        let rel = path
            .strip_prefix(local_dir)
            .unwrap_or(path)
            .to_string_lossy()
            .to_string();
        let remote_path = normalize_remote_path(&cfg.remote_base_path, &rel);

        let tracker = upload_id.as_ref().map(|uid| ProgressTracker {
            state: state.clone(),
            upload_id: uid.clone(),
            file_index: idx + 1,
            total_files,
        });

        match upload_single_file(path, &remote_path, cfg, state, tracker.as_ref(), cancel).await {
            Ok(()) => results.push(UploadFileResult {
                local_path: path.display().to_string(),
                remote_path,
                success: true,
                message: "上传成功".into(),
            }),
            Err(e) => {
                let cancelled_now = cancel.is_some_and(|c| c.is_cancelled());
                results.push(UploadFileResult {
                    local_path: path.display().to_string(),
                    remote_path,
                    success: false,
                    message: e,
                });
                if cancelled_now {
                    was_cancelled = true;
                    break;
                }
            }
        }
    }

    if let Some(uid) = upload_id {
        let ok = results.iter().filter(|r| r.success).count();
        let all_ok = !was_cancelled && ok == results.len();
        let (phase, msg) = if was_cancelled {
            (
                "cancelled".into(),
                format!("上传任务已被手动终止（已完成 {ok}/{total_files}）"),
            )
        } else if all_ok {
            ("done".into(), format!("目录上传完成：{ok}/{total_files} 成功"))
        } else {
            ("error".into(), format!("目录上传完成：{ok}/{total_files} 成功"))
        };
        state
            .set_upload_progress(UploadProgress {
                id: uid,
                file_name: local_dir.display().to_string(),
                remote_path: cfg.remote_base_path.clone(),
                phase,
                current_file_index: results.len(),
                total_files,
                uploaded_parts: 0,
                total_parts: 0,
                uploaded_bytes: 0,
                total_bytes: 0,
                percent: if was_cancelled { 0 } else { 100 },
                message: msg,
            })
            .await;
    }

    Ok(results)
}

/// 浏览器直传模式 Step 1：预创建文件（不落盘服务器）
pub async fn direct_precreate(
    remote_path: &str,
    size: u64,
    block_list: &[String],
    cfg: &BaiduConfig,
    state: &AppState,
) -> Result<String, String> {
    let token = get_valid_token(cfg, state).await?;
    precreate(
        &state.direct_client,
        remote_path,
        size,
        block_list,
        &token.access_token,
        cfg.overwrite,
    )
    .await
}

/// 浏览器直传模式 Step 2：内存直接转发单个分片到百度网盘（零拷贝 Bytes 转发，不写服务器磁盘）
pub async fn direct_upload_part(
    remote_path: &str,
    uploadid: &str,
    partseq: usize,
    chunk: Bytes,
    cfg: &BaiduConfig,
    state: &AppState,
) -> Result<(), String> {
    let token = get_valid_token(cfg, state).await?;
    upload_part(
        &state.direct_client,
        remote_path,
        uploadid,
        partseq,
        chunk,
        &token.access_token,
    )
    .await
}

/// 浏览器直传模式 Step 3：合并分片文件
pub async fn direct_create_file(
    remote_path: &str,
    size: u64,
    uploadid: &str,
    block_list: &[String],
    cfg: &BaiduConfig,
    state: &AppState,
) -> Result<(), String> {
    let token = get_valid_token(cfg, state).await?;
    create_file(
        &state.direct_client,
        remote_path,
        size,
        uploadid,
        block_list,
        &token.access_token,
        cfg.overwrite,
    )
    .await
}

/// 列出百度网盘指定目录的文件列表
pub async fn list_remote_files(
    dir: &str,
    cfg: &BaiduConfig,
    state: &AppState,
) -> Result<Vec<RemoteFileItem>, String> {
    let token = get_valid_token(cfg, state).await?;
    let clean_dir = if dir.trim().is_empty() {
        cfg.remote_base_path.trim().trim_end_matches('/')
    } else {
        dir.trim().trim_end_matches('/')
    };
    let target_dir = if clean_dir.is_empty() { "/" } else { clean_dir };

    let resp = state
        .direct_client
        .get("https://pan.baidu.com/rest/2.0/xpan/file")
        .query(&[
            ("method", "list"),
            ("dir", target_dir),
            ("order", "time"),
            ("desc", "1"),
            ("limit", "200"),
            ("access_token", &token.access_token),
        ])
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| format!("查询网盘目录失败: {}", format_err_chain(&e)))?;

    let json: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析网盘目录响应失败: {e}"))?;

    let errno = json.get("errno").and_then(|v| v.as_i64()).unwrap_or(-1);
    if errno == -9 {
        return Ok(Vec::new());
    }
    if errno != 0 {
        return Err(format!("查询网盘目录返回错误 (errno={errno}): {json}"));
    }

    let items = json
        .get("list")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    Some(RemoteFileItem {
                        fs_id: item.get("fs_id")?.as_u64()?,
                        path: item.get("path")?.as_str()?.to_string(),
                        server_filename: item.get("server_filename")?.as_str()?.to_string(),
                        size: item.get("size").and_then(|v| v.as_u64()).unwrap_or(0),
                        isdir: item.get("isdir").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                        server_mtime: item
                            .get("server_mtime")
                            .and_then(|v| v.as_i64())
                            .unwrap_or(0),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(items)
}

/// 删除百度网盘指定文件或目录
pub async fn delete_remote_file(
    path: &str,
    cfg: &BaiduConfig,
    state: &AppState,
) -> Result<(), String> {
    let token = get_valid_token(cfg, state).await?;
    let filelist = serde_json::to_string(&[path]).unwrap_or_else(|_| "[]".into());

    let resp = state
        .direct_client
        .post("https://pan.baidu.com/rest/2.0/xpan/file")
        .query(&[
            ("method", "filemanager"),
            ("opera", "delete"),
            ("access_token", &token.access_token),
        ])
        .form(&[("async", "0"), ("filelist", &filelist)])
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("删除网盘文件请求失败: {}", format_err_chain(&e)))?;

    let json: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析删除响应失败: {e}"))?;

    let errno = json.get("errno").and_then(|v| v.as_i64()).unwrap_or(-1);
    if errno == 0 {
        info!("已删除百度网盘路径: {path}");
        Ok(())
    } else {
        Err(format!("删除网盘文件失败 (errno={errno}): {json}"))
    }
}

/// 按日期归档保留策略：自动清理超过 retain_days 天的 YYYY-MM-DD 远端日期目录
pub async fn cleanup_old_date_archives(cfg: &BaiduConfig, state: &AppState) {
    if !cfg.archive_by_date || cfg.retain_days == 0 {
        return;
    }
    let today = chrono::Local::now().date_naive();
    let keep_days = i64::from(cfg.retain_days);
    let items = match list_remote_files(&cfg.remote_base_path, cfg, state).await {
        Ok(v) => v,
        Err(e) => {
            warn!("自动清理网盘旧归档时列出目录失败: {e}");
            return;
        }
    };

    for item in items {
        if item.isdir != 1 {
            continue;
        }
        let Ok(dir_date) = chrono::NaiveDate::parse_from_str(&item.server_filename, "%Y-%m-%d")
        else {
            continue;
        };
        let age_days = (today - dir_date).num_days();
        if age_days >= keep_days {
            match delete_remote_file(&item.path, cfg, state).await {
                Ok(()) => info!(
                    "已按保留策略（{} 天）自动清理过期网盘归档目录: {}",
                    cfg.retain_days, item.path
                ),
                Err(e) => warn!("清理过期网盘归档目录失败 ({}): {e}", item.path),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_remote_path() {
        assert_eq!(
            normalize_remote_path("/apps/homebackup/", "sub\\a.tar.gz"),
            "/apps/homebackup/sub/a.tar.gz"
        );
        assert_eq!(
            normalize_remote_path("apps/homebackup", "/file.json"),
            "/apps/homebackup/file.json"
        );
    }
}

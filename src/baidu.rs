use md5::{Digest, Md5};
use reqwest::multipart;
use serde_json::Value;
use std::error::Error;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tracing::{error, info, warn};
use walkdir::WalkDir;

use crate::config::{BaiduConfig, BaiduToken, DataStore, UploadFileResult};
use crate::state::{AppState, UploadProgress};

const CHUNK_SIZE: usize = 4 * 1024 * 1024; // 4MB 分片

fn build_direct_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .user_agent("backup-panel")
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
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

    let client = build_direct_client();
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
    cfg: &BaiduConfig,
    store: &DataStore,
    refresh_tok: &str,
) -> Result<BaiduToken, String> {
    let client = build_direct_client();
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

pub async fn get_valid_token(cfg: &BaiduConfig, store: &DataStore) -> Result<BaiduToken, String> {
    let token = store
        .load_token()
        .ok_or_else(|| "尚未授权百度网盘，请在面板“网盘设置”中完成 OAuth 授权".to_string())?;

    if now_unix() - token.timestamp > token.expires_in - 60 {
        info!("百度网盘 Token 即将过期，正在自动刷新...");
        refresh_token(cfg, store, &token.refresh_token).await
    } else {
        Ok(token)
    }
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

fn scan_file_chunks_md5(path: &Path) -> Result<(u64, Vec<String>), String> {
    let mut file = File::open(path).map_err(|e| format!("打开文件失败: {e}"))?;
    let size = file
        .metadata()
        .map_err(|e| format!("读取文件元数据失败: {e}"))?
        .len();

    let mut block_md5s = Vec::new();
    let mut buf = vec![0u8; CHUNK_SIZE];

    loop {
        let mut read_total = 0;
        while read_total < CHUNK_SIZE {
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

fn read_chunk_at(path: &Path, part_index: usize) -> Result<Vec<u8>, String> {
    let mut file = File::open(path).map_err(|e| format!("打开文件失败: {e}"))?;
    let offset = (part_index as u64) * (CHUNK_SIZE as u64);
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("定位分片偏移失败: {e}"))?;

    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut read_total = 0;
    while read_total < CHUNK_SIZE {
        let n = file
            .read(&mut buf[read_total..])
            .map_err(|e| format!("读取分片数据失败: {e}"))?;
        if n == 0 {
            break;
        }
        read_total += n;
    }
    buf.truncate(read_total);
    Ok(buf)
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
    chunk: Vec<u8>,
    access_token: &str,
) -> Result<(), String> {
    let retries = 3;
    let mut last_err = String::new();

    for attempt in 1..=retries {
        let part = multipart::Part::bytes(chunk.clone()).file_name("blob");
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

/// 流式分片上传单个文件到百度网盘（支持实时进度回报）
pub async fn upload_single_file(
    local_path: &Path,
    remote_path: &str,
    cfg: &BaiduConfig,
    store: &DataStore,
    tracker: Option<&ProgressTracker>,
) -> Result<(), String> {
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

    let token = get_valid_token(cfg, store).await?;
    let local_owned = local_path.to_path_buf();

    let (size, block_list) = tokio::task::spawn_blocking(move || scan_file_chunks_md5(&local_owned))
        .await
        .map_err(|e| format!("扫描文件任务异常: {e}"))??;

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
            format!("正在预创建文件（共 {total_parts} 个分片）..."),
        )
        .await;
    }

    let client = build_direct_client();
    let uploadid = precreate(
        &client,
        remote_path,
        size,
        &block_list,
        &token.access_token,
        cfg.overwrite,
    )
    .await?;

    let mut failed_parts = Vec::new();
    let mut done_parts = 0usize;
    let mut done_bytes = 0u64;

    for part_idx in 0..total_parts {
        let p = local_path.to_path_buf();
        let chunk = tokio::task::spawn_blocking(move || read_chunk_at(&p, part_idx))
            .await
            .map_err(|e| format!("读取分片任务异常: {e}"))??;
        let chunk_len = chunk.len() as u64;

        info!("正在上传 {remote_path} 分片 {}/{total_parts}", part_idx + 1);
        if let Err(e) = upload_part(
            &client,
            remote_path,
            &uploadid,
            part_idx,
            chunk,
            &token.access_token,
        )
        .await
        {
            error!("{e}");
            failed_parts.push(part_idx);
        } else {
            done_parts += 1;
            done_bytes = (done_bytes + chunk_len).min(size);
            if let Some(t) = tracker {
                let pct = 10 + ((done_parts * 85) / total_parts.max(1)) as u8;
                t.update(
                    &file_name,
                    remote_path,
                    "uploading",
                    done_parts,
                    total_parts,
                    done_bytes,
                    size,
                    pct.min(95),
                    format!("分片上传中 {done_parts}/{total_parts}"),
                )
                .await;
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
            let p = local_path.to_path_buf();
            let chunk = tokio::task::spawn_blocking(move || read_chunk_at(&p, part_idx))
                .await
                .map_err(|e| format!("补传读取分片失败: {e}"))??;
            let chunk_len = chunk.len() as u64;

            if upload_part(
                &client,
                remote_path,
                &uploadid,
                part_idx,
                chunk,
                &token.access_token,
            )
            .await
            .is_err()
            {
                still_failed.push(part_idx);
            } else {
                done_parts += 1;
                done_bytes = (done_bytes + chunk_len).min(size);
            }
        }
        if !still_failed.is_empty() {
            return Err(format!("分片 {:?} 补传后仍失败", still_failed));
        }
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

    create_file(
        &client,
        remote_path,
        size,
        &uploadid,
        &block_list,
        &token.access_token,
        cfg.overwrite,
    )
    .await?;

    info!("文件上传成功: {remote_path}");
    Ok(())
}

/// 遍历本地目录并保持结构上传到百度网盘
pub async fn upload_directory(
    local_dir: &Path,
    cfg: &BaiduConfig,
    store: &DataStore,
    progress_ctx: Option<(Arc<AppState>, String)>,
) -> Result<Vec<UploadFileResult>, String> {
    if !local_dir.exists() {
        return Err(format!("本地备份目录不存在: {}", local_dir.display()));
    }

    // 提前校验一次 Token，避免每个文件都报同样错误
    let _ = get_valid_token(cfg, store).await?;

    let files: Vec<std::path::PathBuf> = WalkDir::new(local_dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .collect();

    let total_files = files.len();
    let mut results = Vec::new();

    for (idx, path) in files.iter().enumerate() {
        let rel = path
            .strip_prefix(local_dir)
            .unwrap_or(path)
            .to_string_lossy()
            .to_string();
        let remote_path = normalize_remote_path(&cfg.remote_base_path, &rel);

        let tracker = progress_ctx.as_ref().map(|(st, uid)| ProgressTracker {
            state: st.clone(),
            upload_id: uid.clone(),
            file_index: idx + 1,
            total_files,
        });

        match upload_single_file(path, &remote_path, cfg, store, tracker.as_ref()).await {
            Ok(()) => results.push(UploadFileResult {
                local_path: path.display().to_string(),
                remote_path,
                success: true,
                message: "上传成功".into(),
            }),
            Err(e) => results.push(UploadFileResult {
                local_path: path.display().to_string(),
                remote_path,
                success: false,
                message: e,
            }),
        }
    }

    if let Some((st, uid)) = progress_ctx {
        let ok = results.iter().filter(|r| r.success).count();
        let all_ok = ok == results.len();
        st.set_upload_progress(UploadProgress {
            id: uid,
            file_name: local_dir.display().to_string(),
            remote_path: cfg.remote_base_path.clone(),
            phase: if all_ok { "done".into() } else { "error".into() },
            current_file_index: total_files,
            total_files,
            uploaded_parts: 0,
            total_parts: 0,
            uploaded_bytes: 0,
            total_bytes: 0,
            percent: 100,
            message: format!("目录上传完成：{ok}/{total_files} 成功"),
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
    store: &DataStore,
) -> Result<String, String> {
    let token = get_valid_token(cfg, store).await?;
    let client = build_direct_client();
    precreate(
        &client,
        remote_path,
        size,
        block_list,
        &token.access_token,
        cfg.overwrite,
    )
    .await
}

/// 浏览器直传模式 Step 2：内存直接转发单个 4MB 分片到百度网盘（不写服务器磁盘）
pub async fn direct_upload_part(
    remote_path: &str,
    uploadid: &str,
    partseq: usize,
    chunk: Vec<u8>,
    cfg: &BaiduConfig,
    store: &DataStore,
) -> Result<(), String> {
    let token = get_valid_token(cfg, store).await?;
    let client = build_direct_client();
    upload_part(
        &client,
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
    store: &DataStore,
) -> Result<(), String> {
    let token = get_valid_token(cfg, store).await?;
    let client = build_direct_client();
    create_file(
        &client,
        remote_path,
        size,
        uploadid,
        block_list,
        &token.access_token,
        cfg.overwrite,
    )
    .await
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

use chrono::Local;
use flate2::write::GzEncoder;
use flate2::Compression;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;
use tokio::process::Command;
use tracing::{error, info};
use uuid::Uuid;
use walkdir::WalkDir;

use crate::baidu;
use crate::config::{BackupTask, BackupTaskKind, RunRecord, TaskResult};
use crate::state::AppState;
use crate::wechat;

/// RAII 防重入守卫：无论任务正常结束还是意外 panic，Drop 时自动释放运行锁
struct RunningGuard(Arc<AppState>);

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.0.is_running.store(false, Ordering::SeqCst);
    }
}

fn sanitize_output_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
    {
        return Err(format!("非法的输出文件名: {name}"));
    }
    Ok(trimmed.to_string())
}

fn should_exclude(rel_path: &Path, patterns: &[String]) -> bool {
    if patterns.is_empty() {
        return false;
    }
    let rel_str = rel_path.to_string_lossy().replace('\\', "/");
    let file_name = rel_path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();

    for raw in patterns {
        let pat = raw.trim();
        if pat.is_empty() {
            continue;
        }
        if let Some(ext) = pat.strip_prefix('*') {
            if file_name.ends_with(ext) || rel_str.ends_with(ext) {
                return true;
            }
        } else if let Some(prefix) = pat.strip_suffix('*') {
            if file_name.starts_with(prefix) || rel_str.starts_with(prefix) {
                return true;
            }
        } else if file_name == pat
            || rel_str == pat
            || rel_str.split('/').any(|seg| seg == pat)
        {
            return true;
        }
    }
    false
}

fn archive_directory(
    source: &Path,
    dest_tar_gz: &Path,
    exclude_patterns: &[String],
) -> Result<String, String> {
    if let Some(parent) = dest_tar_gz.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建目标目录失败: {e}"))?;
    }
    let tar_gz = File::create(dest_tar_gz).map_err(|e| format!("创建压缩包失败: {e}"))?;
    let enc = GzEncoder::new(tar_gz, Compression::default());
    let mut tar = tar::Builder::new(enc);

    let root_name = source
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "archive".into());

    if exclude_patterns.is_empty() {
        tar.append_dir_all(&root_name, source)
            .map_err(|e| format!("打包目录失败: {e}"))?;
    } else {
        for entry in WalkDir::new(source).into_iter().filter_map(|e| e.ok()) {
            let path = entry.path();
            let Ok(rel) = path.strip_prefix(source) else {
                continue;
            };
            if rel.as_os_str().is_empty() {
                continue;
            }
            if should_exclude(rel, exclude_patterns) {
                continue;
            }
            let archive_path = Path::new(&root_name).join(rel);
            if path.is_file() {
                tar.append_path_with_name(path, &archive_path)
                    .map_err(|e| format!("打包文件失败 ({}): {e}", path.display()))?;
            } else if path.is_dir() {
                let _ = tar.append_dir(&archive_path, path);
            }
        }
    }

    tar.finish().map_err(|e| format!("完成打包失败: {e}"))?;

    let size = std::fs::metadata(dest_tar_gz).map(|m| m.len()).unwrap_or(0);
    Ok(format!("目录已打包 ({size} 字节)"))
}

pub async fn execute_single_task(task: &BackupTask, backup_dir: &Path) -> TaskResult {
    let start = Instant::now();

    let res: Result<String, String> = match &task.kind {
        BackupTaskKind::LocalPath {
            source_path,
            output_name,
            exclude_patterns,
        } => {
            let src = PathBuf::from(source_path.trim());
            let excludes = exclude_patterns.clone();
            match sanitize_output_name(output_name) {
                Err(e) => Err(e),
                Ok(safe_name) => {
                    let dest = backup_dir.join(safe_name);
                    if !src.exists() {
                        Err(format!("源路径不存在: {}", src.display()))
                    } else if src.is_dir() {
                        tokio::task::spawn_blocking(move || {
                            archive_directory(&src, &dest, &excludes)
                        })
                        .await
                        .unwrap_or_else(|e| Err(format!("打包线程异常: {e}")))
                    } else {
                        if let Some(parent) = dest.parent() {
                            let _ = tokio::fs::create_dir_all(parent).await;
                        }
                        match tokio::fs::copy(&src, &dest).await {
                            Ok(bytes) => Ok(format!("文件已复制 ({bytes} 字节)")),
                            Err(e) => Err(format!("复制文件失败: {e}")),
                        }
                    }
                }
            }
        }
        BackupTaskKind::RemoteScp {
            host,
            port,
            user,
            ssh_key_path,
            remote_path,
            output_name,
        } => match sanitize_output_name(output_name) {
            Err(e) => Err(e),
            Ok(safe_name) => {
                let dest = backup_dir.join(safe_name);
                if let Some(parent) = dest.parent() {
                    let _ = tokio::fs::create_dir_all(parent).await;
                }
                let mut cmd = Command::new("scp");
                if !ssh_key_path.trim().is_empty() {
                    cmd.arg("-i").arg(ssh_key_path.trim());
                }
                let remote_spec = format!("{}@{}:{}", user.trim(), host.trim(), remote_path.trim());
                cmd.arg("-P")
                    .arg(port.to_string())
                    .arg("-o")
                    .arg("ConnectTimeout=10")
                    .arg("-o")
                    .arg("StrictHostKeyChecking=no")
                    .arg(remote_spec)
                    .arg(&dest);

                match cmd.output().await {
                    Ok(out) if out.status.success() => Ok("SCP 拉取成功".into()),
                    Ok(out) => {
                        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                        Err(format!("SCP 失败 ({:?}): {}", out.status.code(), stderr))
                    }
                    Err(e) => Err(format!("执行 scp 命令失败: {e}")),
                }
            }
        },
        BackupTaskKind::ShellCommand {
            command,
            output_name,
        } => match sanitize_output_name(output_name) {
            Err(e) => Err(e),
            Ok(safe_name) => {
                let dest = backup_dir.join(safe_name);
                if let Some(parent) = dest.parent() {
                    let _ = tokio::fs::create_dir_all(parent).await;
                }
                let output = if cfg!(windows) {
                    Command::new("cmd").arg("/C").arg(command).output().await
                } else {
                    Command::new("sh").arg("-c").arg(command).output().await
                };

                match output {
                    Ok(out) if out.status.success() => {
                        match tokio::fs::write(&dest, &out.stdout).await {
                            Ok(()) => Ok(format!("命令输出已保存 ({} 字节)", out.stdout.len())),
                            Err(e) => Err(format!("写入命令输出失败: {e}")),
                        }
                    }
                    Ok(out) => {
                        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                        Err(format!("命令退出码 {:?}: {}", out.status.code(), stderr))
                    }
                    Err(e) => Err(format!("执行命令失败: {e}")),
                }
            }
        },
    };

    let duration_ms = start.elapsed().as_millis();
    match res {
        Ok(msg) => {
            info!("任务 [{}] 成功: {msg}", task.name);
            TaskResult {
                task_id: task.id.clone(),
                task_name: task.name.clone(),
                success: true,
                message: msg,
                duration_ms,
            }
        }
        Err(err) => {
            error!("任务 [{}] 失败: {err}", task.name);
            TaskResult {
                task_id: task.id.clone(),
                task_name: task.name.clone(),
                success: false,
                message: err,
                duration_ms,
            }
        }
    }
}

fn trigger_label(trigger: &str) -> &'static str {
    match trigger {
        "schedule" => "定时任务",
        "manual" => "手动触发",
        "upload_only" => "仅上传目录",
        _ => "手动触发",
    }
}

fn format_duration_ms(ms: u128) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        format!("{:.1}s", (ms as f64) / 1000.0)
    }
}

fn build_notice_if_needed(
    trigger: &str,
    task_results: &[TaskResult],
    upload_enabled: bool,
    remote_base_path: &str,
    upload_results: &[crate::config::UploadFileResult],
    deleted_count: usize,
    delete_enabled: bool,
    upload_abort_err: Option<&str>,
    total_elapsed_ms: u128,
) -> Option<String> {
    let task_total = task_results.len();
    let task_failed: Vec<&TaskResult> = task_results.iter().filter(|r| !r.success).collect();

    let up_total = upload_results.len();
    let up_ok: Vec<&crate::config::UploadFileResult> =
        upload_results.iter().filter(|r| r.success).collect();
    let up_failed: Vec<&crate::config::UploadFileResult> =
        upload_results.iter().filter(|r| !r.success).collect();

    let has_any_failure =
        !task_failed.is_empty() || !up_failed.is_empty() || upload_abort_err.is_some();
    let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let base_prefix = remote_base_path.trim_end_matches('/');

    let short_name = |remote_path: &str| -> String {
        let s = remote_path
            .strip_prefix(base_prefix)
            .unwrap_or(remote_path)
            .trim_start_matches('/');
        if s.is_empty() {
            remote_path.to_string()
        } else {
            s.to_string()
        }
    };

    // 情况 1：任意步骤有失败 -> 必发异常告警，直指失败项与原因
    if has_any_failure {
        let any_ok = (task_total > task_failed.len()) || !up_ok.is_empty();
        let status_text = if any_ok { "⚠️ 部分失败" } else { "❌ 执行失败" };

        let mut lines = vec![
            "⚠️【服务器备份/上传异常告警】".to_string(),
            format!("状态：{status_text}"),
            format!("触发：{}", trigger_label(trigger)),
            format!("时间：{now_str}"),
            format!("总耗时：{}", format_duration_ms(total_elapsed_ms)),
        ];

        if !task_failed.is_empty() {
            lines.push("------------------------------".to_string());
            lines.push(format!(
                "❌ 备份阶段异常（失败 {} / {}）：",
                task_failed.len(),
                task_total
            ));
            for r in task_failed {
                lines.push(format!("- {}：{}", r.task_name, r.message));
            }
        }

        if let Some(err) = upload_abort_err {
            lines.push("------------------------------".to_string());
            lines.push("❌ 上传阶段中止：".to_string());
            lines.push(format!("目录：{remote_base_path}"));
            lines.push(format!("- {err}"));
        } else if !up_failed.is_empty() {
            lines.push("------------------------------".to_string());
            lines.push(format!(
                "❌ 上传阶段异常（失败 {} / {}）：",
                up_failed.len(),
                up_total
            ));
            lines.push(format!("目录：{remote_base_path}"));
            for r in up_failed {
                lines.push(format!("- {}：{}", short_name(&r.remote_path), r.message));
            }
        }

        return Some(lines.join("\n"));
    }

    // 情况 2：无任何失败，且执行了网盘上传 -> 仅在有文件上传成功时发精简成功通知
    if upload_enabled && !up_ok.is_empty() {
        let clean_part = if delete_enabled && deleted_count > 0 {
            format!("｜已清理本地 {deleted_count} 个")
        } else {
            String::new()
        };
        let mut lines = vec![
            "☁️【百度网盘备份上传成功】".to_string(),
            format!("触发：{}", trigger_label(trigger)),
            format!("时间：{now_str}"),
            format!("目录：{remote_base_path}"),
            format!(
                "统计：共 {} 个文件（总耗时 {}）{}",
                up_ok.len(),
                format_duration_ms(total_elapsed_ms),
                clean_part
            ),
            "------------------------------".to_string(),
        ];
        for r in up_ok {
            lines.push(format!("✅ {}", short_name(&r.remote_path)));
        }
        return Some(lines.join("\n"));
    }

    // 情况 3：仅本地/远程备份且全部成功（无上传），或目录为空无异常 -> 不发送多余通知
    None
}

/// 触发一次完整的备份（以及可选的百度网盘上传）
pub async fn run_backup_job(
    state: Arc<AppState>,
    trigger: &str,
    override_upload: Option<bool>,
) -> Result<String, String> {
    if state
        .is_running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("当前已有备份或上传任务正在运行，请稍后再试".into());
    }

    let run_id = Uuid::new_v4().to_string();
    let trigger_owned = trigger.to_string();
    let id_ret = run_id.clone();

    tokio::spawn(async move {
        let _guard = RunningGuard(state.clone());
        let cfg = state.config.read().await.clone();
        let backup_dir = PathBuf::from(&cfg.server.backup_dir);
        let _ = tokio::fs::create_dir_all(&backup_dir).await;

        let mut record = RunRecord {
            id: run_id,
            trigger: trigger_owned,
            started_at: Local::now(),
            finished_at: None,
            status: "running".into(),
            task_results: Vec::new(),
            upload_results: Vec::new(),
            summary: "正在执行备份任务...".into(),
        };
        state.upsert_record(record.clone()).await;

        // 1. 依次执行所有已启用的备份任务
        let job_start = Instant::now();
        let mut fail_count = 0usize;
        for task in cfg.tasks.iter().filter(|t| t.enabled) {
            let result = execute_single_task(task, &backup_dir).await;
            if !result.success {
                fail_count += 1;
            }
            record.task_results.push(result);
            state.upsert_record(record.clone()).await;
        }

        // 2. 按配置决定是否上传百度网盘（支持按日期子目录归档）
        let should_upload = override_upload.unwrap_or(cfg.schedule.auto_upload_baidu);
        let mut upload_fail_count = 0usize;
        let mut upload_error_summary = String::new();
        let mut deleted_count = 0usize;

        let mut effective_baidu_cfg = cfg.baidu.clone();
        if effective_baidu_cfg.archive_by_date {
            let date_dir = Local::now().format("%Y-%m-%d").to_string();
            effective_baidu_cfg.remote_base_path =
                baidu::normalize_remote_path(&effective_baidu_cfg.remote_base_path, &date_dir);
        }

        if should_upload {
            record.summary = "正在上传备份目录到百度网盘...".into();
            state.upsert_record(record.clone()).await;

            let uid = record.id.clone();
            match baidu::upload_directory(
                &backup_dir,
                &effective_baidu_cfg,
                &state,
                Some(uid),
            )
            .await
            {
                Ok(mut results) => {
                    if cfg.schedule.delete_after_upload {
                        for r in results.iter_mut().filter(|r| r.success) {
                            match tokio::fs::remove_file(&r.local_path).await {
                                Ok(()) => {
                                    deleted_count += 1;
                                    r.message = "上传成功（已自动删除本地文件）".into();
                                    info!("已自动删除本地备份文件: {}", r.local_path);
                                }
                                Err(e) => {
                                    r.message = format!("上传成功，但删除本地文件失败: {e}");
                                    error!("删除本地备份文件失败 ({}): {e}", r.local_path);
                                }
                            }
                        }
                    }

                    upload_fail_count = results.iter().filter(|r| !r.success).count();
                    record.upload_results = results;
                }
                Err(e) => {
                    upload_fail_count = 1;
                    upload_error_summary = e;
                }
            }
        }

        // 3. 按策略发送企业微信通知（仅上传成功或任意步骤失败时发送）
        if let Some(notice) = build_notice_if_needed(
            &record.trigger,
            &record.task_results,
            should_upload,
            &effective_baidu_cfg.remote_base_path,
            &record.upload_results,
            deleted_count,
            cfg.schedule.delete_after_upload,
            if upload_error_summary.is_empty() {
                None
            } else {
                Some(upload_error_summary.as_str())
            },
            job_start.elapsed().as_millis(),
        ) {
            wechat::send_wechat_notice(&state.direct_client, &cfg.wechat, &notice).await;
        }

        record.finished_at = Some(Local::now());
        record.status = if fail_count == 0 && upload_fail_count == 0 {
            "success".into()
        } else if fail_count < record.task_results.len()
            || record.upload_results.iter().any(|u| u.success)
        {
            "partial_failed".into()
        } else {
            "failed".into()
        };

        record.summary = if !upload_error_summary.is_empty() {
            format!(
                "备份失败 {fail_count}/{}；网盘上传异常: {upload_error_summary}",
                record.task_results.len()
            )
        } else {
            format!(
                "备份任务 {}/{} 成功；网盘上传 {}/{} 成功",
                record.task_results.len().saturating_sub(fail_count),
                record.task_results.len(),
                record.upload_results.len().saturating_sub(upload_fail_count),
                record.upload_results.len()
            )
        };

        state.upsert_record(record).await;
    });

    Ok(id_ret)
}

/// 仅上传当前备份目录到百度网盘
pub async fn run_upload_only_job(state: Arc<AppState>) -> Result<String, String> {
    if state
        .is_running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("当前已有任务正在运行，请稍后再试".into());
    }

    let run_id = Uuid::new_v4().to_string();
    let id_ret = run_id.clone();

    tokio::spawn(async move {
        let _guard = RunningGuard(state.clone());
        let cfg = state.config.read().await.clone();
        let backup_dir = PathBuf::from(&cfg.server.backup_dir);
        let mut effective_baidu_cfg = cfg.baidu.clone();
        if effective_baidu_cfg.archive_by_date {
            let date_dir = Local::now().format("%Y-%m-%d").to_string();
            effective_baidu_cfg.remote_base_path =
                baidu::normalize_remote_path(&effective_baidu_cfg.remote_base_path, &date_dir);
        }

        let mut record = RunRecord {
            id: run_id,
            trigger: "upload_only".into(),
            started_at: Local::now(),
            finished_at: None,
            status: "running".into(),
            task_results: Vec::new(),
            upload_results: Vec::new(),
            summary: "正在上传备份目录到百度网盘...".into(),
        };
        state.upsert_record(record.clone()).await;

        let job_start = Instant::now();
        let uid = record.id.clone();
        match baidu::upload_directory(
            &backup_dir,
            &effective_baidu_cfg,
            &state,
            Some(uid),
        )
        .await
        {
            Ok(mut results) => {
                let mut deleted_count = 0usize;
                if cfg.schedule.delete_after_upload {
                    for r in results.iter_mut().filter(|r| r.success) {
                        match tokio::fs::remove_file(&r.local_path).await {
                            Ok(()) => {
                                deleted_count += 1;
                                r.message = "上传成功（已自动删除本地文件）".into();
                                info!("已自动删除本地备份文件: {}", r.local_path);
                            }
                            Err(e) => {
                                r.message = format!("上传成功，但删除本地文件失败: {e}");
                                error!("删除本地备份文件失败 ({}): {e}", r.local_path);
                            }
                        }
                    }
                }
                let ok_count = results.iter().filter(|r| r.success).count();
                let fail_count = results.len() - ok_count;
                let upload_notice = build_notice_if_needed(
                    &record.trigger,
                    &[],
                    true,
                    &effective_baidu_cfg.remote_base_path,
                    &results,
                    deleted_count,
                    cfg.schedule.delete_after_upload,
                    None,
                    job_start.elapsed().as_millis(),
                );
                record.upload_results = results;
                if let Some(notice) = upload_notice {
                    wechat::send_wechat_notice(&state.direct_client, &cfg.wechat, &notice).await;
                }
                record.status = if fail_count == 0 {
                    "success".into()
                } else if ok_count > 0 {
                    "partial_failed".into()
                } else {
                    "failed".into()
                };
                record.summary = if deleted_count > 0 {
                    format!(
                        "网盘上传 {ok_count}/{} 成功（已清理 {deleted_count} 个本地文件）",
                        ok_count + fail_count
                    )
                } else {
                    format!("网盘上传 {ok_count}/{} 成功", ok_count + fail_count)
                };
            }
            Err(e) => {
                if let Some(notice) = build_notice_if_needed(
                    &record.trigger,
                    &[],
                    true,
                    &effective_baidu_cfg.remote_base_path,
                    &[],
                    0,
                    cfg.schedule.delete_after_upload,
                    Some(&e),
                    job_start.elapsed().as_millis(),
                ) {
                    wechat::send_wechat_notice(&state.direct_client, &cfg.wechat, &notice).await;
                }
                record.status = "failed".into();
                record.summary = format!("上传失败: {e}");
            }
        }

        record.finished_at = Some(Local::now());
        state.upsert_record(record).await;
    });

    Ok(id_ret)
}

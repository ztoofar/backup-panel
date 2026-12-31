use chrono::Local;
use flate2::write::GzEncoder;
use flate2::Compression;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::process::Command;
use tracing::{error, info, warn};
use uuid::Uuid;
use walkdir::WalkDir;

use crate::baidu;
use crate::config::{BackupTask, BackupTaskKind, RunRecord, TaskResult};
use crate::state::{AppState, BackupProgress, CancelToken};
use crate::wechat;

const CANCELLED_MSG: &str = "任务已被手动终止";
const COMMAND_TIMEOUT_SECS: u64 = 3600;

/// 备份阶段进度上报上下文（可在同步打包线程中直接更新）
#[derive(Clone)]
pub struct BackupProgressContext {
    pub state: Arc<AppState>,
    pub run_id: String,
    pub current_task_index: usize,
    pub total_tasks: usize,
    pub task_name: String,
}

impl BackupProgressContext {
    pub fn update(
        &self,
        phase: &str,
        processed_files: usize,
        total_files: usize,
        processed_bytes: u64,
        total_bytes: u64,
        task_ratio: f64,
        message: impl Into<String>,
    ) {
        let base = self.current_task_index.saturating_sub(1) as f64;
        let denom = self.total_tasks.max(1) as f64;
        let percent = (((base + task_ratio.clamp(0.0, 1.0)) / denom) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u8;
        self.state.set_active_backup(Some(BackupProgress {
            run_id: self.run_id.clone(),
            phase: phase.to_string(),
            current_task_index: self.current_task_index,
            total_tasks: self.total_tasks,
            task_name: self.task_name.clone(),
            processed_files,
            total_files,
            processed_bytes,
            total_bytes,
            percent,
            message: message.into(),
        }));
    }
}

fn format_bytes_human(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

/// RAII 防重入守卫：无论任务正常结束还是意外 panic，Drop 时自动释放运行锁、进度与取消令牌
struct RunningGuard(Arc<AppState>);

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.0.set_current_cancel(None);
        self.0.set_active_backup(None);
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

fn normalize_exclude_pattern(raw: &str) -> Option<String> {
    let mut pat = raw.trim().replace('\\', "/");
    loop {
        if let Some(rest) = pat.strip_prefix("**/") {
            pat = rest.to_string();
        } else if let Some(rest) = pat.strip_prefix("./") {
            pat = rest.to_string();
        } else if let Some(rest) = pat.strip_prefix('/') {
            pat = rest.to_string();
        } else {
            break;
        }
    }
    while pat.ends_with('/') {
        pat.pop();
    }
    let pat = pat.trim().to_string();
    if pat.is_empty() {
        None
    } else {
        Some(pat)
    }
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
        let Some(pat) = normalize_exclude_pattern(raw) else {
            continue;
        };
        if let Some(ext) = pat.strip_prefix('*') {
            if !ext.is_empty()
                && (file_name.ends_with(ext)
                    || rel_str.ends_with(ext)
                    || (!ext.contains('/') && rel_str.split('/').any(|seg| seg.ends_with(ext))))
            {
                return true;
            }
        } else if let Some(prefix) = pat.strip_suffix('*') {
            if !prefix.is_empty()
                && (file_name.starts_with(prefix)
                    || rel_str.starts_with(prefix)
                    || (!prefix.contains('/')
                        && rel_str.split('/').any(|seg| seg.starts_with(prefix))))
            {
                return true;
            }
        } else if pat.contains('/') {
            if rel_str == pat
                || rel_str.starts_with(&format!("{pat}/"))
                || rel_str.ends_with(&format!("/{pat}"))
                || rel_str.contains(&format!("/{pat}/"))
            {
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
    cancel: Option<&CancelToken>,
    progress: Option<&BackupProgressContext>,
) -> Result<String, String> {
    if cancel.is_some_and(|c| c.is_cancelled()) {
        return Err(CANCELLED_MSG.into());
    }
    if let Some(parent) = dest_tar_gz.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建目标目录失败: {e}"))?;
    }

    // 预扫描统计总文件数和总字节数，用于实时展示打包进度
    let mut total_files = 0usize;
    let mut total_bytes = 0u64;
    if let Some(p) = progress {
        p.update("scanning", 0, 0, 0, 0, 0.0, "正在扫描目录文件...");
        let scan_walker = WalkDir::new(source).into_iter().filter_entry(|entry| {
            if exclude_patterns.is_empty() {
                return true;
            }
            let Ok(rel) = entry.path().strip_prefix(source) else {
                return true;
            };
            if rel.as_os_str().is_empty() {
                return true;
            }
            !should_exclude(rel, exclude_patterns)
        });
        for entry in scan_walker.filter_map(|e| e.ok()) {
            if cancel.is_some_and(|c| c.is_cancelled()) {
                return Err(CANCELLED_MSG.into());
            }
            if entry.file_type().is_file() {
                total_files += 1;
                if let Ok(meta) = entry.metadata() {
                    total_bytes = total_bytes.saturating_add(meta.len());
                }
            }
        }
        p.update(
            "archiving",
            0,
            total_files,
            0,
            total_bytes,
            0.0,
            format!(
                "开始打包：共 {total_files} 个文件 ({})",
                format_bytes_human(total_bytes)
            ),
        );
    }

    let tar_gz = File::create(dest_tar_gz).map_err(|e| format!("创建压缩包失败: {e}"))?;
    let enc = GzEncoder::new(tar_gz, Compression::default());
    let mut tar = tar::Builder::new(enc);
    // 禁用 GNU sparse 格式，避免 AdGuard 等 BoltDB 稀疏文件在 Windows WinRAR 中报“不支持 sparse file”
    tar.sparse(false);

    let root_name = source
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "archive".into());

    let walker = WalkDir::new(source).into_iter().filter_entry(|entry| {
        if exclude_patterns.is_empty() {
            return true;
        }
        let Ok(rel) = entry.path().strip_prefix(source) else {
            return true;
        };
        if rel.as_os_str().is_empty() {
            return true;
        }
        !should_exclude(rel, exclude_patterns)
    });

    let mut processed_files = 0usize;
    let mut processed_bytes = 0u64;
    let mut last_report = Instant::now();

    for entry in walker.filter_map(|e| e.ok()) {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            drop(tar);
            let _ = std::fs::remove_file(dest_tar_gz);
            return Err(CANCELLED_MSG.into());
        }
        let path = entry.path();
        let Ok(rel) = path.strip_prefix(source) else {
            continue;
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let archive_path = Path::new(&root_name).join(rel);
        if path.is_file() {
            let file_len = entry.metadata().map(|m| m.len()).unwrap_or(0);
            tar.append_path_with_name(path, &archive_path)
                .map_err(|e| format!("打包文件失败 ({}): {e}", path.display()))?;
            processed_files += 1;
            processed_bytes = processed_bytes.saturating_add(file_len);
            if let Some(p) = progress {
                if last_report.elapsed() >= Duration::from_millis(120)
                    || processed_files >= total_files
                {
                    let ratio = if total_bytes > 0 {
                        (processed_bytes as f64 / total_bytes as f64).min(0.99)
                    } else if total_files > 0 {
                        (processed_files as f64 / total_files as f64).min(0.99)
                    } else {
                        0.99
                    };
                    p.update(
                        "archiving",
                        processed_files,
                        total_files,
                        processed_bytes,
                        total_bytes,
                        ratio,
                        format!(
                            "打包中：{processed_files}/{total_files} 个文件 ({} / {})",
                            format_bytes_human(processed_bytes),
                            format_bytes_human(total_bytes)
                        ),
                    );
                    last_report = Instant::now();
                }
            }
        } else if path.is_dir() {
            let _ = tar.append_dir(&archive_path, path);
        }
    }

    if cancel.is_some_and(|c| c.is_cancelled()) {
        drop(tar);
        let _ = std::fs::remove_file(dest_tar_gz);
        return Err(CANCELLED_MSG.into());
    }

    tar.finish().map_err(|e| format!("完成打包失败: {e}"))?;

    let size = std::fs::metadata(dest_tar_gz).map(|m| m.len()).unwrap_or(0);
    if let Some(p) = progress {
        p.update(
            "archiving",
            processed_files,
            total_files.max(processed_files),
            processed_bytes,
            total_bytes.max(processed_bytes),
            1.0,
            format!("打包完成 ({})", format_bytes_human(size)),
        );
    }
    Ok(format!("目录已打包 ({size} 字节)"))
}

async fn run_command_cancellable(
    mut cmd: Command,
    cancel: Option<&CancelToken>,
) -> Result<std::process::Output, String> {
    if cancel.is_some_and(|c| c.is_cancelled()) {
        return Err(CANCELLED_MSG.into());
    }
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = cmd.spawn().map_err(|e| format!("启动命令失败: {e}"))?;
    let timeout = Duration::from_secs(COMMAND_TIMEOUT_SECS);

    match cancel {
        Some(token) => {
            tokio::select! {
                biased;
                _ = token.cancelled() => Err(CANCELLED_MSG.into()),
                res = tokio::time::timeout(timeout, child.wait_with_output()) => {
                    match res {
                        Ok(r) => r.map_err(|e| format!("等待命令执行失败: {e}")),
                        Err(_) => Err(format!("命令执行超时（超过 {} 分钟）已自动终止", COMMAND_TIMEOUT_SECS / 60)),
                    }
                }
            }
        }
        None => match tokio::time::timeout(timeout, child.wait_with_output()).await {
            Ok(r) => r.map_err(|e| format!("等待命令执行失败: {e}")),
            Err(_) => Err(format!(
                "命令执行超时（超过 {} 分钟）已自动终止",
                COMMAND_TIMEOUT_SECS / 60
            )),
        },
    }
}

async fn run_command_cancellable_to_file(
    mut cmd: Command,
    dest: &Path,
    cancel: Option<&CancelToken>,
) -> Result<std::process::Output, String> {
    if cancel.is_some_and(|c| c.is_cancelled()) {
        return Err(CANCELLED_MSG.into());
    }
    let out_file = std::fs::File::create(dest).map_err(|e| format!("创建输出文件失败: {e}"))?;
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out_file))
        .stderr(Stdio::piped());
    let child = cmd.spawn().map_err(|e| {
        let _ = std::fs::remove_file(dest);
        format!("启动命令失败: {e}")
    })?;
    let timeout = Duration::from_secs(COMMAND_TIMEOUT_SECS);

    let res = match cancel {
        Some(token) => {
            tokio::select! {
                biased;
                _ = token.cancelled() => Err(CANCELLED_MSG.into()),
                res = tokio::time::timeout(timeout, child.wait_with_output()) => {
                    match res {
                        Ok(r) => r.map_err(|e| format!("等待命令执行失败: {e}")),
                        Err(_) => Err(format!("命令执行超时（超过 {} 分钟）已自动终止", COMMAND_TIMEOUT_SECS / 60)),
                    }
                }
            }
        }
        None => match tokio::time::timeout(timeout, child.wait_with_output()).await {
            Ok(r) => r.map_err(|e| format!("等待命令执行失败: {e}")),
            Err(_) => Err(format!(
                "命令执行超时（超过 {} 分钟）已自动终止",
                COMMAND_TIMEOUT_SECS / 60
            )),
        },
    };

    if res.is_err() || res.as_ref().is_ok_and(|o| !o.status.success()) {
        let _ = tokio::fs::remove_file(dest).await;
    }
    res
}

pub async fn execute_single_task(
    task: &BackupTask,
    backup_dir: &Path,
    cancel: Option<&CancelToken>,
    progress: Option<BackupProgressContext>,
) -> TaskResult {
    let start = Instant::now();

    let res: Result<String, String> = if cancel.is_some_and(|c| c.is_cancelled()) {
        Err(CANCELLED_MSG.into())
    } else {
        match &task.kind {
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
                            let cancel_cloned = cancel.cloned();
                            let progress_cloned = progress.clone();
                            tokio::task::spawn_blocking(move || {
                                archive_directory(
                                    &src,
                                    &dest,
                                    &excludes,
                                    cancel_cloned.as_ref(),
                                    progress_cloned.as_ref(),
                                )
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("打包线程异常: {e}")))
                        } else {
                            let file_len = tokio::fs::metadata(&src)
                                .await
                                .map(|m| m.len())
                                .unwrap_or(0);
                            if let Some(p) = &progress {
                                p.update(
                                    "copying",
                                    0,
                                    1,
                                    0,
                                    file_len,
                                    0.1,
                                    format!("正在复制文件 ({})...", format_bytes_human(file_len)),
                                );
                            }
                            if let Some(parent) = dest.parent() {
                                let _ = tokio::fs::create_dir_all(parent).await;
                            }
                            let copy_res = match cancel {
                                Some(token) => {
                                    tokio::select! {
                                        biased;
                                        _ = token.cancelled() => {
                                            let _ = tokio::fs::remove_file(&dest).await;
                                            Err(CANCELLED_MSG.to_string())
                                        }
                                        r = tokio::fs::copy(&src, &dest) => {
                                            r.map(|bytes| format!("文件已复制 ({bytes} 字节)"))
                                                .map_err(|e| format!("复制文件失败: {e}"))
                                        }
                                    }
                                }
                                None => tokio::fs::copy(&src, &dest)
                                    .await
                                    .map(|bytes| format!("文件已复制 ({bytes} 字节)"))
                                    .map_err(|e| format!("复制文件失败: {e}")),
                            };
                            if copy_res.is_ok() {
                                if let Some(p) = &progress {
                                    p.update("copying", 1, 1, file_len, file_len, 1.0, "文件复制完成");
                                }
                            }
                            copy_res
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
                    if let Some(p) = &progress {
                        p.update(
                            "scp",
                            0,
                            1,
                            0,
                            0,
                            0.1,
                            format!(
                                "正在通过 SCP 拉取 {}@{}:{}...",
                                user.trim(),
                                host.trim(),
                                remote_path.trim()
                            ),
                        );
                    }
                    let dest = backup_dir.join(safe_name);
                    if let Some(parent) = dest.parent() {
                        let _ = tokio::fs::create_dir_all(parent).await;
                    }
                    let mut cmd = Command::new("scp");
                    if !ssh_key_path.trim().is_empty() {
                        cmd.arg("-i").arg(ssh_key_path.trim());
                    }
                    let remote_spec =
                        format!("{}@{}:{}", user.trim(), host.trim(), remote_path.trim());
                    cmd.arg("-P")
                        .arg(port.to_string())
                        .arg("-o")
                        .arg("ConnectTimeout=10")
                        .arg("-o")
                        .arg("StrictHostKeyChecking=no")
                        .arg(remote_spec)
                        .arg(&dest);

                    match run_command_cancellable(cmd, cancel).await {
                        Ok(out) if out.status.success() => {
                            if let Some(p) = &progress {
                                p.update("scp", 1, 1, 0, 0, 1.0, "SCP 拉取完成");
                            }
                            Ok("SCP 拉取成功".into())
                        }
                        Ok(out) => {
                            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                            Err(format!("SCP 失败 ({:?}): {}", out.status.code(), stderr))
                        }
                        Err(e) => {
                            if cancel.is_some_and(|c| c.is_cancelled()) {
                                let _ = tokio::fs::remove_file(&dest).await;
                            }
                            Err(e)
                        }
                    }
                }
            },
            BackupTaskKind::ShellCommand {
                command,
                output_name,
            } => match sanitize_output_name(output_name) {
                Err(e) => Err(e),
                Ok(safe_name) => {
                    if let Some(p) = &progress {
                        p.update("command", 0, 1, 0, 0, 0.1, "正在执行自定义命令...");
                    }
                    let dest = backup_dir.join(safe_name);
                    if let Some(parent) = dest.parent() {
                        let _ = tokio::fs::create_dir_all(parent).await;
                    }
                    let cmd = if cfg!(windows) {
                        let mut c = Command::new("cmd");
                        c.arg("/C").arg(command);
                        c
                    } else {
                        let mut c = Command::new("sh");
                        c.arg("-c").arg(command);
                        c
                    };

                    match run_command_cancellable_to_file(cmd, &dest, cancel).await {
                        Ok(out) if out.status.success() => {
                            let bytes = tokio::fs::metadata(&dest)
                                .await
                                .map(|m| m.len())
                                .unwrap_or(0);
                            if let Some(p) = &progress {
                                p.update(
                                    "command",
                                    1,
                                    1,
                                    bytes,
                                    bytes,
                                    1.0,
                                    format!("命令执行完成 ({})", format_bytes_human(bytes)),
                                );
                            }
                            Ok(format!("命令输出已保存 ({bytes} 字节)"))
                        }
                        Ok(out) => {
                            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                            Err(format!("命令退出码 {:?}: {}", out.status.code(), stderr))
                        }
                        Err(e) => Err(e),
                    }
                }
            },
        }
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
            if cancel.is_some_and(|c| c.is_cancelled()) {
                warn!("任务 [{}] 已终止: {err}", task.name);
            } else {
                error!("任务 [{}] 失败: {err}", task.name);
            }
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
            "【百度网盘备份上传成功】".to_string(),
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
    let cancel = CancelToken::new();
    state.set_current_cancel(Some(cancel.clone()));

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
        let enabled_tasks: Vec<&BackupTask> = cfg.tasks.iter().filter(|t| t.enabled).collect();
        let total_tasks = enabled_tasks.len();
        for (idx, task) in enabled_tasks.into_iter().enumerate() {
            if cancel.is_cancelled() {
                break;
            }
            let progress_ctx = BackupProgressContext {
                state: state.clone(),
                run_id: record.id.clone(),
                current_task_index: idx + 1,
                total_tasks,
                task_name: task.name.clone(),
            };
            progress_ctx.update("starting", 0, 0, 0, 0, 0.0, "准备执行任务...");
            let result = execute_single_task(task, &backup_dir, Some(&cancel), Some(progress_ctx)).await;
            if !result.success {
                fail_count += 1;
            }
            record.task_results.push(result);
            state.upsert_record(record.clone()).await;
            if cancel.is_cancelled() {
                break;
            }
        }

        // 备份阶段完成，清空备份进度，由上传阶段进度条接管（如有上传）
        state.set_active_backup(None);

        // 2. 按配置决定是否上传百度网盘（支持按日期子目录归档）
        let should_upload =
            !cancel.is_cancelled() && override_upload.unwrap_or(cfg.schedule.auto_upload_baidu);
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
                Some(&cancel),
            )
            .await
            {
                Ok(mut results) => {
                    if cfg.schedule.delete_after_upload && !cancel.is_cancelled() {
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
                    if upload_fail_count == 0 && !cancel.is_cancelled() {
                        baidu::cleanup_old_date_archives(&cfg.baidu, &state).await;
                    }
                    record.upload_results = results;
                }
                Err(e) => {
                    upload_fail_count = 1;
                    upload_error_summary = e;
                }
            }
        }

        record.finished_at = Some(Local::now());

        if cancel.is_cancelled() {
            warn!("备份任务 [{}] 已被手动终止", record.id);
            let task_ok = record.task_results.iter().filter(|r| r.success).count();
            let up_ok = record.upload_results.iter().filter(|r| r.success).count();
            record.status = "cancelled".into();
            record.summary = format!(
                "任务已被手动终止（已完成备份 {task_ok}/{}，网盘上传 {up_ok}/{}）",
                record.task_results.len(),
                record.upload_results.len()
            );
            state.upsert_record(record).await;
            return;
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
    let cancel = CancelToken::new();
    state.set_current_cancel(Some(cancel.clone()));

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
            Some(&cancel),
        )
        .await
        {
            Ok(mut results) => {
                if cancel.is_cancelled() {
                    let ok_count = results.iter().filter(|r| r.success).count();
                    let total = results.len();
                    warn!("仅上传任务 [{}] 已被手动终止", record.id);
                    record.upload_results = results;
                    record.status = "cancelled".into();
                    record.summary = format!("上传任务已被手动终止（已完成 {ok_count}/{total}）");
                    record.finished_at = Some(Local::now());
                    state.upsert_record(record).await;
                    return;
                }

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
                if fail_count == 0 {
                    baidu::cleanup_old_date_archives(&cfg.baidu, &state).await;
                }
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
                if cancel.is_cancelled() {
                    warn!("仅上传任务 [{}] 已被手动终止", record.id);
                    record.status = "cancelled".into();
                    record.summary = "上传任务已被手动终止".into();
                    record.finished_at = Some(Local::now());
                    state.upsert_record(record).await;
                    return;
                }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn test_cancel_shell_command_task() {
        let cancel = CancelToken::new();
        let cancel_trigger = cancel.clone();
        let temp_dir = std::env::temp_dir().join(format!("backup_panel_test_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&temp_dir).unwrap();

        let sleep_cmd = if cfg!(windows) {
            "ping -n 10 127.0.0.1 >nul"
        } else {
            "sleep 10"
        };
        let task = BackupTask {
            id: "test-cancel-1".into(),
            name: "长耗时命令测试".into(),
            enabled: true,
            kind: BackupTaskKind::ShellCommand {
                command: sleep_cmd.into(),
                output_name: "sleep_out.txt".into(),
            },
        };

        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            cancel_trigger.cancel();
        });

        let start = Instant::now();
        let res = execute_single_task(&task, &temp_dir, Some(&cancel), None).await;
        let elapsed = start.elapsed();

        let _ = std::fs::remove_dir_all(&temp_dir);

        assert!(!res.success);
        assert_eq!(res.message, CANCELLED_MSG);
        assert!(
            elapsed < Duration::from_secs(3),
            "取消任务耗时过长: {:?}",
            elapsed
        );
    }

    #[test]
    fn test_should_exclude_patterns() {
        let patterns: Vec<String> = vec![
            "*.log",
            "log/",
            "**/node_modules",
            "**/__pycache__",
            "**/.git",
            "qinglong/ql/dep_cache",
            "cache*",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        assert!(should_exclude(Path::new("app/error.log"), &patterns));
        assert!(should_exclude(Path::new("qinglong/ql/log"), &patterns));
        assert!(should_exclude(Path::new("qinglong/ql/log/a.txt"), &patterns));
        assert!(should_exclude(Path::new("a/b/node_modules/pkg/index.js"), &patterns));
        assert!(should_exclude(Path::new("scripts/__pycache__/a.pyc"), &patterns));
        assert!(should_exclude(Path::new("repo/.git/HEAD"), &patterns));
        assert!(should_exclude(Path::new("qinglong/ql/dep_cache"), &patterns));
        assert!(should_exclude(
            Path::new("qinglong/ql/dep_cache/python3/lib.so"),
            &patterns
        ));
        assert!(should_exclude(Path::new("a/cache_data/1.bin"), &patterns));

        assert!(!should_exclude(Path::new("qinglong/ql/db/database.sqlite"), &patterns));
        assert!(!should_exclude(Path::new("qinglong/ql/config/config.sh"), &patterns));
        assert!(!should_exclude(Path::new("qinglong/ql/deps/sendNotify.js"), &patterns));
    }
}

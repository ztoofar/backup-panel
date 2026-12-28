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

use crate::baidu;
use crate::config::{BackupTask, BackupTaskKind, RunRecord, TaskResult};
use crate::state::AppState;
use crate::wechat;

fn sanitize_output_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.contains("..") || trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(format!("非法的输出文件名: {name}"));
    }
    Ok(trimmed.to_string())
}

fn archive_directory(source: &Path, dest_tar_gz: &Path) -> Result<String, String> {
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

    tar.append_dir_all(&root_name, source)
        .map_err(|e| format!("打包目录失败: {e}"))?;
    tar.finish().map_err(|e| format!("完成打包失败: {e}"))?;

    let size = std::fs::metadata(dest_tar_gz).map(|m| m.len()).unwrap_or(0);
    Ok(format!("目录已打包 ({size} 字节)"))
}

async fn execute_single_task(task: &BackupTask, backup_dir: &Path) -> TaskResult {
    let start = Instant::now();

    let res: Result<String, String> = match &task.kind {
        BackupTaskKind::LocalPath {
            source_path,
            output_name,
        } => {
            let src = PathBuf::from(source_path.trim());
            match sanitize_output_name(output_name) {
                Err(e) => Err(e),
                Ok(safe_name) => {
                    let dest = backup_dir.join(safe_name);
                    if !src.exists() {
                        Err(format!("源路径不存在: {}", src.display()))
                    } else if src.is_dir() {
                        tokio::task::spawn_blocking(move || archive_directory(&src, &dest))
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
        let mut fail_count = 0usize;
        let mut error_lines = Vec::new();
        for task in cfg.tasks.iter().filter(|t| t.enabled) {
            let result = execute_single_task(task, &backup_dir).await;
            if !result.success {
                fail_count += 1;
                error_lines.push(format!("- {}: {}", result.task_name, result.message));
            }
            record.task_results.push(result);
            state.upsert_record(record.clone()).await;
        }

        // 2. 发送备份阶段企业微信通知
        let backup_notice = if fail_count == 0 {
            format!(
                "【服务器备份通知】\n备份结果: 成功\n执行时间: {}\n详细信息:\n共完成 {} 个备份任务。",
                Local::now().format("%Y-%m-%d %H:%M:%S"),
                record.task_results.len()
            )
        } else {
            format!(
                "【服务器备份通知】\n备份结果: 部分失败\n执行时间: {}\n详细信息:\n共计 {} 个任务异常：\n{}",
                Local::now().format("%Y-%m-%d %H:%M:%S"),
                fail_count,
                error_lines.join("\n")
            )
        };
        wechat::send_wechat_notice(&cfg.wechat, &backup_notice).await;

        // 3. 按配置决定是否上传百度网盘
        let should_upload = override_upload.unwrap_or(cfg.schedule.auto_upload_baidu);
        let mut upload_fail_count = 0usize;
        let mut upload_error_summary = String::new();

        if should_upload {
            record.summary = "正在上传备份目录到百度网盘...".into();
            state.upsert_record(record.clone()).await;

            let uid = record.id.clone();
            match baidu::upload_directory(
                &backup_dir,
                &cfg.baidu,
                &state.store,
                Some((state.clone(), uid)),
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

                    let ok_list: Vec<String> = results
                        .iter()
                        .filter(|r| r.success)
                        .map(|r| r.remote_path.clone())
                        .collect();
                    upload_fail_count = results.iter().filter(|r| !r.success).count();
                    record.upload_results = results;

                    let del_hint = if cfg.schedule.delete_after_upload && deleted_count > 0 {
                        format!("\n（已自动清理 {deleted_count} 个本地备份文件）")
                    } else {
                        String::new()
                    };

                    let upload_notice = if !ok_list.is_empty() && upload_fail_count == 0 {
                        format!("✅ 所有文件已成功上传到百度网盘：\n{}{}", ok_list.join("\n"), del_hint)
                    } else if !ok_list.is_empty() {
                        format!(
                            "⚠ 百度网盘部分文件上传成功：{} 成功，{} 失败{}",
                            ok_list.len(),
                            upload_fail_count,
                            del_hint
                        )
                    } else if upload_fail_count > 0 {
                        "❌ 所有文件上传百度网盘失败，请登录面板查看详情。".into()
                    } else {
                        "ℹ 备份目录为空，无文件需要上传。".into()
                    };
                    wechat::send_wechat_notice(&cfg.wechat, &upload_notice).await;
                }
                Err(e) => {
                    upload_fail_count = 1;
                    upload_error_summary = e.clone();
                    let notice = format!("❌ 百度网盘上传中止：{e}");
                    wechat::send_wechat_notice(&cfg.wechat, &notice).await;
                }
            }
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
        state.is_running.store(false, Ordering::SeqCst);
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
        let cfg = state.config.read().await.clone();
        let backup_dir = PathBuf::from(&cfg.server.backup_dir);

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

        let uid = record.id.clone();
        match baidu::upload_directory(
            &backup_dir,
            &cfg.baidu,
            &state.store,
            Some((state.clone(), uid)),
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
                record.upload_results = results;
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
                record.status = "failed".into();
                record.summary = format!("上传失败: {e}");
            }
        }

        record.finished_at = Some(Local::now());
        state.upsert_record(record).await;
        state.is_running.store(false, Ordering::SeqCst);
    });

    Ok(id_ret)
}

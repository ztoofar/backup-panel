use axum::{
    body::{Body, Bytes},
    extract::{ConnectInfo, DefaultBodyLimit, Multipart, Path as AxumPath, Query, Request, State},
    http::{header, HeaderMap, StatusCode, Uri},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
    Json, Router,
};
use chrono::{DateTime, Local};
use flate2::read::GzDecoder;
use futures_util::stream;
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::Read;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;
use walkdir::WalkDir;

use crate::auth::{extract_session_token, hash_password, verify_password, SESSION_COOKIE_NAME};
use crate::backup;
use crate::baidu::{self, ProgressTracker};
use crate::config::{
    BackupTask, BackupTaskKind, BaiduConfig, LogConfig, ScheduleConfig, UpdateConfig, WechatConfig,
};
use crate::scheduler;
use crate::state::{AppState, UploadProgress};
use crate::updater;
use crate::wechat;

#[derive(RustEmbed)]
#[folder = "frontend/dist/"]
struct FrontendAssets;

pub fn build_router(state: Arc<AppState>) -> Router {
    let protected_api = Router::new()
        .route("/api/auth/password", post(auth_change_password))
        // 总览与备份目录文件操作
        .route("/api/dashboard", get(get_dashboard))
        .route("/api/backup-files/{name}", get(download_backup_file))
        .route("/api/backup-files/{name}", delete(delete_backup_file))
        // 任务管理与单任务测试
        .route("/api/tasks", post(create_task))
        .route("/api/tasks/{id}", put(update_task))
        .route("/api/tasks/{id}", delete(delete_task))
        .route("/api/tasks/{id}/test", post(test_single_task))
        // SSH 私钥管理（供远程 SCP 任务使用）
        .route("/api/ssh-keys", get(list_ssh_keys))
        .route(
            "/api/ssh-keys/upload",
            post(upload_ssh_key).layer(DefaultBodyLimit::max(256 * 1024)),
        )
        .route("/api/ssh-keys/{name}", delete(delete_ssh_key))
        // 定时、通知、网盘设置
        .route("/api/settings/schedule", put(update_schedule))
        .route("/api/settings/wechat", put(update_wechat))
        .route("/api/settings/wechat/test", post(test_wechat))
        .route("/api/settings/baidu", put(update_baidu))
        // 百度网盘授权、文件浏览与上传
        .route("/api/baidu/auth-url", get(get_baidu_auth_url))
        .route("/api/baidu/authorize", post(authorize_baidu))
        .route("/api/baidu/remote-files", get(list_baidu_remote_files))
        .route("/api/baidu/remote-files/delete", post(delete_baidu_remote_file))
        .route("/api/baidu/upload-local-path", post(upload_local_path))
        .route("/api/baidu/upload-progress/{id}", get(get_upload_progress))
        // 浏览器直传百度网盘（不落盘服务器，支持 4/16/32MB 分片内存直转）
        .route("/api/baidu/direct/precreate", post(direct_precreate_handler))
        .route(
            "/api/baidu/direct/part",
            post(direct_upload_part_handler).layer(DefaultBodyLimit::max(40 * 1024 * 1024)),
        )
        .route("/api/baidu/direct/create", post(direct_create_handler))
        .route(
            "/api/baidu/upload-file",
            post(upload_browser_file).layer(DefaultBodyLimit::max(1024 * 1024 * 1024)),
        )
        // 手动触发、终止与历史
        .route("/api/run/backup", post(trigger_backup))
        .route("/api/run/upload-backup-dir", post(trigger_upload_dir))
        .route("/api/run/cancel", post(cancel_running_job))
        .route("/api/history", get(get_history))
        // 在线更新、服务端口与配置导入导出
        .route("/api/system/server", put(update_server_config))
        .route("/api/system/update/config", put(update_updater_config))
        .route("/api/system/update/check", post(check_system_update))
        .route("/api/system/update/apply", post(apply_system_update))
        .route("/api/system/config/export", get(export_config))
        .route("/api/system/config/import", post(import_config))
        // 日志级别与实时日志
        .route("/api/system/logs", get(get_system_logs))
        .route("/api/system/logs/level", put(set_log_level))
        .route("/api/system/logs/clear", post(clear_system_logs))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_auth_middleware,
        ));

    Router::new()
        // 公开路由（登录、会话探测、版本号）
        .route("/api/auth/me", get(auth_me))
        .route("/api/auth/login", post(auth_login))
        .route("/api/auth/logout", post(auth_logout))
        .route("/api/system/version", get(get_version))
        .merge(protected_api)
        // 前后端分离产物静态托管 + SPA 回退
        .fallback(serve_frontend)
        .with_state(state)
}

async fn require_auth_middleware(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    let cookie = request
        .headers()
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok());
    if let Some(token) = extract_session_token(cookie) {
        if state.sessions.validate(&token).await {
            return next.run(request).await;
        }
    }
    err_resp(StatusCode::UNAUTHORIZED, "未登录或会话已过期").into_response()
}

fn serve_embedded_asset(path: &str, accept_gzip: bool) -> Option<Response> {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };

    // 优先使用构建期预压缩的 .gz 资源，节省二进制体积并加速外网首屏
    let gz_path = format!("{path}.gz");
    if let Some(gz_asset) = FrontendAssets::get(&gz_path) {
        if accept_gzip {
            return Some(
                (
                    StatusCode::OK,
                    [
                        (header::CONTENT_TYPE, mime.as_ref().to_string()),
                        (header::CACHE_CONTROL, cache.to_string()),
                        (header::CONTENT_ENCODING, "gzip".to_string()),
                        (header::VARY, "Accept-Encoding".to_string()),
                    ],
                    gz_asset.data.into_owned(),
                )
                    .into_response(),
            );
        }
        let mut decoder = GzDecoder::new(gz_asset.data.as_ref());
        let mut plain = Vec::new();
        if decoder.read_to_end(&mut plain).is_ok() {
            return Some(
                (
                    StatusCode::OK,
                    [
                        (header::CONTENT_TYPE, mime.as_ref().to_string()),
                        (header::CACHE_CONTROL, cache.to_string()),
                        (header::VARY, "Accept-Encoding".to_string()),
                    ],
                    plain,
                )
                    .into_response(),
            );
        }
    }

    FrontendAssets::get(path).map(|asset| {
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, mime.as_ref().to_string()),
                (header::CACHE_CONTROL, cache.to_string()),
            ],
            asset.data.into_owned(),
        )
            .into_response()
    })
}

async fn serve_frontend(uri: Uri, headers: HeaderMap) -> Response {
    let raw_path = uri.path().trim_start_matches('/');
    if raw_path.starts_with("api/") {
        return err_resp(StatusCode::NOT_FOUND, "API 路径不存在").into_response();
    }

    let accept_gzip = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("gzip"));

    let path = if raw_path.is_empty() {
        "index.html"
    } else {
        raw_path
    };

    if let Some(resp) = serve_embedded_asset(path, accept_gzip) {
        return resp;
    }

    if let Some(resp) = serve_embedded_asset("index.html", accept_gzip) {
        return resp;
    }

    (StatusCode::NOT_FOUND, "Frontend assets not found").into_response()
}

fn err_resp(status: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "error": msg.into() })))
}

fn trust_proxy_headers() -> bool {
    std::env::var("PANEL_TRUST_PROXY")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

fn client_key_from_request(headers: &HeaderMap, peer: SocketAddr) -> String {
    if trust_proxy_headers() {
        if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            if let Some(first) = xff.split(',').next().map(str::trim) {
                if !first.is_empty() {
                    return first.to_string();
                }
            }
        }
        if let Some(real_ip) = headers.get("x-real-ip").and_then(|v| v.to_str().ok()) {
            if !real_ip.trim().is_empty() {
                return real_ip.trim().to_string();
            }
        }
    }
    peer.ip().to_string()
}

async fn auth_me(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Json<Value> {
    let cookie = headers.get(header::COOKIE).and_then(|v| v.to_str().ok());
    let authed = match extract_session_token(cookie) {
        Some(tok) => state.sessions.validate(&tok).await,
        None => false,
    };
    let username = if authed {
        Some(state.config.read().await.auth.username.clone())
    } else {
        None
    };
    Json(json!({
        "authenticated": authed,
        "username": username
    }))
}

#[derive(Deserialize)]
struct LoginReq {
    username: String,
    password: String,
}

async fn auth_login(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<LoginReq>,
) -> Response {
    let client_key = client_key_from_request(&headers, peer);
    if let Err(remaining) = state.login_limiter.check_allowed(&client_key).await {
        return err_resp(
            StatusCode::TOO_MANY_REQUESTS,
            format!("连续登录失败次数过多，请 {remaining} 秒后再试"),
        )
        .into_response();
    }

    let cfg = state.config.read().await;
    let ok = req.username.trim() == cfg.auth.username
        && verify_password(&cfg.auth.password_salt, &req.password, &cfg.auth.password_hash);
    drop(cfg);

    if !ok {
        if let Some(lock_secs) = state.login_limiter.record_failure(&client_key).await {
            return err_resp(
                StatusCode::TOO_MANY_REQUESTS,
                format!("连续失败 5 次，已临时锁定 {lock_secs} 秒"),
            )
            .into_response();
        }
        return err_resp(StatusCode::UNAUTHORIZED, "用户名或密码错误").into_response();
    }

    state.login_limiter.record_success(&client_key).await;
    let token = state.sessions.create_session().await;
    let cookie = format!(
        "{SESSION_COOKIE_NAME}={token}; HttpOnly; Path=/; SameSite=Lax; Max-Age=604800"
    );

    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(json!({ "ok": true })),
    )
        .into_response()
}

async fn auth_logout(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Some(token) =
        extract_session_token(headers.get(header::COOKIE).and_then(|v| v.to_str().ok()))
    {
        state.sessions.remove(&token).await;
    }
    let cookie = format!("{SESSION_COOKIE_NAME}=; HttpOnly; Path=/; SameSite=Lax; Max-Age=0");
    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(json!({ "ok": true })),
    )
        .into_response()
}

#[derive(Deserialize)]
struct ChangePasswordReq {
    old_password: String,
    new_password: String,
}

async fn auth_change_password(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ChangePasswordReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if req.new_password.len() < 6 {
        return Err(err_resp(StatusCode::BAD_REQUEST, "新密码长度不能少于 6 位"));
    }

    let mut cfg = state.config.write().await;
    if !verify_password(
        &cfg.auth.password_salt,
        &req.old_password,
        &cfg.auth.password_hash,
    ) {
        return Err(err_resp(StatusCode::BAD_REQUEST, "原密码不正确"));
    }

    let new_salt = Uuid::new_v4().to_string();
    cfg.auth.password_hash = hash_password(&new_salt, &req.new_password);
    cfg.auth.password_salt = new_salt;
    state
        .store
        .save_config(&cfg)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    drop(cfg);

    state.sessions.clear_all().await;
    Ok(Json(json!({ "ok": true, "message": "密码已修改，请重新登录" })))
}

fn list_backup_files(dir: &str) -> Vec<Value> {
    let root = PathBuf::from(dir);
    if !root.exists() {
        return Vec::new();
    }

    let mut files = Vec::new();
    for entry in WalkDir::new(&root).into_iter().filter_map(|e| e.ok()) {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(rel) = entry.path().strip_prefix(&root) else {
            continue;
        };
        let rel_name = rel.to_string_lossy().replace('\\', "/");
        let modified = meta
            .modified()
            .ok()
            .map(|t| {
                let dt: DateTime<Local> = t.into();
                dt.format("%Y-%m-%d %H:%M:%S").to_string()
            })
            .unwrap_or_default();

        files.push(json!({
            "name": rel_name,
            "size": meta.len(),
            "modified": modified
        }));
    }
    files.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    files
}

fn validate_safe_relpath(name: &str) -> Result<PathBuf, (StatusCode, Json<Value>)> {
    let trimmed = name.trim().replace('\\', "/");
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return Err(err_resp(StatusCode::BAD_REQUEST, "非法文件名"));
    }
    let mut clean = PathBuf::new();
    for comp in Path::new(&trimmed).components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            _ => return Err(err_resp(StatusCode::BAD_REQUEST, "非法文件名")),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(err_resp(StatusCode::BAD_REQUEST, "非法文件名"));
    }
    Ok(clean)
}

async fn download_backup_file(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    let safe_rel = match validate_safe_relpath(&name) {
        Ok(n) => n,
        Err(e) => return e.into_response(),
    };
    let backup_dir = state.config.read().await.server.backup_dir.clone();
    let file_path = PathBuf::from(backup_dir).join(&safe_rel);
    if !file_path.is_file() {
        return err_resp(StatusCode::NOT_FOUND, "文件不存在").into_response();
    }

    let file = match tokio::fs::File::open(&file_path).await {
        Ok(f) => f,
        Err(e) => {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("打开文件失败: {e}"))
                .into_response()
        }
    };
    let file_len = file.metadata().await.map(|m| m.len()).ok();

    // 64KB 分块流式传输，避免大备份文件整块读入内存导致 OOM
    let chunk_stream = stream::try_unfold(file, |mut f| async move {
        let mut buf = vec![0u8; 64 * 1024];
        match f.read(&mut buf).await {
            Ok(0) => Ok(None),
            Ok(n) => {
                buf.truncate(n);
                Ok(Some((Bytes::from(buf), f)))
            }
            Err(e) => Err(e),
        }
    });

    let download_name = safe_rel
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "backup.bin".into());
    let disposition = format!(
        "attachment; filename=\"{}\"",
        download_name.replace('"', "_")
    );
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_DISPOSITION, disposition);
    if let Some(len) = file_len {
        builder = builder.header(header::CONTENT_LENGTH, len.to_string());
    }

    builder
        .body(Body::from_stream(chunk_stream))
        .unwrap_or_else(|e| {
            err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("构建响应失败: {e}"))
                .into_response()
        })
}

async fn delete_backup_file(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let safe_rel = validate_safe_relpath(&name)?;
    let backup_dir = PathBuf::from(state.config.read().await.server.backup_dir.clone());
    let file_path = backup_dir.join(&safe_rel);
    if !file_path.is_file() {
        return Err(err_resp(StatusCode::NOT_FOUND, "文件不存在"));
    }
    tokio::fs::remove_file(&file_path)
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("删除文件失败: {e}")))?;

    // 顺手清理可能变空的子目录（不删除备份根目录本身）
    let mut parent = file_path.parent();
    while let Some(dir) = parent {
        if dir == backup_dir {
            break;
        }
        if std::fs::remove_dir(dir).is_err() {
            break;
        }
        parent = dir.parent();
    }

    let display_name = safe_rel.to_string_lossy().replace('\\', "/");
    Ok(Json(json!({ "ok": true, "message": format!("已删除 {display_name}") })))
}

async fn get_dashboard(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let cfg = state.config.read().await.clone();
    let history = state.history.read().await.clone();
    let next_run = if cfg.schedule.enabled {
        scheduler::next_run_time(&cfg.schedule.cron_expr)
            .ok()
            .flatten()
            .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
    } else {
        None
    };

    let files = list_backup_files(&cfg.server.backup_dir);
    let baidu_status = baidu::token_status(&state.store);
    let active_upload = state.get_active_upload().await;
    let active_backup = state.get_active_backup();

    Ok(Json(json!({
        "version": updater::CURRENT_VERSION,
        "listen_addr": cfg.server.listen_addr,
        "is_running": state.is_running.load(Ordering::SeqCst),
        "active_backup": active_backup,
        "active_upload": active_upload,
        "next_run": next_run,
        "backup_dir": cfg.server.backup_dir,
        "schedule": cfg.schedule,
        "tasks": cfg.tasks,
        "baidu": cfg.baidu,
        "baidu_status": baidu_status,
        "wechat": cfg.wechat,
        "update": cfg.update,
        "logging": cfg.logging,
        "backup_files": files,
        "history": history
    })))
}

#[derive(Deserialize)]
struct TaskPayload {
    name: String,
    enabled: bool,
    #[serde(flatten)]
    kind: BackupTaskKind,
}

async fn create_task(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<TaskPayload>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if payload.name.trim().is_empty() {
        return Err(err_resp(StatusCode::BAD_REQUEST, "任务名称不能为空"));
    }

    let task = BackupTask {
        id: Uuid::new_v4().to_string(),
        name: payload.name.trim().to_string(),
        enabled: payload.enabled,
        kind: payload.kind,
    };

    let mut cfg = state.config.write().await;
    cfg.tasks.push(task.clone());
    state
        .store
        .save_config(&cfg)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    Ok(Json(json!({ "ok": true, "task": task })))
}

async fn update_task(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    Json(payload): Json<TaskPayload>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let mut cfg = state.config.write().await;
    let Some(existing) = cfg.tasks.iter_mut().find(|t| t.id == id) else {
        return Err(err_resp(StatusCode::NOT_FOUND, "未找到该任务"));
    };

    existing.name = payload.name.trim().to_string();
    existing.enabled = payload.enabled;
    existing.kind = payload.kind;
    let updated = existing.clone();

    state
        .store
        .save_config(&cfg)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    Ok(Json(json!({ "ok": true, "task": updated })))
}

async fn delete_task(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let mut cfg = state.config.write().await;
    let before = cfg.tasks.len();
    cfg.tasks.retain(|t| t.id != id);
    if cfg.tasks.len() == before {
        return Err(err_resp(StatusCode::NOT_FOUND, "未找到该任务"));
    }
    state
        .store
        .save_config(&cfg)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    Ok(Json(json!({ "ok": true })))
}

async fn test_single_task(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let (task, backup_dir) = {
        let cfg = state.config.read().await;
        let Some(t) = cfg.tasks.iter().find(|t| t.id == id).cloned() else {
            return Err(err_resp(StatusCode::NOT_FOUND, "未找到该任务"));
        };
        (t, PathBuf::from(&cfg.server.backup_dir))
    };

    struct TestProgressGuard {
        state: Arc<AppState>,
        owned: bool,
    }
    impl Drop for TestProgressGuard {
        fn drop(&mut self) {
            if self.owned {
                self.state.set_active_backup(None);
            }
        }
    }

    let track_progress = !state.is_running.load(Ordering::SeqCst);
    let _progress_guard = TestProgressGuard {
        state: state.clone(),
        owned: track_progress,
    };
    let progress_ctx = if track_progress {
        let ctx = backup::BackupProgressContext {
            state: state.clone(),
            run_id: format!("test-{}", task.id),
            current_task_index: 1,
            total_tasks: 1,
            task_name: format!("测试：{}", task.name),
        };
        ctx.update("starting", 0, 0, 0, 0, 0.0, "准备执行测试...");
        Some(ctx)
    } else {
        None
    };

    let _ = tokio::fs::create_dir_all(&backup_dir).await;
    let result = backup::execute_single_task(&task, &backup_dir, None, progress_ctx).await;
    Ok(Json(json!({
        "ok": result.success,
        "result": result
    })))
}

#[derive(Deserialize)]
struct UpdateScheduleReq {
    backup_dir: String,
    enabled: bool,
    cron_expr: String,
    auto_upload_baidu: bool,
    #[serde(default = "default_true")]
    delete_after_upload: bool,
}

async fn update_schedule(
    State(state): State<Arc<AppState>>,
    Json(req): Json<UpdateScheduleReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if req.backup_dir.trim().is_empty() {
        return Err(err_resp(StatusCode::BAD_REQUEST, "备份目录不能为空"));
    }

    let next_run = scheduler::next_run_time(&req.cron_expr)
        .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e))?
        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string());

    let mut cfg = state.config.write().await;
    cfg.server.backup_dir = req.backup_dir.trim().to_string();
    cfg.schedule.enabled = req.enabled;
    cfg.schedule.cron_expr = req.cron_expr.trim().to_string();
    cfg.schedule.auto_upload_baidu = req.auto_upload_baidu;
    cfg.schedule.delete_after_upload = req.delete_after_upload;

    state
        .store
        .save_config(&cfg)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    Ok(Json(json!({
        "ok": true,
        "next_run": if req.enabled { next_run } else { None }
    })))
}

async fn update_wechat(
    State(state): State<Arc<AppState>>,
    Json(req): Json<WechatConfig>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let mut cfg = state.config.write().await;
    cfg.wechat = req;
    state
        .store
        .save_config(&cfg)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    Ok(Json(json!({ "ok": true })))
}

async fn test_wechat(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let wechat_cfg = state.config.read().await.wechat.clone();
    if wechat_cfg.webhook_url.trim().is_empty() {
        return Err(err_resp(StatusCode::BAD_REQUEST, "请先填写并保存 Webhook URL"));
    }
    let test_cfg = WechatConfig {
        enabled: true,
        webhook_url: wechat_cfg.webhook_url,
    };
    wechat::send_wechat_notice(
        &state.direct_client,
        &test_cfg,
        &format!(
            "【备份面板测试通知】\n连接成功！\n发送时间: {}",
            Local::now().format("%Y-%m-%d %H:%M:%S")
        ),
    )
    .await;
    Ok(Json(
        json!({ "ok": true, "message": "测试消息已发送，请检查企业微信群" }),
    ))
}

async fn update_baidu(
    State(state): State<Arc<AppState>>,
    Json(req): Json<BaiduConfig>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let mut cfg = state.config.write().await;
    cfg.baidu = req;
    state
        .store
        .save_config(&cfg)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    Ok(Json(json!({ "ok": true })))
}

async fn get_baidu_auth_url(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let baidu_cfg = state.config.read().await.baidu.clone();
    let url = baidu::build_auth_url(&baidu_cfg).map_err(|e| err_resp(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "auth_url": url })))
}

#[derive(Deserialize)]
struct AuthorizeBaiduReq {
    code: String,
}

async fn authorize_baidu(
    State(state): State<Arc<AppState>>,
    Json(req): Json<AuthorizeBaiduReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if req.code.trim().is_empty() {
        return Err(err_resp(StatusCode::BAD_REQUEST, "授权码 code 不能为空"));
    }
    let baidu_cfg = state.config.read().await.baidu.clone();
    baidu::exchange_code(&state.direct_client, &baidu_cfg, &state.store, &req.code)
        .await
        .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e))?;

    Ok(Json(json!({
        "ok": true,
        "status": baidu::token_status(&state.store)
    })))
}

#[derive(Deserialize)]
struct RemoteFilesQuery {
    dir: Option<String>,
}

async fn list_baidu_remote_files(
    State(state): State<Arc<AppState>>,
    Query(q): Query<RemoteFilesQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let baidu_cfg = state.config.read().await.baidu.clone();
    let dir = q
        .dir
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| baidu_cfg.remote_base_path.clone());
    let files = baidu::list_remote_files(&dir, &baidu_cfg, &state)
        .await
        .map_err(|e| err_resp(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({
        "ok": true,
        "dir": dir,
        "files": files
    })))
}

#[derive(Deserialize)]
struct DeleteRemoteFileReq {
    path: String,
}

async fn delete_baidu_remote_file(
    State(state): State<Arc<AppState>>,
    Json(req): Json<DeleteRemoteFileReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if req.path.trim().is_empty() {
        return Err(err_resp(StatusCode::BAD_REQUEST, "网盘路径不能为空"));
    }
    let baidu_cfg = state.config.read().await.baidu.clone();
    baidu::delete_remote_file(req.path.trim(), &baidu_cfg, &state)
        .await
        .map_err(|e| err_resp(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({
        "ok": true,
        "message": format!("已删除网盘路径: {}", req.path.trim())
    })))
}

#[derive(Deserialize)]
struct UploadLocalPathReq {
    local_path: String,
    remote_subdir: Option<String>,
    upload_id: Option<String>,
}

async fn get_upload_progress(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let progress = state.get_upload_progress(&id).await;
    Ok(Json(json!({ "progress": progress })))
}

async fn upload_local_path(
    State(state): State<Arc<AppState>>,
    Json(req): Json<UploadLocalPathReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let local_path = PathBuf::from(req.local_path.trim());
    if !local_path.exists() {
        return Err(err_resp(StatusCode::BAD_REQUEST, "服务器本地路径不存在"));
    }

    let upload_id = req
        .upload_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    let mut baidu_cfg = state.config.read().await.baidu.clone();
    if let Some(sub) = req.remote_subdir.as_deref() {
        let sub = sub.trim();
        if !sub.is_empty() {
            baidu_cfg.remote_base_path =
                baidu::normalize_remote_path(&baidu_cfg.remote_base_path, sub);
        }
    }

    if local_path.is_file() {
        let file_name = local_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "uploaded_file".into());
        let remote_path = baidu::normalize_remote_path(&baidu_cfg.remote_base_path, &file_name);
        let tracker = ProgressTracker {
            state: state.clone(),
            upload_id: upload_id.clone(),
            file_index: 1,
            total_files: 1,
        };
        let res = baidu::upload_single_file(
            &local_path,
            &remote_path,
            &baidu_cfg,
            &state,
            Some(&tracker),
            None,
        )
        .await;
        match res {
            Ok(()) => {
                state
                    .set_upload_progress(UploadProgress {
                        id: upload_id.clone(),
                        file_name,
                        remote_path: remote_path.clone(),
                        phase: "done".into(),
                        current_file_index: 1,
                        total_files: 1,
                        uploaded_parts: 1,
                        total_parts: 1,
                        uploaded_bytes: 0,
                        total_bytes: 0,
                        percent: 100,
                        message: format!("文件已上传至 {remote_path}"),
                    })
                    .await;
                Ok(Json(json!({
                    "ok": true,
                    "upload_id": upload_id,
                    "message": format!("文件已上传至 {remote_path}")
                })))
            }
            Err(e) => {
                state
                    .set_upload_progress(UploadProgress {
                        id: upload_id,
                        file_name,
                        remote_path,
                        phase: "error".into(),
                        current_file_index: 1,
                        total_files: 1,
                        uploaded_parts: 0,
                        total_parts: 0,
                        uploaded_bytes: 0,
                        total_bytes: 0,
                        percent: 0,
                        message: e.clone(),
                    })
                    .await;
                Err(err_resp(StatusCode::BAD_GATEWAY, e))
            }
        }
    } else {
        let results =
            baidu::upload_directory(&local_path, &baidu_cfg, &state, Some(upload_id.clone()), None)
                .await
                .map_err(|e| err_resp(StatusCode::BAD_GATEWAY, e))?;
        let ok = results.iter().filter(|r| r.success).count();
        let total = results.len();
        Ok(Json(json!({
            "ok": ok == total,
            "upload_id": upload_id,
            "message": format!("目录上传完成：{ok}/{total} 成功"),
            "results": results
        })))
    }
}

#[derive(Deserialize)]
struct DirectPrecreateReq {
    file_name: String,
    remote_subdir: Option<String>,
    size: u64,
    block_list: Vec<String>,
}

async fn direct_precreate_handler(
    State(state): State<Arc<AppState>>,
    Json(req): Json<DirectPrecreateReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let clean_name = req.file_name.trim().replace(['/', '\\'], "_");
    if clean_name.is_empty() {
        return Err(err_resp(StatusCode::BAD_REQUEST, "文件名不能为空"));
    }
    let baidu_cfg = state.config.read().await.baidu.clone();
    let base = match req.remote_subdir.as_deref().map(str::trim) {
        Some(sub) if !sub.is_empty() => {
            baidu::normalize_remote_path(&baidu_cfg.remote_base_path, sub)
        }
        _ => baidu_cfg.remote_base_path.clone(),
    };
    let remote_path = baidu::normalize_remote_path(&base, &clean_name);

    let uploadid = baidu::direct_precreate(
        &remote_path,
        req.size,
        &req.block_list,
        &baidu_cfg,
        &state,
    )
    .await
    .map_err(|e| err_resp(StatusCode::BAD_GATEWAY, e))?;

    Ok(Json(json!({
        "ok": true,
        "uploadid": uploadid,
        "remote_path": remote_path
    })))
}

#[derive(Deserialize)]
struct DirectPartQuery {
    remote_path: String,
    uploadid: String,
    partseq: usize,
}

async fn direct_upload_part_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<DirectPartQuery>,
    body: Bytes,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let baidu_cfg = state.config.read().await.baidu.clone();
    baidu::direct_upload_part(
        &q.remote_path,
        &q.uploadid,
        q.partseq,
        body,
        &baidu_cfg,
        &state,
    )
    .await
    .map_err(|e| err_resp(StatusCode::BAD_GATEWAY, e))?;

    Ok(Json(json!({ "ok": true, "partseq": q.partseq })))
}

#[derive(Deserialize)]
struct DirectCreateReq {
    remote_path: String,
    size: u64,
    uploadid: String,
    block_list: Vec<String>,
}

async fn direct_create_handler(
    State(state): State<Arc<AppState>>,
    Json(req): Json<DirectCreateReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let baidu_cfg = state.config.read().await.baidu.clone();
    baidu::direct_create_file(
        &req.remote_path,
        req.size,
        &req.uploadid,
        &req.block_list,
        &baidu_cfg,
        &state,
    )
    .await
    .map_err(|e| err_resp(StatusCode::BAD_GATEWAY, e))?;

    Ok(Json(json!({
        "ok": true,
        "remote_path": req.remote_path,
        "message": format!("已直接上传至百度网盘（未占用服务器磁盘）: {}", req.remote_path)
    })))
}

#[derive(Deserialize)]
struct UploadBrowserQuery {
    upload_id: Option<String>,
}

async fn upload_browser_file(
    State(state): State<Arc<AppState>>,
    Query(query): Query<UploadBrowserQuery>,
    mut multipart: Multipart,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let upload_id = query
        .upload_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    let mut remote_subdir = String::new();
    let mut temp_file_path: Option<PathBuf> = None;
    let mut original_name = String::new();

    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|e| err_resp(StatusCode::BAD_REQUEST, format!("解析上传表单失败: {e}")))?
    {
        let field_name = field.name().unwrap_or_default().to_string();
        if field_name == "remote_subdir" {
            remote_subdir = field.text().await.unwrap_or_default();
        } else if field_name == "file" {
            original_name = field
                .file_name()
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("upload_{}.bin", Uuid::new_v4()));

            let tmp_dir = state.store.data_dir.join("tmp_uploads");
            let _ = tokio::fs::create_dir_all(&tmp_dir).await;
            let tmp_path = tmp_dir.join(format!(
                "{}_{}",
                Uuid::new_v4(),
                original_name.replace(['/', '\\'], "_")
            ));

            let mut file = tokio::fs::File::create(&tmp_path).await.map_err(|e| {
                err_resp(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("创建临时文件失败: {e}"),
                )
            })?;

            while let Some(chunk) = field
                .chunk()
                .await
                .map_err(|e| err_resp(StatusCode::BAD_REQUEST, format!("读取上传流失败: {e}")))?
            {
                file.write_all(&chunk).await.map_err(|e| {
                    err_resp(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("写入临时文件失败: {e}"),
                    )
                })?;
            }
            file.flush().await.ok();
            temp_file_path = Some(tmp_path);
        }
    }

    let Some(tmp_path) = temp_file_path else {
        return Err(err_resp(StatusCode::BAD_REQUEST, "未收到上传文件"));
    };

    let baidu_cfg = state.config.read().await.baidu.clone();
    let base = if remote_subdir.trim().is_empty() {
        baidu_cfg.remote_base_path.clone()
    } else {
        baidu::normalize_remote_path(&baidu_cfg.remote_base_path, remote_subdir.trim())
    };
    let remote_path = baidu::normalize_remote_path(&base, &original_name);

    let tracker = ProgressTracker {
        state: state.clone(),
        upload_id: upload_id.clone(),
        file_index: 1,
        total_files: 1,
    };

    let upload_res =
        baidu::upload_single_file(&tmp_path, &remote_path, &baidu_cfg, &state, Some(&tracker), None)
            .await;
    let _ = tokio::fs::remove_file(&tmp_path).await;

    match upload_res {
        Ok(()) => Ok(Json(json!({
            "ok": true,
            "upload_id": upload_id,
            "remote_path": remote_path,
            "message": format!("已上传至百度网盘: {remote_path}")
        }))),
        Err(e) => Err(err_resp(StatusCode::BAD_GATEWAY, e)),
    }
}

#[derive(Deserialize, Default)]
struct TriggerBackupReq {
    upload_baidu: Option<bool>,
}

async fn trigger_backup(
    State(state): State<Arc<AppState>>,
    payload: Option<Json<TriggerBackupReq>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let upload_opt = payload.and_then(|p| p.0.upload_baidu);
    let run_id = backup::run_backup_job(state, "manual", upload_opt)
        .await
        .map_err(|e| err_resp(StatusCode::CONFLICT, e))?;
    Ok(Json(json!({ "ok": true, "run_id": run_id })))
}

async fn trigger_upload_dir(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let run_id = backup::run_upload_only_job(state)
        .await
        .map_err(|e| err_resp(StatusCode::CONFLICT, e))?;
    Ok(Json(json!({ "ok": true, "run_id": run_id })))
}

async fn cancel_running_job(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !state.is_running.load(Ordering::SeqCst) {
        return Err(err_resp(StatusCode::CONFLICT, "当前没有正在运行的任务"));
    }
    if state.cancel_current_job() {
        Ok(Json(json!({
            "ok": true,
            "message": "已发送终止信号，任务正在停止..."
        })))
    } else {
        Err(err_resp(StatusCode::CONFLICT, "当前没有可终止的任务"))
    }
}

async fn get_history(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let history = state.history.read().await.clone();
    Ok(Json(json!({ "history": history })))
}

async fn get_version() -> Json<Value> {
    Json(json!({ "version": updater::CURRENT_VERSION }))
}

#[derive(Deserialize)]
struct UpdateServerReq {
    host: Option<String>,
    port: u16,
    #[serde(default = "default_true")]
    restart: bool,
}

fn default_true() -> bool {
    true
}

async fn update_server_config(
    State(state): State<Arc<AppState>>,
    Json(req): Json<UpdateServerReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if req.port == 0 {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "端口必须在 1 ~ 65535 之间",
        ));
    }

    let mut cfg = state.config.write().await;
    let host = req
        .host
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| {
            cfg.server
                .listen_addr
                .rsplit_once(':')
                .map(|(h, _)| h.to_string())
                .unwrap_or_else(|| "0.0.0.0".into())
        });

    let new_addr = format!("{host}:{}", req.port);
    if new_addr.parse::<std::net::SocketAddr>().is_err() {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            format!("监听地址格式无效: {new_addr}"),
        ));
    }

    cfg.server.listen_addr = new_addr.clone();
    state
        .store
        .save_config(&cfg)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    drop(cfg);

    if req.restart {
        tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
            std::process::exit(0);
        });
    }

    Ok(Json(json!({
        "ok": true,
        "listen_addr": new_addr,
        "port": req.port,
        "message": if req.restart {
            format!("监听端口已修改为 {}，服务正在重启，请使用新端口访问", req.port)
        } else {
            format!("监听端口已保存为 {}，下次重启后生效", req.port)
        }
    })))
}

async fn update_updater_config(
    State(state): State<Arc<AppState>>,
    Json(req): Json<UpdateConfig>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let mut cfg = state.config.write().await;
    cfg.update = req;
    state
        .store
        .save_config(&cfg)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true })))
}

async fn check_system_update(
    State(state): State<Arc<AppState>>,
    payload: Option<Json<UpdateConfig>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let update_cfg = match payload {
        Some(Json(c)) => c,
        None => state.config.read().await.update.clone(),
    };
    let info = updater::check_update(&update_cfg)
        .await
        .map_err(|e| err_resp(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "ok": true, "update": info })))
}

async fn apply_system_update(
    State(state): State<Arc<AppState>>,
    payload: Option<Json<UpdateConfig>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if state.is_running.load(Ordering::SeqCst) {
        return Err(err_resp(
            StatusCode::CONFLICT,
            "当前有备份或上传任务正在运行，请等待完成后再更新",
        ));
    }
    let update_cfg = match payload {
        Some(Json(c)) => c,
        None => state.config.read().await.update.clone(),
    };
    let info = updater::download_and_apply_update(&update_cfg)
        .await
        .map_err(|e| err_resp(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({
        "ok": true,
        "message": format!("已更新至 v{}，服务正在重启，请稍候...", info.latest_version),
        "update": info
    })))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PortableConfig {
    backup_dir: String,
    schedule: ScheduleConfig,
    tasks: Vec<BackupTask>,
    baidu: BaiduConfig,
    wechat: WechatConfig,
    #[serde(default)]
    update: UpdateConfig,
    #[serde(default)]
    logging: LogConfig,
}

async fn export_config(State(state): State<Arc<AppState>>) -> Json<Value> {
    let cfg = state.config.read().await;
    let portable = PortableConfig {
        backup_dir: cfg.server.backup_dir.clone(),
        schedule: cfg.schedule.clone(),
        tasks: cfg.tasks.clone(),
        baidu: cfg.baidu.clone(),
        wechat: cfg.wechat.clone(),
        update: cfg.update.clone(),
        logging: cfg.logging.clone(),
    };
    Json(json!({
        "exported_at": Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        "version": updater::CURRENT_VERSION,
        "config": portable
    }))
}

async fn import_config(
    State(state): State<Arc<AppState>>,
    Json(req): Json<PortableConfig>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if req.backup_dir.trim().is_empty() {
        return Err(err_resp(StatusCode::BAD_REQUEST, "backup_dir 不能为空"));
    }
    if req.schedule.enabled {
        scheduler::parse_cron(&req.schedule.cron_expr)
            .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e))?;
    }

    let mut cfg = state.config.write().await;
    cfg.server.backup_dir = req.backup_dir.trim().to_string();
    cfg.schedule = req.schedule;
    cfg.tasks = req.tasks;
    cfg.baidu = req.baidu;
    cfg.wechat = req.wechat;
    cfg.update = req.update;
    cfg.logging = req.logging.clone();

    state
        .store
        .save_config(&cfg)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let _ = state.logger.set_level(&req.logging.level);

    Ok(Json(json!({
        "ok": true,
        "message": "配置导入成功并已立即生效"
    })))
}

#[derive(Deserialize)]
struct LogQuery {
    limit: Option<usize>,
    keyword: Option<String>,
    level: Option<String>,
}

async fn get_system_logs(
    State(state): State<Arc<AppState>>,
    Query(q): Query<LogQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let current_level = state.config.read().await.logging.level.clone();
    let lines = state.logger.buffer.query(
        q.limit.unwrap_or(200),
        q.keyword.as_deref(),
        q.level.as_deref(),
    );
    Ok(Json(json!({
        "level": current_level,
        "count": lines.len(),
        "lines": lines
    })))
}

#[derive(Deserialize)]
struct SetLogLevelReq {
    level: String,
}

async fn set_log_level(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SetLogLevelReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let normalized = state
        .logger
        .set_level(&req.level)
        .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e))?;

    let mut cfg = state.config.write().await;
    cfg.logging.level = normalized.clone();
    state
        .store
        .save_config(&cfg)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    Ok(Json(json!({
        "ok": true,
        "level": normalized,
        "message": format!("日志级别已设置为 {normalized} 并即时生效")
    })))
}

async fn clear_system_logs(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    state.logger.buffer.clear();
    Ok(Json(json!({ "ok": true, "message": "日志缓冲已清空" })))
}

fn validate_ssh_key_name(raw: &str) -> Result<String, (StatusCode, Json<Value>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "私钥文件名不能为空且长度不能超过 128",
        ));
    }
    if trimmed.starts_with('.') || trimmed.contains("..") {
        return Err(err_resp(StatusCode::BAD_REQUEST, "私钥文件名不合法"));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "私钥文件名仅支持字母、数字、点、下划线和连字符",
        ));
    }
    Ok(trimmed.to_string())
}

fn resolve_abs_path(path: &Path) -> String {
    path.canonicalize()
        .unwrap_or_else(|_| {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        })
        .to_string_lossy()
        .to_string()
}

async fn list_ssh_keys(State(state): State<Arc<AppState>>) -> Json<Value> {
    let dir = state.store.ssh_keys_dir();
    let mut keys = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if name.ends_with(".tmp") || name.starts_with('.') {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let modified = meta
                .modified()
                .ok()
                .map(|t| {
                    let dt: DateTime<Local> = t.into();
                    dt.format("%Y-%m-%d %H:%M:%S").to_string()
                })
                .unwrap_or_default();
            keys.push(json!({
                "name": name,
                "path": resolve_abs_path(&path),
                "size": meta.len(),
                "modified": modified
            }));
        }
    }
    keys.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    Json(json!({ "keys": keys }))
}

async fn upload_ssh_key(
    State(state): State<Arc<AppState>>,
    mut multipart: Multipart,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let mut custom_name: Option<String> = None;
    let mut file_name: Option<String> = None;
    let mut key_bytes: Option<Vec<u8>> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| err_resp(StatusCode::BAD_REQUEST, format!("解析上传表单失败: {e}")))?
    {
        let field_name = field.name().unwrap_or_default().to_string();
        if field_name == "name" {
            let text = field
                .text()
                .await
                .map_err(|e| err_resp(StatusCode::BAD_REQUEST, format!("读取私钥名称失败: {e}")))?;
            if !text.trim().is_empty() {
                custom_name = Some(text.trim().to_string());
            }
        } else if field_name == "file" {
            if let Some(fname) = field.file_name() {
                let base = Path::new(fname)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default();
                if !base.is_empty() {
                    file_name = Some(base.to_string());
                }
            }
            let bytes = field
                .bytes()
                .await
                .map_err(|e| err_resp(StatusCode::BAD_REQUEST, format!("读取私钥文件失败: {e}")))?;
            key_bytes = Some(bytes.to_vec());
        } else if field_name == "content" {
            let text = field
                .text()
                .await
                .map_err(|e| err_resp(StatusCode::BAD_REQUEST, format!("读取私钥内容失败: {e}")))?;
            if !text.trim().is_empty() {
                key_bytes = Some(text.into_bytes());
            }
        }
    }

    let raw_bytes = key_bytes.ok_or_else(|| err_resp(StatusCode::BAD_REQUEST, "请先选择私钥文件"))?;
    if raw_bytes.is_empty() {
        return Err(err_resp(StatusCode::BAD_REQUEST, "私钥文件内容为空"));
    }
    if raw_bytes.len() > 256 * 1024 {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "私钥文件过大（不能超过 256 KB）",
        ));
    }

    let raw_text = String::from_utf8(raw_bytes)
        .map_err(|_| err_resp(StatusCode::BAD_REQUEST, "私钥文件必须为 UTF-8 文本格式"))?;
    let mut normalized = raw_text.replace("\r\n", "\n").replace('\r', "\n");
    if normalized.trim().is_empty() {
        return Err(err_resp(StatusCode::BAD_REQUEST, "私钥文件内容为空"));
    }
    if !normalized.ends_with('\n') {
        normalized.push('\n');
    }

    let raw_name = custom_name
        .or(file_name)
        .unwrap_or_else(|| "id_ed25519".to_string());
    let safe_name = validate_ssh_key_name(&raw_name)?;

    let dir = state.store.ssh_keys_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("创建私钥目录失败: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }

    let target = dir.join(&safe_name);
    let tmp = dir.join(format!(".{safe_name}.{}.tmp", Uuid::new_v4()));
    std::fs::write(&tmp, normalized.as_bytes())
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("保存私钥失败: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            err_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("设置私钥权限 600 失败: {e}"),
            )
        })?;
    }
    std::fs::rename(&tmp, &target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        err_resp(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("写入私钥文件失败: {e}"),
        )
    })?;

    let abs_path = resolve_abs_path(&target);
    Ok(Json(json!({
        "ok": true,
        "name": safe_name,
        "path": abs_path,
        "message": format!("SSH 私钥「{safe_name}」已上传并设置 600 权限")
    })))
}

async fn delete_ssh_key(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let safe_name = validate_ssh_key_name(&name)?;
    let target = state.store.ssh_keys_dir().join(&safe_name);
    if !target.exists() {
        return Err(err_resp(StatusCode::NOT_FOUND, "私钥文件不存在"));
    }
    std::fs::remove_file(&target)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("删除私钥失败: {e}")))?;
    Ok(Json(json!({
        "ok": true,
        "message": format!("SSH 私钥「{safe_name}」已删除")
    })))
}

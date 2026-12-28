use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, Multipart, Path as AxumPath, Query, State},
    http::{header, HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
    Json, Router,
};
use chrono::{DateTime, Local};
use rust_embed::RustEmbed;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tower_http::cors::CorsLayer;
use uuid::Uuid;

use crate::auth::{extract_session_token, hash_password, verify_password, SESSION_COOKIE_NAME};
use crate::backup;
use crate::baidu::{self, ProgressTracker};
use crate::config::{BackupTask, BackupTaskKind, BaiduConfig, UpdateConfig, WechatConfig};
use crate::scheduler;
use crate::state::{AppState, UploadProgress};
use crate::updater;
use crate::wechat;

#[derive(RustEmbed)]
#[folder = "frontend/dist/"]
struct FrontendAssets;

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        // 鉴权
        .route("/api/auth/me", get(auth_me))
        .route("/api/auth/login", post(auth_login))
        .route("/api/auth/logout", post(auth_logout))
        .route("/api/auth/password", post(auth_change_password))
        // 总览与配置
        .route("/api/dashboard", get(get_dashboard))
        .route("/api/tasks", post(create_task))
        .route("/api/tasks/{id}", put(update_task))
        .route("/api/tasks/{id}", delete(delete_task))
        .route("/api/settings/schedule", put(update_schedule))
        .route("/api/settings/wechat", put(update_wechat))
        .route("/api/settings/wechat/test", post(test_wechat))
        .route("/api/settings/baidu", put(update_baidu))
        // 百度网盘授权与上传
        .route("/api/baidu/auth-url", get(get_baidu_auth_url))
        .route("/api/baidu/authorize", post(authorize_baidu))
        .route("/api/baidu/upload-local-path", post(upload_local_path))
        .route("/api/baidu/upload-progress/{id}", get(get_upload_progress))
        // 浏览器直传百度网盘（不落盘服务器，4MB 分片内存直转）
        .route("/api/baidu/direct/precreate", post(direct_precreate_handler))
        .route(
            "/api/baidu/direct/part",
            post(direct_upload_part_handler).layer(DefaultBodyLimit::max(8 * 1024 * 1024)),
        )
        .route("/api/baidu/direct/create", post(direct_create_handler))
        .route(
            "/api/baidu/upload-file",
            post(upload_browser_file).layer(DefaultBodyLimit::max(1024 * 1024 * 1024)), // 兼容旧版单请求直传
        )
        // 手动触发与历史
        .route("/api/run/backup", post(trigger_backup))
        .route("/api/run/upload-backup-dir", post(trigger_upload_dir))
        .route("/api/history", get(get_history))
        // 在线更新与服务配置
        .route("/api/system/version", get(get_version))
        .route("/api/system/server", put(update_server_config))
        .route("/api/system/update/config", put(update_updater_config))
        .route("/api/system/update/check", post(check_system_update))
        .route("/api/system/update/apply", post(apply_system_update))
        // 日志级别与实时日志
        .route("/api/system/logs", get(get_system_logs))
        .route("/api/system/logs/level", put(set_log_level))
        .route("/api/system/logs/clear", post(clear_system_logs))
        // 前后端分离产物静态托管 + SPA 回退
        .fallback(serve_frontend)
        .layer(CorsLayer::very_permissive())
        .with_state(state)
}

async fn serve_frontend(uri: Uri) -> Response {
    let raw_path = uri.path().trim_start_matches('/');
    if raw_path.starts_with("api/") {
        return err_resp(StatusCode::NOT_FOUND, "API 路径不存在").into_response();
    }

    let path = if raw_path.is_empty() {
        "index.html"
    } else {
        raw_path
    };

    if let Some(asset) = FrontendAssets::get(path) {
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        let cache = if path.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        return (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, mime.as_ref().to_string()),
                (header::CACHE_CONTROL, cache.to_string()),
            ],
            asset.data.into_owned(),
        )
            .into_response();
    }

    // SPA 回退到 index.html
    if let Some(index) = FrontendAssets::get("index.html") {
        return (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8".to_string()),
                (header::CACHE_CONTROL, "no-cache".to_string()),
            ],
            index.data.into_owned(),
        )
            .into_response();
    }

    (StatusCode::NOT_FOUND, "Frontend assets not found").into_response()
}

async fn ensure_auth(state: &AppState, headers: &HeaderMap) -> Result<(), (StatusCode, Json<Value>)> {
    let cookie = headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok());
    if let Some(token) = extract_session_token(cookie) {
        if state.sessions.validate(&token).await {
            return Ok(());
        }
    }
    Err((
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": "未登录或会话已过期" })),
    ))
}

fn err_resp(status: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "error": msg.into() })))
}

async fn auth_me(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Json<Value> {
    let authed = ensure_auth(&state, &headers).await.is_ok();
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
    Json(req): Json<LoginReq>,
) -> Response {
    let cfg = state.config.read().await;
    let ok = req.username.trim() == cfg.auth.username
        && verify_password(&cfg.auth.password_salt, &req.password, &cfg.auth.password_hash);
    drop(cfg);

    if !ok {
        return err_resp(StatusCode::UNAUTHORIZED, "用户名或密码错误").into_response();
    }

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
    if let Some(token) = extract_session_token(
        headers.get(header::COOKIE).and_then(|v| v.to_str().ok()),
    ) {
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
    headers: HeaderMap,
    Json(req): Json<ChangePasswordReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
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
    let path = PathBuf::from(dir);
    let Ok(entries) = std::fs::read_dir(&path) else {
        return Vec::new();
    };

    let mut files = Vec::new();
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let modified = meta
            .modified()
            .ok()
            .map(|t| {
                let dt: DateTime<Local> = t.into();
                dt.format("%Y-%m-%d %H:%M:%S").to_string()
            })
            .unwrap_or_default();

        files.push(json!({
            "name": entry.file_name().to_string_lossy().to_string(),
            "size": meta.len(),
            "modified": modified
        }));
    }
    files.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    files
}

async fn get_dashboard(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;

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

    Ok(Json(json!({
        "version": updater::CURRENT_VERSION,
        "listen_addr": cfg.server.listen_addr,
        "is_running": state.is_running.load(Ordering::SeqCst),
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
    headers: HeaderMap,
    Json(payload): Json<TaskPayload>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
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
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(payload): Json<TaskPayload>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;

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
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;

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
    headers: HeaderMap,
    Json(req): Json<UpdateScheduleReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;

    if req.backup_dir.trim().is_empty() {
        return Err(err_resp(StatusCode::BAD_REQUEST, "备份目录不能为空"));
    }

    // 校验 Cron 表达式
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
    headers: HeaderMap,
    Json(req): Json<WechatConfig>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;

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
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
    let wechat_cfg = state.config.read().await.wechat.clone();
    if wechat_cfg.webhook_url.trim().is_empty() {
        return Err(err_resp(StatusCode::BAD_REQUEST, "请先填写并保存 Webhook URL"));
    }
    let test_cfg = WechatConfig {
        enabled: true,
        webhook_url: wechat_cfg.webhook_url,
    };
    wechat::send_wechat_notice(
        &test_cfg,
        &format!(
            "【备份面板测试通知】\n连接成功！\n发送时间: {}",
            Local::now().format("%Y-%m-%d %H:%M:%S")
        ),
    )
    .await;
    Ok(Json(json!({ "ok": true, "message": "测试消息已发送，请检查企业微信群" })))
}

async fn update_baidu(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<BaiduConfig>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;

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
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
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
    headers: HeaderMap,
    Json(req): Json<AuthorizeBaiduReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
    if req.code.trim().is_empty() {
        return Err(err_resp(StatusCode::BAD_REQUEST, "授权码 code 不能为空"));
    }
    let baidu_cfg = state.config.read().await.baidu.clone();
    baidu::exchange_code(&baidu_cfg, &state.store, &req.code)
        .await
        .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e))?;

    Ok(Json(json!({
        "ok": true,
        "status": baidu::token_status(&state.store)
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
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
    let progress = state.get_upload_progress(&id).await;
    Ok(Json(json!({ "progress": progress })))
}

async fn upload_local_path(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<UploadLocalPathReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;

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
            &state.store,
            Some(&tracker),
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
        let results = baidu::upload_directory(
            &local_path,
            &baidu_cfg,
            &state.store,
            Some((state.clone(), upload_id.clone())),
        )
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
    headers: HeaderMap,
    Json(req): Json<DirectPrecreateReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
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
        &state.store,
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
    headers: HeaderMap,
    Query(q): Query<DirectPartQuery>,
    body: Bytes,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
    let baidu_cfg = state.config.read().await.baidu.clone();
    baidu::direct_upload_part(
        &q.remote_path,
        &q.uploadid,
        q.partseq,
        body.to_vec(),
        &baidu_cfg,
        &state.store,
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
    headers: HeaderMap,
    Json(req): Json<DirectCreateReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
    let baidu_cfg = state.config.read().await.baidu.clone();
    baidu::direct_create_file(
        &req.remote_path,
        req.size,
        &req.uploadid,
        &req.block_list,
        &baidu_cfg,
        &state.store,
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
    headers: HeaderMap,
    Query(query): Query<UploadBrowserQuery>,
    mut multipart: Multipart,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;

    let upload_id = query
        .upload_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    let mut remote_subdir = String::new();
    let mut temp_file_path: Option<PathBuf> = None;
    let mut original_name = String::new();
    let mut received_bytes: u64 = 0;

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
            let tmp_path = tmp_dir.join(format!("{}_{}", Uuid::new_v4(), original_name.replace(['/', '\\'], "_")));

            let mut file = tokio::fs::File::create(&tmp_path)
                .await
                .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("创建临时文件失败: {e}")))?;

            while let Some(chunk) = field
                .chunk()
                .await
                .map_err(|e| err_resp(StatusCode::BAD_REQUEST, format!("读取上传流失败: {e}")))?
            {
                file.write_all(&chunk)
                    .await
                    .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("写入临时文件失败: {e}")))?;
                received_bytes += chunk.len() as u64;
                state
                    .set_upload_progress(UploadProgress {
                        id: upload_id.clone(),
                        file_name: original_name.clone(),
                        remote_path: String::new(),
                        phase: "receiving".into(),
                        current_file_index: 1,
                        total_files: 1,
                        uploaded_parts: 0,
                        total_parts: 0,
                        uploaded_bytes: received_bytes,
                        total_bytes: received_bytes,
                        percent: 2,
                        message: format!("服务器正在接收文件 ({received_bytes} 字节)..."),
                    })
                    .await;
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

    let upload_res = baidu::upload_single_file(
        &tmp_path,
        &remote_path,
        &baidu_cfg,
        &state.store,
        Some(&tracker),
    )
    .await;
    let _ = tokio::fs::remove_file(&tmp_path).await;

    match upload_res {
        Ok(()) => {
            state
                .set_upload_progress(UploadProgress {
                    id: upload_id.clone(),
                    file_name: original_name,
                    remote_path: remote_path.clone(),
                    phase: "done".into(),
                    current_file_index: 1,
                    total_files: 1,
                    uploaded_parts: 1,
                    total_parts: 1,
                    uploaded_bytes: received_bytes,
                    total_bytes: received_bytes,
                    percent: 100,
                    message: format!("已上传至百度网盘: {remote_path}"),
                })
                .await;
            Ok(Json(json!({
                "ok": true,
                "upload_id": upload_id,
                "remote_path": remote_path,
                "message": format!("已上传至百度网盘: {remote_path}")
            })))
        }
        Err(e) => {
            state
                .set_upload_progress(UploadProgress {
                    id: upload_id,
                    file_name: original_name,
                    remote_path,
                    phase: "error".into(),
                    current_file_index: 1,
                    total_files: 1,
                    uploaded_parts: 0,
                    total_parts: 0,
                    uploaded_bytes: 0,
                    total_bytes: received_bytes,
                    percent: 0,
                    message: e.clone(),
                })
                .await;
            Err(err_resp(StatusCode::BAD_GATEWAY, e))
        }
    }
}

#[derive(Deserialize, Default)]
struct TriggerBackupReq {
    upload_baidu: Option<bool>,
}

async fn trigger_backup(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    payload: Option<Json<TriggerBackupReq>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
    let upload_opt = payload.and_then(|p| p.0.upload_baidu);
    let run_id = backup::run_backup_job(state, "manual", upload_opt)
        .await
        .map_err(|e| err_resp(StatusCode::CONFLICT, e))?;
    Ok(Json(json!({ "ok": true, "run_id": run_id })))
}

async fn trigger_upload_dir(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
    let run_id = backup::run_upload_only_job(state)
        .await
        .map_err(|e| err_resp(StatusCode::CONFLICT, e))?;
    Ok(Json(json!({ "ok": true, "run_id": run_id })))
}

async fn get_history(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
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
    headers: HeaderMap,
    Json(req): Json<UpdateServerReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
    if req.port == 0 {
        return Err(err_resp(StatusCode::BAD_REQUEST, "端口必须在 1 ~ 65535 之间"));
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
    headers: HeaderMap,
    Json(req): Json<UpdateConfig>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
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
    headers: HeaderMap,
    payload: Option<Json<UpdateConfig>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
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
    headers: HeaderMap,
    payload: Option<Json<UpdateConfig>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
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

#[derive(Deserialize)]
struct LogQuery {
    limit: Option<usize>,
    keyword: Option<String>,
    level: Option<String>,
}

async fn get_system_logs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<LogQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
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
    headers: HeaderMap,
    Json(req): Json<SetLogLevelReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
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
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_auth(&state, &headers).await?;
    state.logger.buffer.clear();
    Ok(Json(json!({ "ok": true, "message": "日志缓冲已清空" })))
}

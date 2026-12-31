use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use tokio::sync::{watch, Mutex, RwLock};

use crate::auth::{LoginRateLimiter, SessionStore};
use crate::config::{AppConfig, DataStore, RunRecord};
use crate::logger::LogManager;

/// 轻量级任务取消令牌：同时支持同步轮询检查与异步 select! 立即唤醒
#[derive(Clone)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
    tx: Arc<watch::Sender<bool>>,
    rx: watch::Receiver<bool>,
}

impl CancelToken {
    pub fn new() -> Self {
        let (tx, rx) = watch::channel(false);
        Self {
            flag: Arc::new(AtomicBool::new(false)),
            tx: Arc::new(tx),
            rx,
        }
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        let _ = self.tx.send(true);
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    pub async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let mut rx = self.rx.clone();
        loop {
            if *rx.borrow_and_update() || self.is_cancelled() {
                return;
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupProgress {
    pub run_id: String,
    /// "scanning" | "archiving" | "copying" | "scp" | "command" | "uploading" | "done" | "cancelled" | "error"
    pub phase: String,
    pub current_task_index: usize,
    pub total_tasks: usize,
    pub task_name: String,
    pub processed_files: usize,
    pub total_files: usize,
    pub processed_bytes: u64,
    pub total_bytes: u64,
    pub percent: u8,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadProgress {
    pub id: String,
    pub file_name: String,
    pub remote_path: String,
    /// "receiving" | "hashing" | "uploading" | "creating" | "done" | "error" | "cancelled"
    pub phase: String,
    pub current_file_index: usize,
    pub total_files: usize,
    pub uploaded_parts: usize,
    pub total_parts: usize,
    pub uploaded_bytes: u64,
    pub total_bytes: u64,
    pub percent: u8,
    pub message: String,
}

pub struct AppState {
    pub store: DataStore,
    pub config: RwLock<AppConfig>,
    pub history: RwLock<Vec<RunRecord>>,
    pub sessions: SessionStore,
    pub login_limiter: LoginRateLimiter,
    pub is_running: AtomicBool,
    /// 当前运行中任务的取消令牌（备份 / 仅上传目录任务）
    pub current_cancel: StdMutex<Option<CancelToken>>,
    /// 当前运行中备份任务的实时进度
    pub active_backup: StdMutex<Option<BackupProgress>>,
    pub logger: LogManager,
    pub upload_progress: RwLock<HashMap<String, UploadProgress>>,
    pub active_upload_id: RwLock<Option<String>>,
    /// 全局复用直连 HTTP 客户端（Keep-Alive 连接池，绕过全局代理，专用于百度网盘与企业微信）
    pub direct_client: reqwest::Client,
    /// 串行化百度 Token 刷新，防止并发上传同时触发刷新竞态
    pub token_refresh_lock: Mutex<()>,
}

impl AppState {
    pub fn new(
        store: DataStore,
        config: AppConfig,
        history: Vec<RunRecord>,
        logger: LogManager,
    ) -> Arc<Self> {
        let direct_client = reqwest::Client::builder()
            .no_proxy()
            .user_agent("backup-panel")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Arc::new(Self {
            store,
            config: RwLock::new(config),
            history: RwLock::new(history),
            sessions: SessionStore::new(),
            login_limiter: LoginRateLimiter::new(),
            is_running: AtomicBool::new(false),
            current_cancel: StdMutex::new(None),
            active_backup: StdMutex::new(None),
            logger,
            upload_progress: RwLock::new(HashMap::new()),
            active_upload_id: RwLock::new(None),
            direct_client,
            token_refresh_lock: Mutex::new(()),
        })
    }

    pub fn set_current_cancel(&self, token: Option<CancelToken>) {
        if let Ok(mut guard) = self.current_cancel.lock() {
            *guard = token;
        }
    }

    pub fn set_active_backup(&self, progress: Option<BackupProgress>) {
        if let Ok(mut guard) = self.active_backup.lock() {
            *guard = progress;
        }
    }

    pub fn get_active_backup(&self) -> Option<BackupProgress> {
        self.active_backup.lock().ok().and_then(|g| g.clone())
    }

    pub fn cancel_current_job(&self) -> bool {
        if let Ok(guard) = self.current_cancel.lock() {
            if let Some(token) = guard.as_ref() {
                token.cancel();
                return true;
            }
        }
        false
    }

    pub async fn upsert_record(&self, record: RunRecord) {
        let mut hist = self.history.write().await;
        if let Some(existing) = hist.iter_mut().find(|r| r.id == record.id) {
            *existing = record;
        } else {
            hist.insert(0, record);
            if hist.len() > 50 {
                hist.truncate(50);
            }
        }
        let _ = self.store.save_history(&hist);
    }

    pub async fn set_upload_progress(&self, progress: UploadProgress) {
        let id = progress.id.clone();
        let finished = progress.phase == "done"
            || progress.phase == "error"
            || progress.phase == "cancelled";
        {
            let mut map = self.upload_progress.write().await;
            if map.len() > 50 {
                map.retain(|_, v| {
                    v.phase != "done" && v.phase != "error" && v.phase != "cancelled"
                });
            }
            map.insert(id.clone(), progress);
        }
        let mut active = self.active_upload_id.write().await;
        if finished {
            if active.as_deref() == Some(id.as_str()) {
                *active = None;
            }
        } else {
            *active = Some(id);
        }
    }

    pub async fn get_upload_progress(&self, id: &str) -> Option<UploadProgress> {
        self.upload_progress.read().await.get(id).cloned()
    }

    pub async fn get_active_upload(&self) -> Option<UploadProgress> {
        let id = self.active_upload_id.read().await.clone()?;
        self.get_upload_progress(&id).await
    }
}

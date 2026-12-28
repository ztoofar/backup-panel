use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::auth::SessionStore;
use crate::config::{AppConfig, DataStore, RunRecord};
use crate::logger::LogManager;

pub struct AppState {
    pub store: DataStore,
    pub config: RwLock<AppConfig>,
    pub history: RwLock<Vec<RunRecord>>,
    pub sessions: SessionStore,
    pub is_running: AtomicBool,
    pub logger: LogManager,
}

impl AppState {
    pub fn new(
        store: DataStore,
        config: AppConfig,
        history: Vec<RunRecord>,
        logger: LogManager,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            config: RwLock::new(config),
            history: RwLock::new(history),
            sessions: SessionStore::new(),
            is_running: AtomicBool::new(false),
            logger,
        })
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
}

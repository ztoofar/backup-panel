use chrono::{DateTime, Duration, Utc};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use tokio::sync::RwLock;
use uuid::Uuid;

pub const SESSION_COOKIE_NAME: &str = "backup_panel_session";

pub fn hash_password(salt: &str, password: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(salt.as_bytes());
    hasher.update(b":");
    hasher.update(password.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn verify_password(salt: &str, password: &str, expected_hash: &str) -> bool {
    hash_password(salt, password) == expected_hash
}

#[derive(Default)]
pub struct SessionStore {
    sessions: RwLock<HashMap<String, DateTime<Utc>>>,
}

impl SessionStore {
    pub fn new() -> Self {
        Self {
            sessions: RwLock::new(HashMap::new()),
        }
    }

    pub async fn create_session(&self) -> String {
        let token = Uuid::new_v4().to_string();
        let expires = Utc::now() + Duration::days(7);
        let mut map = self.sessions.write().await;
        // 清理过期 session
        let now = Utc::now();
        map.retain(|_, exp| *exp > now);
        map.insert(token.clone(), expires);
        token
    }

    pub async fn validate(&self, token: &str) -> bool {
        let map = self.sessions.read().await;
        if let Some(exp) = map.get(token) {
            *exp > Utc::now()
        } else {
            false
        }
    }

    pub async fn remove(&self, token: &str) {
        let mut map = self.sessions.write().await;
        map.remove(token);
    }

    pub async fn clear_all(&self) {
        let mut map = self.sessions.write().await;
        map.clear();
    }
}

pub fn extract_session_token(cookie_header: Option<&str>) -> Option<String> {
    let raw = cookie_header?;
    for part in raw.split(';') {
        let kv = part.trim();
        if let Some((k, v)) = kv.split_once('=') {
            if k.trim() == SESSION_COOKIE_NAME {
                let val = v.trim();
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

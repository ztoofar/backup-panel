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

#[derive(Default)]
pub struct LoginRateLimiter {
    attempts: RwLock<HashMap<String, (u32, Option<DateTime<Utc>>)>>,
}

impl LoginRateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn check_allowed(&self, key: &str) -> Result<(), i64> {
        let map = self.attempts.read().await;
        if let Some((_, Some(locked_until))) = map.get(key) {
            let remaining = (*locked_until - Utc::now()).num_seconds();
            if remaining > 0 {
                return Err(remaining);
            }
        }
        Ok(())
    }

    pub async fn record_failure(&self, key: &str) -> Option<i64> {
        let mut map = self.attempts.write().await;
        let now = Utc::now();
        // 清理已过期的锁定条目并限制容量，防止异常扫描撑爆内存
        if map.len() >= 256 {
            map.retain(|_, (_, until)| until.is_some_and(|u| u > now));
            if map.len() >= 1024 {
                map.clear();
            }
        }
        let entry = map.entry(key.to_string()).or_insert((0, None));
        if let Some(until) = entry.1 {
            if until <= now {
                entry.0 = 0;
                entry.1 = None;
            }
        }
        entry.0 += 1;
        if entry.0 >= 5 {
            let until = now + Duration::minutes(5);
            entry.1 = Some(until);
            Some(300)
        } else {
            None
        }
    }

    pub async fn record_success(&self, key: &str) {
        let mut map = self.attempts.write().await;
        map.remove(key);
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

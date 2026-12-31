use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

use crate::auth::hash_password;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub server: ServerConfig,
    pub auth: AuthConfig,
    pub schedule: ScheduleConfig,
    pub tasks: Vec<BackupTask>,
    pub baidu: BaiduConfig,
    pub wechat: WechatConfig,
    #[serde(default)]
    pub update: UpdateConfig,
    #[serde(default)]
    pub logging: LogConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    pub listen_addr: String,
    pub backup_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthConfig {
    pub username: String,
    pub password_salt: String,
    pub password_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleConfig {
    pub enabled: bool,
    /// 支持标准 5 位 Cron（分 时 日 月 周，如 "0 3 * * *"）或 6 位（含秒）
    pub cron_expr: String,
    /// 备份完成后自动上传到百度网盘
    pub auto_upload_baidu: bool,
    /// 上传百度网盘成功后自动删除本地备份文件（仅删除上传成功的文件）
    #[serde(default = "default_delete_after_upload")]
    pub delete_after_upload: bool,
}

fn default_delete_after_upload() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupTask {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    #[serde(flatten)]
    pub kind: BackupTaskKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BackupTaskKind {
    /// 打包本地目录（.tar.gz）或直接复制单个本地文件
    LocalPath {
        source_path: String,
        output_name: String,
        #[serde(default)]
        exclude_patterns: Vec<String>,
    },
    /// 通过 SCP 从远程服务器拉取文件
    RemoteScp {
        host: String,
        port: u16,
        user: String,
        ssh_key_path: String,
        remote_path: String,
        output_name: String,
    },
    /// 执行自定义 Shell 命令并将标准输出保存为备份文件（如 crontab -l）
    ShellCommand {
        command: String,
        output_name: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BaiduConfig {
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: String,
    pub remote_base_path: String,
    /// true 使用 rtype=3 覆盖同名文件；false 使用 rtype=1 自动重命名
    pub overwrite: bool,
    /// 是否按日期子目录归档（如 /apps/homebackup/2026-12-28/）
    #[serde(default)]
    pub archive_by_date: bool,
    /// 按日期归档时自动保留最近 N 天（0 表示不自动清理）
    #[serde(default)]
    pub retain_days: u32,
    /// 单分片大小（MB）：4（普通用户）、16（普通会员）、32（SVIP）
    #[serde(default = "default_chunk_size_mb")]
    pub chunk_size_mb: u32,
    /// 分片并发上传数（1~8，默认 3）
    #[serde(default = "default_upload_concurrency")]
    pub upload_concurrency: usize,
}

fn default_chunk_size_mb() -> u32 {
    4
}

fn default_upload_concurrency() -> usize {
    3
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WechatConfig {
    pub enabled: bool,
    pub webhook_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateConfig {
    #[serde(default = "default_update_repo")]
    pub repo: String,
    #[serde(default)]
    pub proxy_url: String,
    #[serde(default)]
    pub github_mirror: String,
}

fn default_update_repo() -> String {
    "ztoofar/backup-panel".into()
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            repo: default_update_repo(),
            proxy_url: std::env::var("PANEL_UPDATE_PROXY")
                .or_else(|_| std::env::var("HTTPS_PROXY"))
                .or_else(|_| std::env::var("HTTP_PROXY"))
                .unwrap_or_default(),
            github_mirror: std::env::var("PANEL_GH_PROXY").unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogConfig {
    #[serde(default = "default_log_level")]
    pub level: String,
}

fn default_log_level() -> String {
    "info".into()
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            level: default_log_level(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BaiduToken {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: i64,
    #[serde(default)]
    pub timestamp: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskResult {
    pub task_id: String,
    pub task_name: String,
    pub success: bool,
    pub message: String,
    pub duration_ms: u128,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadFileResult {
    pub local_path: String,
    pub remote_path: String,
    pub success: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRecord {
    pub id: String,
    pub trigger: String, // "schedule" | "manual" | "upload_only"
    pub started_at: DateTime<Local>,
    pub finished_at: Option<DateTime<Local>>,
    pub status: String, // "running" | "success" | "partial_failed" | "failed" | "cancelled"
    pub task_results: Vec<TaskResult>,
    pub upload_results: Vec<UploadFileResult>,
    pub summary: String,
}

impl AppConfig {
    pub fn default_with_password(plain_password: &str) -> Self {
        let salt = Uuid::new_v4().to_string();
        let password_hash = hash_password(&salt, plain_password);

        let default_backup_dir = if cfg!(windows) {
            "./backup_out".to_string()
        } else {
            "/backup".to_string()
        };

        Self {
            server: ServerConfig {
                listen_addr: std::env::var("PANEL_LISTEN").unwrap_or_else(|_| "0.0.0.0:8080".into()),
                backup_dir: default_backup_dir,
            },
            auth: AuthConfig {
                username: std::env::var("PANEL_ADMIN_USER").unwrap_or_else(|_| "admin".into()),
                password_salt: salt,
                password_hash,
            },
            schedule: ScheduleConfig {
                enabled: false,
                cron_expr: "0 3 * * *".into(),
                auto_upload_baidu: true,
                delete_after_upload: true,
            },
            tasks: vec![
                BackupTask {
                    id: Uuid::new_v4().to_string(),
                    name: "示例：打包 shell 目录".into(),
                    enabled: false,
                    kind: BackupTaskKind::LocalPath {
                        source_path: "/root/shell".into(),
                        output_name: "shell.tar.gz".into(),
                        exclude_patterns: Vec::new(),
                    },
                },
                BackupTask {
                    id: Uuid::new_v4().to_string(),
                    name: "示例：导出 crontab".into(),
                    enabled: false,
                    kind: BackupTaskKind::ShellCommand {
                        command: "crontab -l".into(),
                        output_name: "crontab.txt".into(),
                    },
                },
            ],
            baidu: BaiduConfig {
                client_id: String::new(),
                client_secret: String::new(),
                redirect_uri: "oob".into(),
                remote_base_path: "/apps/homebackup/".into(),
                overwrite: true,
                archive_by_date: false,
                retain_days: 0,
                chunk_size_mb: 4,
                upload_concurrency: 3,
            },
            wechat: WechatConfig {
                enabled: false,
                webhook_url: String::new(),
            },
            update: UpdateConfig::default(),
            logging: LogConfig::default(),
        }
    }
}

pub struct DataStore {
    pub data_dir: PathBuf,
}

impl DataStore {
    pub fn new<P: AsRef<Path>>(data_dir: P) -> std::io::Result<Self> {
        let dir = data_dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir)?;
        Ok(Self { data_dir: dir })
    }

    pub fn config_path(&self) -> PathBuf {
        self.data_dir.join("config.json")
    }

    pub fn token_path(&self) -> PathBuf {
        self.data_dir.join("baidu_token.json")
    }

    pub fn history_path(&self) -> PathBuf {
        self.data_dir.join("history.json")
    }

    pub fn ssh_keys_dir(&self) -> PathBuf {
        self.data_dir.join("ssh_keys")
    }

    pub fn load_or_init_config(&self) -> Result<(AppConfig, Option<String>), String> {
        let path = self.config_path();
        if path.exists() {
            let content = std::fs::read_to_string(&path).map_err(|e| format!("读取配置失败: {e}"))?;
            let cfg: AppConfig =
                serde_json::from_str(&content).map_err(|e| format!("解析配置失败: {e}"))?;
            Ok((cfg, None))
        } else {
            let init_pass = std::env::var("PANEL_ADMIN_PASS").unwrap_or_else(|_| "admin123".into());
            let cfg = AppConfig::default_with_password(&init_pass);
            self.save_config(&cfg)?;
            Ok((cfg, Some(init_pass)))
        }
    }

    fn atomic_write(&self, target: &Path, content: &str, restrict_mode: bool) -> Result<(), String> {
        let tmp = target.with_extension("json.tmp");
        std::fs::write(&tmp, content).map_err(|e| format!("写入临时文件失败: {e}"))?;
        #[cfg(unix)]
        if restrict_mode {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        #[cfg(not(unix))]
        let _ = restrict_mode;
        std::fs::rename(&tmp, target).map_err(|e| format!("原子替换文件失败: {e}"))
    }

    pub fn save_config(&self, cfg: &AppConfig) -> Result<(), String> {
        let content =
            serde_json::to_string_pretty(cfg).map_err(|e| format!("序列化配置失败: {e}"))?;
        self.atomic_write(&self.config_path(), &content, true)
    }

    pub fn load_token(&self) -> Option<BaiduToken> {
        let path = self.token_path();
        let content = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&content).ok()
    }

    pub fn save_token(&self, token: &BaiduToken) -> Result<(), String> {
        let content =
            serde_json::to_string_pretty(token).map_err(|e| format!("序列化 token 失败: {e}"))?;
        self.atomic_write(&self.token_path(), &content, true)
    }

    pub fn load_history(&self) -> Vec<RunRecord> {
        let path = self.history_path();
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_history(&self, records: &[RunRecord]) -> Result<(), String> {
        let trimmed = if records.len() > 50 {
            &records[..50]
        } else {
            records
        };
        let content =
            serde_json::to_string_pretty(trimmed).map_err(|e| format!("序列化历史失败: {e}"))?;
        self.atomic_write(&self.history_path(), &content, false)
    }
}

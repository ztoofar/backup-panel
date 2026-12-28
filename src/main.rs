mod auth;
mod backup;
mod baidu;
mod config;
mod logger;
mod scheduler;
mod state;
mod updater;
mod web;
mod wechat;

use std::net::SocketAddr;
use tracing::{info, warn};

use crate::config::DataStore;
use crate::logger::LogManager;
use crate::state::AppState;

#[tokio::main]
async fn main() {
    let data_dir = std::env::var("PANEL_DATA_DIR").unwrap_or_else(|_| "./data".into());
    let store = DataStore::new(&data_dir).expect("无法创建数据目录");

    let (cfg, init_pass) = store
        .load_or_init_config()
        .expect("加载或初始化配置文件失败");

    let log_manager = LogManager::init(&cfg.logging.level);

    if let Some(pass) = init_pass {
        warn!("====================================================");
        warn!("首次启动已生成默认配置: {}", store.config_path().display());
        warn!("默认管理员账号: {}  初始密码: {}", cfg.auth.username, pass);
        warn!("请登录后尽快在【系统与更新】中修改密码！");
        warn!("====================================================");
    }

    let listen_addr_str = cfg.server.listen_addr.clone();
    let history = store.load_history();
    let state = AppState::new(store, cfg, history, log_manager);

    // 启动后台 Cron 定时调度器
    scheduler::spawn_scheduler(state.clone());

    let app = web::build_router(state);
    let addr: SocketAddr = listen_addr_str
        .parse()
        .expect("监听地址格式无效，例如 0.0.0.0:8080");

    info!("备份管理面板 v{} 已启动: http://{addr}", updater::CURRENT_VERSION);
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("绑定监听端口失败");

    axum::serve(listener, app)
        .await
        .expect("HTTP 服务异常退出");
}

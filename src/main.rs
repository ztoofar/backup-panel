mod auth;
mod backup;
mod baidu;
mod config;
mod scheduler;
mod state;
mod updater;
mod web;
mod wechat;

use std::net::SocketAddr;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use crate::config::DataStore;
use crate::state::AppState;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let data_dir = std::env::var("PANEL_DATA_DIR").unwrap_or_else(|_| "./data".into());
    let store = DataStore::new(&data_dir).expect("无法创建数据目录");

    let (cfg, init_pass) = store
        .load_or_init_config()
        .expect("加载或初始化配置文件失败");

    if let Some(pass) = init_pass {
        warn!("====================================================");
        warn!("首次启动已生成默认配置: {}", store.config_path().display());
        warn!("默认管理员账号: {}  初始密码: {}", cfg.auth.username, pass);
        warn!("请登录后尽快在【安全设置】中修改密码！");
        warn!("====================================================");
    }

    let listen_addr_str = cfg.server.listen_addr.clone();
    let history = store.load_history();
    let state = AppState::new(store, cfg, history);

    // 启动后台 Cron 定时调度器
    scheduler::spawn_scheduler(state.clone());

    let app = web::build_router(state);
    let addr: SocketAddr = listen_addr_str
        .parse()
        .expect("监听地址格式无效，例如 0.0.0.0:8080");

    info!("备份管理面板已启动: http://{addr}");
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("绑定监听端口失败");

    axum::serve(listener, app)
        .await
        .expect("HTTP 服务异常退出");
}

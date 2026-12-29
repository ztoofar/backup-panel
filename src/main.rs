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
use uuid::Uuid;

use crate::auth::hash_password;
use crate::config::DataStore;
use crate::logger::LogManager;
use crate::state::AppState;

fn handle_cli_args(store: &DataStore) -> bool {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 2 && args[1] == "--reset-password" {
        let Some(new_pass) = args.get(2) else {
            eprintln!("用法: backup-panel --reset-password <新密码（至少6位）>");
            std::process::exit(1);
        };
        if new_pass.len() < 6 {
            eprintln!("错误：新密码长度不能少于 6 位");
            std::process::exit(1);
        }
        let (mut cfg, _) = store
            .load_or_init_config()
            .expect("加载配置文件失败");
        let new_salt = Uuid::new_v4().to_string();
        cfg.auth.password_hash = hash_password(&new_salt, new_pass);
        cfg.auth.password_salt = new_salt;
        store.save_config(&cfg).expect("保存配置失败");
        println!("管理员 ({}) 密码已重置成功！请重启服务生效。", cfg.auth.username);
        return true;
    }
    false
}

#[tokio::main(worker_threads = 2)]
async fn main() {
    let data_dir = std::env::var("PANEL_DATA_DIR").unwrap_or_else(|_| "./data".into());
    let store = DataStore::new(&data_dir).expect("无法创建数据目录");

    if handle_cli_args(&store) {
        return;
    }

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
    let mut history = store.load_history();
    let mut recovered_zombies = 0usize;
    for rec in &mut history {
        if rec.status == "running" {
            rec.status = "interrupted".into();
            rec.finished_at = Some(chrono::Local::now());
            rec.summary = "服务异常重启导致任务中断".into();
            recovered_zombies += 1;
        }
    }
    if recovered_zombies > 0 {
        warn!("启动时自动修正了 {recovered_zombies} 条未完成的僵尸运行记录");
        let _ = store.save_history(&history);
    }
    let state = AppState::new(store, cfg, history, log_manager);

    // 启动后台 Cron 定时调度器
    scheduler::spawn_scheduler(state.clone());

    let app = web::build_router(state);
    let addr: SocketAddr = listen_addr_str
        .parse()
        .expect("监听地址格式无效，例如 0.0.0.0:8080");

    info!(
        "备份管理面板 v{} 已启动: http://{addr}",
        updater::CURRENT_VERSION
    );
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("绑定监听端口失败");

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .expect("HTTP 服务异常退出");
}

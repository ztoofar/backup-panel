use chrono::{DateTime, Local, Timelike};
use cron::Schedule;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tracing::{info, warn};

use crate::backup;
use crate::state::AppState;

/// 兼容常见 5 位 Unix Cron（分 时 日 月 周）和 6/7 位 Cron（秒 分 时 日 月 周 [年]）
pub fn parse_cron(expr: &str) -> Result<Schedule, String> {
    let parts: Vec<&str> = expr.split_whitespace().collect();
    let normalized = match parts.len() {
        5 => format!("0 {}", parts.join(" ")),
        6 | 7 => parts.join(" "),
        _ => return Err("Cron 表达式应为 5 位（分 时 日 月 周）或 6 位（秒 分 时 日 月 周）".into()),
    };
    Schedule::from_str(&normalized).map_err(|e| format!("Cron 表达式格式无效: {e}"))
}

pub fn next_run_time(expr: &str) -> Result<Option<DateTime<Local>>, String> {
    let schedule = parse_cron(expr)?;
    Ok(schedule.upcoming(Local).next())
}

pub fn spawn_scheduler(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut last_triggered_minute: Option<String> = None;

        loop {
            tokio::time::sleep(Duration::from_secs(10)).await;

            let schedule_cfg = {
                let cfg = state.config.read().await;
                cfg.schedule.clone()
            };

            if !schedule_cfg.enabled {
                continue;
            }

            let schedule = match parse_cron(&schedule_cfg.cron_expr) {
                Ok(s) => s,
                Err(e) => {
                    warn!("定时任务 Cron 配置无效 ({}): {e}", schedule_cfg.cron_expr);
                    continue;
                }
            };

            let now = Local::now();
            // 检查当前分钟起始前 1 秒起的下一次调度是否正好落在当前分钟内
            let minute_start = now
                .with_second(0)
                .and_then(|t| t.with_nanosecond(0))
                .unwrap_or(now);
            let check_from = minute_start - chrono::Duration::seconds(1);

            if let Some(next_dt) = schedule.after(&check_from).next() {
                let minute_key = now.format("%Y-%m-%d %H:%M").to_string();
                let next_key = next_dt.format("%Y-%m-%d %H:%M").to_string();

                if next_key == minute_key && last_triggered_minute.as_deref() != Some(&minute_key) {
                    last_triggered_minute = Some(minute_key.clone());
                    info!("定时调度触发备份任务 (cron: {})", schedule_cfg.cron_expr);
                    if let Err(e) = backup::run_backup_job(state.clone(), "schedule", None).await {
                        warn!("定时备份未能启动: {e}");
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_five_and_six_field_cron() {
        assert!(parse_cron("0 3 * * *").is_ok());
        assert!(parse_cron("0 0 3 * * *").is_ok());
        assert!(next_run_time("0 */6 * * *").unwrap().is_some());
        assert!(parse_cron("invalid cron").is_err());
    }
}

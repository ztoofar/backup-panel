use chrono::{DateTime, Local, Timelike};
use cron::Schedule;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tracing::{info, warn};

use crate::backup;
use crate::state::AppState;

/// 将单个 Unix 星期数字（0/7=周日, 1=周一 .. 6=周六）映射为 Quartz/cron 库星期数字（1=周日, 2=周一 .. 7=周六）
fn map_unix_dow_num(n: u8) -> Result<u8, String> {
    match n {
        0 | 7 => Ok(1),
        1..=6 => Ok(n + 1),
        _ => Err(format!("无效的星期数值: {n}（5 位 Cron 星期范围为 0-7）")),
    }
}

/// 将 5 位 Unix Cron 的星期字段（0/7=周日, 1=周一 .. 6=周六）转换为 cron 库的 1-7（1=周日 .. 7=周六）
/// 英文缩写（SUN-SAT）、通配符（*、?）及 6/7 位表达式保持原样。
fn convert_unix_dow_field(field: &str) -> Result<String, String> {
    let mut out_items = Vec::new();
    for item in field.split(',') {
        let item = item.trim();
        if item.is_empty() {
            return Err("Cron 星期字段包含空项".into());
        }
        // 包含字母（如 MON、TUE-FRI）或纯通配符（*、?、*/2）直接透传
        if item.chars().any(|c| c.is_ascii_alphabetic()) || item == "*" || item == "?" {
            out_items.push(item.to_string());
            continue;
        }

        let (base, step_opt) = match item.split_once('/') {
            Some((b, s)) => (b, Some(s)),
            None => (item, None),
        };

        if base == "*" || base == "?" {
            out_items.push(item.to_string());
            continue;
        }

        let converted_base = if let Some((start_s, end_s)) = base.split_once('-') {
            let start_u: u8 = start_s
                .parse()
                .map_err(|_| format!("无效的星期范围起点: {start_s}"))?;
            let end_u: u8 = end_s
                .parse()
                .map_err(|_| format!("无效的星期范围终点: {end_s}"))?;
            let q_start = map_unix_dow_num(start_u)?;
            let q_end = map_unix_dow_num(end_u)?;

            if q_start <= q_end {
                if let Some(step) = step_opt {
                    format!("{q_start}-{q_end}/{step}")
                } else {
                    format!("{q_start}-{q_end}")
                }
            } else {
                // 处理跨周日回绕（例如 Unix 的 5-7 / 5-0 表示周五到周日 -> Quartz 的 6-7,1）
                let mut days = Vec::new();
                let mut cur = start_u;
                loop {
                    days.push(map_unix_dow_num(cur)?);
                    if cur == end_u {
                        break;
                    }
                    cur = (cur + 1) % 7;
                    if end_u == 7 && cur == 0 {
                        days.push(1);
                        break;
                    }
                }
                if let Some(step_s) = step_opt {
                    let step: usize = step_s
                        .parse()
                        .ok()
                        .filter(|&v| v > 0)
                        .ok_or_else(|| format!("无效的星期步长: {step_s}"))?;
                    days.into_iter()
                        .step_by(step)
                        .map(|d| d.to_string())
                        .collect::<Vec<_>>()
                        .join(",")
                } else {
                    // 例如 [6, 7, 1] -> "6-7,1"
                    days.into_iter()
                        .map(|d| d.to_string())
                        .collect::<Vec<_>>()
                        .join(",")
                }
            }
        } else {
            let num: u8 = base
                .parse()
                .map_err(|_| format!("无效的星期数值: {base}"))?;
            let q = map_unix_dow_num(num)?;
            if let Some(step) = step_opt {
                format!("{q}/{step}")
            } else {
                q.to_string()
            }
        };

        out_items.push(converted_base);
    }
    Ok(out_items.join(","))
}

/// 兼容常见 5 位 Unix Cron（分 时 日 月 周，周支持 0/7=周日, 1=周一..6=周六）
/// 和 6/7 位 Quartz Cron（秒 分 时 日 月 周 [年]）
pub fn parse_cron(expr: &str) -> Result<Schedule, String> {
    let parts: Vec<&str> = expr.split_whitespace().collect();
    let normalized = match parts.len() {
        5 => {
            let dow = convert_unix_dow_field(parts[4])?;
            format!("0 {} {} {} {} {}", parts[0], parts[1], parts[2], parts[3], dow)
        }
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
    use chrono::TimeZone;

    #[test]
    fn test_parse_five_and_six_field_cron() {
        assert!(parse_cron("0 3 * * *").is_ok());
        assert!(parse_cron("0 0 3 * * *").is_ok());
        assert!(next_run_time("0 */6 * * *").unwrap().is_some());
        assert!(parse_cron("invalid cron").is_err());
    }

    #[test]
    fn test_unix_five_field_weekday_mapping() {
        // 2026-12-29 是周二 18:57:00
        let base = Local.with_ymd_and_hms(2026, 12, 29, 18, 57, 0).unwrap();

        // 0 12 * * 2 -> 每周二 12:00，下次应为 2027-01-05 12:00（周二）
        let tue = parse_cron("0 12 * * 2").unwrap();
        let next_tue = tue.after(&base).next().unwrap();
        assert_eq!(next_tue.format("%Y-%m-%d %H:%M").to_string(), "2027-01-05 12:00");

        // 0 12 * * 1 -> 每周一 12:00，下次应为 2027-01-04 12:00（周一）
        let mon = parse_cron("0 12 * * 1").unwrap();
        let next_mon = mon.after(&base).next().unwrap();
        assert_eq!(next_mon.format("%Y-%m-%d %H:%M").to_string(), "2027-01-04 12:00");

        // 0 12 * * 0 与 0 12 * * 7 -> 每周日 12:00，下次均为 2027-01-03 12:00（周日）
        let sun0 = parse_cron("0 12 * * 0").unwrap();
        let sun7 = parse_cron("0 12 * * 7").unwrap();
        assert_eq!(
            sun0.after(&base).next().unwrap().format("%Y-%m-%d %H:%M").to_string(),
            "2027-01-03 12:00"
        );
        assert_eq!(
            sun7.after(&base).next().unwrap().format("%Y-%m-%d %H:%M").to_string(),
            "2027-01-03 12:00"
        );

        // 英文缩写 TUE 保持每周二
        let tue_en = parse_cron("0 12 * * TUE").unwrap();
        assert_eq!(
            tue_en.after(&base).next().unwrap().format("%Y-%m-%d %H:%M").to_string(),
            "2027-01-05 12:00"
        );

        // 范围与跨周日回绕：1-5（周一至周五）、5-7（周五至周日）、0,6（周末）
        assert_eq!(convert_unix_dow_field("1-5").unwrap(), "2-6");
        assert_eq!(convert_unix_dow_field("0,6").unwrap(), "1,7");
        assert_eq!(convert_unix_dow_field("5-7").unwrap(), "6,7,1");
        assert_eq!(convert_unix_dow_field("5-0").unwrap(), "6,7,1");
        assert!(parse_cron("0 3 * * 1-5").is_ok());
        assert!(parse_cron("0 3 * * 5-7").is_ok());
        assert!(parse_cron("0 3 * * 0,6").is_ok());
    }
}

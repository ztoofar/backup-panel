use serde_json::json;
use tracing::{error, info};

use crate::config::WechatConfig;

pub async fn send_wechat_notice(client: &reqwest::Client, cfg: &WechatConfig, content: &str) {
    if !cfg.enabled || cfg.webhook_url.trim().is_empty() {
        return;
    }

    let payload = json!({
        "msgtype": "text",
        "text": {
            "content": content
        }
    });

    match client
        .post(cfg.webhook_url.trim())
        .json(&payload)
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            let body = resp.text().await.unwrap_or_default();
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&body) {
                let errcode = json.get("errcode").and_then(|v| v.as_i64()).unwrap_or(0);
                if errcode != 0 {
                    let errmsg = json
                        .get("errmsg")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown");
                    error!("企业微信通知业务返回错误 (errcode={errcode}): {errmsg}");
                    return;
                }
            }
            info!("企业微信通知已发送");
        }
        Ok(resp) => {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            error!("企业微信通知发送失败 ({status}): {body}");
        }
        Err(e) => {
            error!("企业微信通知请求异常: {e}");
        }
    }
}

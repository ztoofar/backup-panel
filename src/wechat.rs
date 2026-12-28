use serde_json::json;
use tracing::{error, info};

use crate::config::WechatConfig;

pub async fn send_wechat_notice(cfg: &WechatConfig, content: &str) {
    if !cfg.enabled || cfg.webhook_url.trim().is_empty() {
        return;
    }

    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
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

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tracing::{info, warn};

use crate::config::UpdateConfig;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub release_notes: String,
    pub published_at: String,
    pub asset_name: String,
    pub download_url: String,
}

pub fn expected_asset_name() -> Result<&'static str, String> {
    if cfg!(target_os = "linux") {
        if cfg!(target_arch = "x86_64") {
            return Ok("backup-panel-linux-amd64");
        }
        if cfg!(target_arch = "aarch64") {
            return Ok("backup-panel-linux-arm64");
        }
    }
    Err(format!(
        "当前平台 ({}/{}) 暂不支持自动下载预编译二进制",
        std::env::consts::OS,
        std::env::consts::ARCH
    ))
}

fn build_http_client(proxy_url: &str, timeout_secs: u64) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .user_agent(format!("backup-panel/{CURRENT_VERSION}"))
        .timeout(Duration::from_secs(timeout_secs));

    let proxy = proxy_url.trim();
    if !proxy.is_empty() {
        let p = reqwest::Proxy::all(proxy).map_err(|e| format!("代理地址格式无效 ({proxy}): {e}"))?;
        builder = builder.proxy(p);
    }

    builder.build().map_err(|e| format!("创建 HTTP 客户端失败: {e}"))
}

pub fn apply_github_mirror(mirror: &str, url: &str) -> String {
    let m = mirror.trim();
    if m.is_empty() {
        return url.to_string();
    }
    if m.ends_with('/') {
        format!("{m}{url}")
    } else {
        format!("{m}/{url}")
    }
}

pub fn parse_semver(ver: &str) -> Vec<u64> {
    ver.trim()
        .trim_start_matches(['v', 'V'])
        .split('.')
        .map(|part| {
            part.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<u64>()
                .unwrap_or(0)
        })
        .collect()
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    let a = parse_semver(current);
    let b = parse_semver(latest);
    let max_len = a.len().max(b.len());
    for i in 0..max_len {
        let va = *a.get(i).unwrap_or(&0);
        let vb = *b.get(i).unwrap_or(&0);
        if vb > va {
            return true;
        }
        if vb < va {
            return false;
        }
    }
    false
}

/// 检查 GitHub 最新 Release（支持 HTTP/SOCKS5 代理和 GitHub 加速镜像回退）
pub async fn check_update(cfg: &UpdateConfig) -> Result<UpdateCheckResult, String> {
    let repo = if cfg.repo.trim().is_empty() {
        "ztoofar/backup-panel"
    } else {
        cfg.repo.trim()
    };
    let asset_name = expected_asset_name().unwrap_or("backup-panel-linux-amd64");
    let client = build_http_client(&cfg.proxy_url, 25)?;

    let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    match client.get(&api_url).send().await {
        Ok(resp) if resp.status().is_success() => {
            let json: Value = resp
                .json()
                .await
                .map_err(|e| format!("解析 Release 信息失败: {e}"))?;

            let tag = json
                .get("tag_name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "Release 响应中缺少 tag_name".to_string())?;
            let notes = json
                .get("body")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let published_at = json
                .get("published_at")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            let raw_download = json
                .get("assets")
                .and_then(|v| v.as_array())
                .and_then(|arr| {
                    arr.iter().find_map(|a| {
                        let name = a.get("name")?.as_str()?;
                        if name == asset_name {
                            a.get("browser_download_url")?.as_str().map(|s| s.to_string())
                        } else {
                            None
                        }
                    })
                })
                .unwrap_or_else(|| {
                    format!("https://github.com/{repo}/releases/download/{tag}/{asset_name}")
                });

            let download_url = apply_github_mirror(&cfg.github_mirror, &raw_download);
            let latest_clean = tag.trim_start_matches(['v', 'V']).to_string();

            Ok(UpdateCheckResult {
                current_version: CURRENT_VERSION.to_string(),
                latest_version: latest_clean.clone(),
                has_update: is_newer_version(CURRENT_VERSION, &latest_clean),
                release_notes: notes,
                published_at,
                asset_name: asset_name.to_string(),
                download_url,
            })
        }
        api_err => {
            // 如果配置了镜像，回退到通过 releases/latest 重定向解析最新 tag
            if !cfg.github_mirror.trim().is_empty() {
                warn!("GitHub API 请求失败，尝试通过镜像解析最新版本...");
                let latest_page = apply_github_mirror(
                    &cfg.github_mirror,
                    &format!("https://github.com/{repo}/releases/latest"),
                );
                let resp = client
                    .get(&latest_page)
                    .send()
                    .await
                    .map_err(|e| format!("镜像检查更新失败: {e}"))?;
                let final_url = resp.url().as_str().to_string();
                let tag = final_url
                    .rsplit("/tag/")
                    .next()
                    .filter(|s| !s.is_empty() && *s != final_url)
                    .ok_or_else(|| format!("无法从镜像跳转地址解析版本号: {final_url}"))?;

                let raw_download =
                    format!("https://github.com/{repo}/releases/download/{tag}/{asset_name}");
                let download_url = apply_github_mirror(&cfg.github_mirror, &raw_download);
                let latest_clean = tag.trim_start_matches(['v', 'V']).to_string();

                return Ok(UpdateCheckResult {
                    current_version: CURRENT_VERSION.to_string(),
                    latest_version: latest_clean.clone(),
                    has_update: is_newer_version(CURRENT_VERSION, &latest_clean),
                    release_notes: "通过镜像获取到最新版本信息".into(),
                    published_at: String::new(),
                    asset_name: asset_name.to_string(),
                    download_url,
                });
            }

            match api_err {
                Ok(resp) => Err(format!(
                    "检查更新失败 (HTTP {}): 仓库可能尚未发布 Release 或触发限流",
                    resp.status()
                )),
                Err(e) => Err(format!("连接 GitHub 失败（可尝试配置代理或镜像）: {e}")),
            }
        }
    }
}

/// 下载并替换当前 Linux 可执行文件，随后异步退出进程交由 systemd 重启
pub async fn download_and_apply_update(cfg: &UpdateConfig) -> Result<UpdateCheckResult, String> {
    if !cfg!(target_os = "linux") {
        return Err("在线自更新仅支持部署在 Linux 服务器上的二进制程序".into());
    }

    let _ = expected_asset_name()?;
    let info_res = check_update(cfg).await?;

    let current_exe =
        std::env::current_exe().map_err(|e| format!("获取当前可执行文件路径失败: {e}"))?;
    let parent_dir = current_exe
        .parent()
        .ok_or_else(|| "无法确定程序所在目录".to_string())?;

    let tmp_path: PathBuf = parent_dir.join("backup-panel.new");
    let bak_path: PathBuf = parent_dir.join("backup-panel.bak");

    info!(
        "开始下载新版本 v{} <- {}",
        info_res.latest_version, info_res.download_url
    );

    let client = build_http_client(&cfg.proxy_url, 300)?;
    let mut resp = client
        .get(&info_res.download_url)
        .send()
        .await
        .map_err(|e| format!("下载新版本失败: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!(
            "下载新版本返回异常状态码 ({})，请确认 Release 中存在 {}",
            resp.status(),
            info_res.asset_name
        ));
    }

    let mut file = tokio::fs::File::create(&tmp_path)
        .await
        .map_err(|e| format!("创建临时更新文件失败（请检查目录写权限）: {e}"))?;

    let mut total_bytes: u64 = 0;
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("读取下载流失败: {e}"))?
    {
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("写入更新文件失败: {e}"))?;
        total_bytes += chunk.len() as u64;
    }
    file.flush()
        .await
        .map_err(|e| format!("刷新文件缓冲失败: {e}"))?;
    drop(file);

    if total_bytes < 512 * 1024 {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err(format!(
            "下载文件体积异常 ({total_bytes} 字节)，可能下载到了错误页面，已中止更新"
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("设置可执行权限失败: {e}"))?;
    }

    // 备份旧程序并原子替换为新程序
    let _ = std::fs::remove_file(&bak_path);
    std::fs::rename(&current_exe, &bak_path)
        .map_err(|e| format!("备份旧程序失败: {e}"))?;

    if let Err(e) = std::fs::rename(&tmp_path, &current_exe) {
        // 回滚旧程序
        let _ = std::fs::rename(&bak_path, &current_exe);
        return Err(format!("替换可执行文件失败（已回滚）: {e}"));
    }

    info!(
        "新版本 v{} ({total_bytes} 字节) 已就位，将在 1 秒后重启服务...",
        info_res.latest_version
    );

    tokio::spawn(async {
        tokio::time::sleep(Duration::from_millis(1200)).await;
        std::process::exit(0);
    });

    Ok(info_res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_semver_compare() {
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(is_newer_version("0.2.0", "0.10.0"));
        assert!(is_newer_version("0.1.0", "v1.0.0"));
        assert!(!is_newer_version("0.2.0", "0.2.0"));
        assert!(!is_newer_version("0.3.0", "0.2.9"));
    }

    #[test]
    fn test_mirror_url() {
        assert_eq!(
            apply_github_mirror("https://gh-proxy.com/", "https://github.com/a/b"),
            "https://gh-proxy.com/https://github.com/a/b"
        );
        assert_eq!(
            apply_github_mirror("https://gh-proxy.com", "https://github.com/a/b"),
            "https://gh-proxy.com/https://github.com/a/b"
        );
        assert_eq!(
            apply_github_mirror("", "https://github.com/a/b"),
            "https://github.com/a/b"
        );
    }
}

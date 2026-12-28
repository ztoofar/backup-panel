#!/usr/bin/env bash
set -euo pipefail

REPO="ztoofar/backup-panel"
INSTALL_DIR="/opt/backup-panel"
PORT="8080"
PROXY_URL="${HTTPS_PROXY:-${HTTP_PROXY:-}}"
GH_PROXY="${PANEL_GH_PROXY:-}"
VERSION="latest"
UNINSTALL="0"

RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
NC='\033[0m'

log_info()  { echo -e "${BLUE}[INFO]${NC} $*"; }
log_ok()    { echo -e "${GREEN}[OK]${NC} $*"; }
log_warn()  { echo -e "${YELLOW}[WARN]${NC} $*"; }
log_err()   { echo -e "${RED}[ERROR]${NC} $*" >&2; }

usage() {
  cat <<EOF
Backup Panel 一键安装脚本

用法:
  bash install.sh [选项]

选项:
  --proxy <URL>      HTTP/HTTPS/SOCKS5 代理，例如 http://127.0.0.1:7890 或 socks5://127.0.0.1:1080
  --gh-proxy <URL>   GitHub 下载加速前缀，例如 https://gh-proxy.com/
  --port <PORT>      面板监听端口（默认: 8080）
  --dir <DIR>        安装目录（默认: /opt/backup-panel）
  --version <TAG>    指定安装版本，如 v0.1.0（默认: latest）
  --uninstall        卸载服务与二进制程序（保留数据目录）
  -h, --help         显示帮助信息

示例（通过代理下载脚本并代理安装）:
  curl -fsSL -x http://127.0.0.1:7890 https://raw.githubusercontent.com/${REPO}/main/install.sh | bash -s -- --proxy http://127.0.0.1:7890
  curl -fsSL https://gh-proxy.com/https://raw.githubusercontent.com/${REPO}/main/install.sh | bash -s -- --gh-proxy https://gh-proxy.com/
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --proxy)    PROXY_URL="${2:-}"; shift 2 ;;
    --gh-proxy) GH_PROXY="${2:-}"; shift 2 ;;
    --port)     PORT="${2:-8080}"; shift 2 ;;
    --dir)      INSTALL_DIR="${2:-/opt/backup-panel}"; shift 2 ;;
    --version)  VERSION="${2:-latest}"; shift 2 ;;
    --uninstall) UNINSTALL="1"; shift ;;
    -h|--help)  usage; exit 0 ;;
    *)          log_err "未知参数: $1"; usage; exit 1 ;;
  esac
done

if [[ "$(id -u)" -ne 0 ]]; then
  log_err "请使用 root 权限运行此脚本（例如 sudo bash install.sh）"
  exit 1
fi

if [[ "$UNINSTALL" == "1" ]]; then
  log_info "正在卸载 backup-panel ..."
  systemctl stop backup-panel 2>/dev/null || true
  systemctl disable backup-panel 2>/dev/null || true
  rm -f /etc/systemd/system/backup-panel.service
  systemctl daemon-reload 2>/dev/null || true
  rm -f "${INSTALL_DIR}/backup-panel" "${INSTALL_DIR}/backup-panel.bak" "${INSTALL_DIR}/backup-panel.new"
  log_ok "已卸载服务与程序（数据目录 ${INSTALL_DIR}/data 已保留，如需彻底清理请手动删除）"
  exit 0
fi

command -v curl >/dev/null 2>&1 || { log_err "未找到 curl，请先安装 curl"; exit 1; }

ARCH_RAW="$(uname -m)"
case "$ARCH_RAW" in
  x86_64|amd64)  ARCH="amd64" ;;
  aarch64|arm64) ARCH="arm64" ;;
  *)
    log_err "暂不支持当前 CPU 架构: ${ARCH_RAW}"
    exit 1
    ;;
esac

ASSET_NAME="backup-panel-linux-${ARCH}"

CURL_ARGS=(-fSL --retry 3 --connect-timeout 15)
if [[ -n "$PROXY_URL" ]]; then
  log_info "使用代理: ${PROXY_URL}"
  CURL_ARGS+=(-x "$PROXY_URL")
fi

wrap_gh_url() {
  local raw_url="$1"
  if [[ -n "$GH_PROXY" ]]; then
    local prefix="${GH_PROXY%/}/"
    echo "${prefix}${raw_url}"
  else
    echo "$raw_url"
  fi
}

resolve_latest_tag() {
  if [[ "$VERSION" != "latest" ]]; then
    echo "$VERSION"
    return 0
  fi

  local api_url="https://api.github.com/repos/${REPO}/releases/latest"
  local tag=""

  # 优先尝试 GitHub API
  tag="$(curl "${CURL_ARGS[@]}" -s "$api_url" 2>/dev/null | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1 || true)"

  # 若 API 不可达且配置了 GitHub 镜像，则通过 releases/latest 重定向解析最新 tag
  if [[ -z "$tag" ]]; then
    local latest_url
    latest_url="$(wrap_gh_url "https://github.com/${REPO}/releases/latest")"
    local final_url
    final_url="$(curl "${CURL_ARGS[@]}" -s -o /dev/null -w '%{url_effective}' "$latest_url" || true)"
    tag="${final_url##*/tag/}"
    if [[ "$tag" == "$final_url" ]]; then
      tag=""
    fi
  fi

  if [[ -z "$tag" ]]; then
    log_err "无法获取最新版本号，请检查网络或通过 --proxy / --gh-proxy 配置代理，或使用 --version v0.1.0 手动指定版本"
    exit 1
  fi
  echo "$tag"
}

TAG="$(resolve_latest_tag)"
log_info "目标版本: ${TAG} (架构: ${ARCH})"

RAW_DL_URL="https://github.com/${REPO}/releases/download/${TAG}/${ASSET_NAME}"
DOWNLOAD_URL="$(wrap_gh_url "$RAW_DL_URL")"

mkdir -p "${INSTALL_DIR}/data"
TMP_BIN="${INSTALL_DIR}/backup-panel.tmp"

log_info "正在下载: ${DOWNLOAD_URL}"
if ! curl "${CURL_ARGS[@]}" -o "$TMP_BIN" "$DOWNLOAD_URL"; then
  rm -f "$TMP_BIN"
  log_err "下载失败！请检查代理设置或确认 Release ${TAG} 中包含 ${ASSET_NAME}"
  exit 1
fi

chmod +x "$TMP_BIN"

# 停服替换（若已安装旧版本）
if systemctl is-active --quiet backup-panel 2>/dev/null; then
  log_info "正在停止运行中的 backup-panel 服务..."
  systemctl stop backup-panel
fi

mv -f "$TMP_BIN" "${INSTALL_DIR}/backup-panel"

# 写入 systemd 服务文件
SERVICE_FILE="/etc/systemd/system/backup-panel.service"
cat > "$SERVICE_FILE" <<EOF
[Unit]
Description=Rust Backup & Baidu Netdisk Management Panel
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
WorkingDirectory=${INSTALL_DIR}
ExecStart=${INSTALL_DIR}/backup-panel
Environment=PANEL_LISTEN=0.0.0.0:${PORT}
Environment=PANEL_DATA_DIR=${INSTALL_DIR}/data
Environment=RUST_LOG=info
$( [[ -n "$PROXY_URL" ]] && echo "Environment=PANEL_UPDATE_PROXY=${PROXY_URL}" )
$( [[ -n "$GH_PROXY" ]] && echo "Environment=PANEL_GH_PROXY=${GH_PROXY}" )
Restart=always
RestartSec=2

[Install]
WantedBy=multi-user.target
EOF

systemctl daemon-reload
systemctl enable backup-panel >/dev/null 2>&1
systemctl restart backup-panel

sleep 1
if systemctl is-active --quiet backup-panel; then
  log_ok "backup-panel ${TAG} 安装并启动成功！"
else
  log_err "服务启动失败，请执行 journalctl -u backup-panel -n 50 查看日志"
  exit 1
fi

echo ""
echo "========================================================="
echo -e " 面板访问地址 : ${GREEN}http://<服务器IP>:${PORT}${NC}"
echo -e " 安装目录     : ${INSTALL_DIR}"
echo -e " 默认账号     : admin  (首次启动默认密码: admin123)"
echo -e " 查看日志     : journalctl -u backup-panel -f"
echo -e " 重启服务     : systemctl restart backup-panel"
echo -e " 卸载面板     : bash install.sh --uninstall"
echo "========================================================="

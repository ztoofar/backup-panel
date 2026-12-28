# Rust 服务器备份 & 百度网盘管理面板 (`backup-panel`)

基于原有的 `backup_1.sh` 和 `baidu.py` 逻辑重构的单二进制 Rust Web 管理面板，零外部运行时依赖，适合直接部署到 Linux 服务器（当前提供 `amd64` 静态预编译包）。

## 核心特性

- **单二进制部署**：Rust (Axum) 内嵌完整 Web 前端，无需安装 Python / Node.js / Nginx。
- **三种备份任务类型**：
  1. **本地目录/文件**：目录自动使用纯 Rust 流式打包为 `.tar.gz`，单文件直接复制。
  2. **远程 SCP 拉取**：支持自定义端口、用户名、SSH 私钥路径与远程路径。
  3. **自定义命令输出**：执行 Shell 命令（如 `crontab -l`、`mysqldump ...`）并将标准输出保存至备份目录。
- **可视化自定义定时调度**：支持 5 位标准 Cron 表达式（如 `0 3 * * *`），修改后实时生效并展示下次执行时间。
- **百度网盘流式分片上传**：
  - 4MB 流式分片读取与 MD5 校验，大文件不占内存；单分片失败自动重试 + 补传。
  - 支持在 Web 面板内一键生成 OAuth 授权链接并填写授权码，自动刷新 Token。
  - 支持**网页直接上传本机文件到百度网盘**，以及**指定服务器任意文件/目录上传到百度网盘**。
- **面板在线更新（支持代理）**：在面板【系统与更新】中配置 HTTP / SOCKS5 代理或 GitHub 镜像加速，一键检查更新并热替换二进制自动重启。
- **企业微信通知与登录鉴权**：保留备份/上传结果的企业微信机器人推送，内置管理员登录与改密。

---

## 一键安装（Linux 服务器）

### 1. 直连安装

```bash
curl -fsSL https://raw.githubusercontent.com/ztoofar/backup-panel/main/install.sh | sudo bash
```

### 2. 通过 HTTP / SOCKS5 代理下载脚本并代理安装

```bash
# HTTP 代理示例
curl -fsSL -x http://127.0.0.1:7890 https://raw.githubusercontent.com/ztoofar/backup-panel/main/install.sh | sudo bash -s -- --proxy http://127.0.0.1:7890

# SOCKS5 代理示例
curl -fsSL -x socks5h://127.0.0.1:1080 https://raw.githubusercontent.com/ztoofar/backup-panel/main/install.sh | sudo bash -s -- --proxy socks5://127.0.0.1:1080
```

### 3. 通过 GitHub 镜像加速下载脚本并安装

```bash
curl -fsSL https://gh-proxy.com/https://raw.githubusercontent.com/ztoofar/backup-panel/main/install.sh | sudo bash -s -- --gh-proxy https://gh-proxy.com/
```

### 常用安装参数

- `--port 9000`：自定义监听端口（默认 `8080`）
- `--dir /opt/backup-panel`：自定义安装目录
- `--version v0.1.0`：指定安装特定版本（默认安装最新 Release）
- `--uninstall`：卸载服务与二进制程序（保留 `data/` 配置与历史数据）

> `--proxy` 和 `--gh-proxy` 仅用于安装阶段下载程序，**不会写入系统服务环境变量**。如需在面板内通过代理在线更新，请在面板【系统与更新】中单独配置。

---

## 登录与在线更新

1. 安装完成后访问 `http://<服务器IP>:8080`。
2. 首次启动默认账号 `admin`，默认密码 `admin123`（可通过环境变量 `PANEL_ADMIN_PASS` 指定），登录后请在【系统与更新】中修改密码。
3. 后续升级只需在面板【系统与更新】中填写代理或 GitHub 镜像（可选），点击 **检查更新** → **立即在线更新并重启** 即可自动完成升级。

---

## 手动源码编译与前后端分离开发

### 生产单二进制编译（先构建前端，再嵌入 Rust）

```bash
git clone https://github.com/ztoofar/backup-panel.git
cd backup-panel
cd frontend && npm ci && npm run build && cd ..
cargo build --release
```

### 前后端分离本地开发

```bash
# 终端 1：启动 Rust API 服务（默认 8080）
cargo run

# 终端 2：启动 React + Ant Design Vite 开发服务器（自动代理 /api -> 8080）
cd frontend && npm run dev
```

## 环境变量说明

| 环境变量 | 默认值 | 说明 |
| --- | --- | --- |
| `PANEL_LISTEN` | `0.0.0.0:8080` | 首次初始化配置时的监听地址 |
| `PANEL_DATA_DIR` | `./data` | 存放 `config.json`、`baidu_token.json`、`history.json` |
| `PANEL_ADMIN_USER` | `admin` | 首次初始化管理员用户名 |
| `PANEL_ADMIN_PASS` | `admin123` | 首次初始化管理员密码 |
| `HTTPS_PROXY` | 空 | 首次初始化时作为默认更新代理 |
| `PANEL_GH_PROXY` | 空 | 首次初始化时作为默认 GitHub 镜像加速前缀 |
| `RUST_LOG` | `info` | 日志级别 |

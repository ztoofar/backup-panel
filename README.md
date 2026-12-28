# Rust 服务器备份 & 百度网盘管理面板 (`backup-panel`)

轻量级单二进制 Rust Web 服务器备份与百度网盘管理面板，采用 **Rust (Axum) + React 19 + Ant Design 5** 前后端分离架构，生产构建时通过 `rust-embed` 内嵌静态资源，零外部运行时依赖，适合直接部署到 Linux 服务器（当前提供 `amd64` 静态预编译包）。

## 核心特性

- **单二进制部署与现代科幻 UI**：
  - 单个可执行文件包含完整前后端，无需安装 Python / Node.js / Nginx。
  - 复刻 `xray-panel-rs` 科幻视觉风格并结合现代 SaaS 排版标准，内置 **深色科技 / 极黑科技 / 亮色** 三套主题一键切换，支持移动端抽屉导航。
- **三种备份任务类型**：
  1. **本地目录/文件**：目录自动使用纯 Rust 流式打包为 `.tar.gz`，支持配置排除规则（`exclude_patterns`，如 `*.log, node_modules, cache`）；单文件直接复制。
  2. **远程 SCP 拉取**：支持自定义端口、用户名、SSH 私钥路径与远程路径。
  3. **自定义命令输出**：执行 Shell 命令（如 `crontab -l`、`mysqldump ...`）并将标准输出保存至备份目录。
  - 支持**单任务立即测试**，并可在【系统概览】中直接下载或删除本地备份文件。
- **可视化定时调度与自动清理**：
  - 支持 5 位标准 Cron 表达式（如 `0 3 * * *`）或 6 位（含秒），修改后实时生效并展示下次执行时间。
  - 支持备份完成后自动上传百度网盘，且**上传成功后默认自动删除对应本地备份文件**（上传失败的文件自动保留，可在【定时与通知】中开关）。
- **百度网盘高性能分片上传与远端管理**：
  - **多路并发分片上传 & 自定义分片大小**：支持配置 `1~8` 路并发上传（默认 `3` 路）以及 `4MB`（普通用户）/ `16MB`（普通会员）/ `32MB`（超级会员 SVIP）分片大小，流式读取与 MD5 校验、单片失败自动重试补传，实时显示上传进度与速率。
  - **网页直传不落盘**：浏览器本地流式切片并计算 MD5，后端纯内存直转百度网盘，零服务器磁盘占用、不暴露网盘 Token，避免反向代理体积限制。
  - **服务器路径上传 & 按日期归档**：支持指定服务器任意文件/目录上传；支持开启**按日期子目录归档**（如 `/apps/homebackup/2026-12-28/`）防止覆盖历史备份。
  - **远端文件浏览与清理**：内置百度网盘备份目录文件浏览、子目录进入与旧文件一键删除；支持 Web 面板一键 OAuth 授权与 Token 自动刷新。
- **实时运行日志与动态调级**：
  - 【运行日志】页采用现代终端视图，最新日志置顶展示，支持关键词/级别筛选与自动刷新，并可在不重启服务的情况下热切换日志级别（`error` / `warn` / `info` / `debug` / `trace`）。
- **企业微信通知**：
  - 精简合并备份与上传通知：网盘上传成功时发送成功通知；备份或上传任一步骤失败时必发告警并直指失败项与具体原因。
  - 百度网盘与企业微信请求均强制直连，不受系统全局代理环境变量影响。
- **安全加固与便捷运维**：
  - 统一鉴权中间件保护所有 API，内置登录防爆破限流（连续失败 5 次锁定 5 分钟）；敏感配置文件与 Token 在 Linux 下自动收紧为 `0600` 权限，配置与历史记录采用原子写入防损坏。
  - 支持在【系统与更新】中**修改面板监听端口并自动重启**、**JSON 配置一键导出/导入**（自动保留密码与端口，方便迁移），以及配置 HTTP / SOCKS5 代理或 GitHub 镜像**一键在线热更新**。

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
- `--dir /opt/backup-panel`：自定义安装目录（默认 `/opt/backup-panel`）
- `--version v0.3.3`：指定安装特定版本（默认安装最新 Release）
- `--uninstall`：卸载服务与二进制程序（保留 `data/` 配置与历史数据）

> `--proxy` 和 `--gh-proxy` 仅用于安装阶段下载程序，**不会写入 systemd 服务环境变量**。如需在面板内通过代理在线更新，请在面板【系统与更新】中单独配置。

---

## 登录、日常维护与在线更新

1. 安装完成后访问 `http://<服务器IP>:8080`（或自定义端口）。
2. 首次启动默认账号 `admin`，默认密码 `admin123`（可通过环境变量 `PANEL_ADMIN_PASS` 指定），登录后请在【系统与更新】中修改密码。
3. **在线更新**：在【系统与更新】中可选填更新代理或 GitHub 镜像，点击 **检查更新** → **立即在线更新并重启** 即可自动完成升级。
4. **修改端口 / 迁移配置**：在【系统与更新】中可直接修改监听地址与端口并自动重启切换，或通过 JSON 配置导出/导入快速迁移到新服务器。
5. **忘记密码重置**：在服务器上通过命令行重置管理员密码并重启服务（新密码至少 6 位）：

```bash
PANEL_DATA_DIR=/opt/backup-panel/data /opt/backup-panel/backup-panel --reset-password <新密码>
sudo systemctl restart backup-panel
```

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

---

## 环境变量说明

| 环境变量 | 默认值 | 说明 |
| --- | --- | --- |
| `PANEL_LISTEN` | `0.0.0.0:8080` | 首次初始化配置时的监听地址 |
| `PANEL_DATA_DIR` | `./data` | 存放 `config.json`、`baidu_token.json`、`history.json` |
| `PANEL_ADMIN_USER` | `admin` | 首次初始化管理员用户名 |
| `PANEL_ADMIN_PASS` | `admin123` | 首次初始化管理员密码 |
| `PANEL_UPDATE_PROXY` | 空 | 首次初始化时作为默认更新代理（未设置时依次回退读取 `HTTPS_PROXY` / `HTTP_PROXY`） |
| `PANEL_GH_PROXY` | 空 | 首次初始化时作为默认 GitHub 镜像加速前缀 |
| `RUST_LOG` | `info` | 日志级别（可在面板【运行日志】中动态热切换） |

---

## 更新日志

完整版本变更记录请查看 [CHANGELOG.md](CHANGELOG.md)。

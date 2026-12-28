# Rust 服务器备份 & 百度网盘管理面板 (`backup-panel`)

基于原有的 `backup_1.sh` 和 `baidu.py` 逻辑重构的单二进制 Rust Web 管理面板，零外部运行时依赖，适合直接部署到 Linux 服务器。

## 核心特性

- **单二进制部署**：Rust (Axum) 内嵌完整 Web 前端，无需安装 Python/Node.js/Nginx（也可按需反向代理）。
- **三种备份任务类型**：
  1. **本地目录/文件**：目录自动使用纯 Rust 流式打包为 `.tar.gz`，单文件直接复制。
  2. **远程 SCP 拉取**：支持自定义端口、用户名、SSH 私钥路径与远程路径。
  3. **自定义命令输出**：执行 Shell 命令（如 `crontab -l`、`mysqldump ...`）并将标准输出保存至备份目录。
- **可视化自定义定时调度**：支持 5 位标准 Cron 表达式（如 `0 3 * * *`），修改后实时生效并显示下次执行时间。
- **百度网盘流式分片上传**：
  - 4MB 流式分片读取与 MD5 校验，大文件不占内存；单分片失败自动重试 + 补传。
  - 支持在 Web 面板内一键生成 OAuth 授权链接并填写授权码，自动刷新 Token。
  - 支持**网页直接上传本机文件到百度网盘**，以及**指定服务器任意文件/目录上传到百度网盘**。
  - 支持 `rtype=3` 直接覆盖同名文件或 `rtype=1` 自动重命名。
- **企业微信通知与登录鉴权**：保留备份/上传结果的企业微信机器人推送，内置管理员账号密码登录与密码修改功能。

## 快速运行（开发/本机测试）

```bash
cargo run
```

首次启动会自动在 `./data/config.json` 生成配置，默认监听 `http://0.0.0.0:8080`：
- 默认账号：`admin`
- 默认密码：`admin123`（可通过环境变量 `PANEL_ADMIN_PASS` 在首次启动前指定）

## 环境变量说明

| 环境变量 | 默认值 | 说明 |
| --- | --- | --- |
| `PANEL_LISTEN` | `0.0.0.0:8080` | 仅首次初始化配置时生效，后续可在 `data/config.json` 修改 |
| `PANEL_DATA_DIR` | `./data` | 存放 `config.json`、`baidu_token.json`、`history.json` |
| `PANEL_ADMIN_USER` | `admin` | 首次初始化管理员用户名 |
| `PANEL_ADMIN_PASS` | `admin123` | 首次初始化管理员密码 |
| `RUST_LOG` | `info` | 日志级别（如 `info` / `debug`） |

## Linux 服务器部署

### 1. 在 Linux 上编译发布版

```bash
cargo build --release
mkdir -p /opt/backup-panel
cp target/release/backup-panel /opt/backup-panel/
chmod +x /opt/backup-panel/backup-panel
```

### 2. 配置 systemd 开机自启

```bash
cp deploy/backup-panel.service /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now backup-panel
systemctl status backup-panel
```

访问 `http://<服务器IP>:8080` 即可使用面板。

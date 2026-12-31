---
name: local-release
description: >-
  Use this skill when the user asks to release or publish a new version of backup-panel.
  Performs local frontend build, local Linux musl cross-compilation via cargo-zigbuild,
  generates sha256sums.txt, pushes commits, and publishes the GitHub Release via gh CLI.
---

# backup-panel 本地编译发布流程

## 前置环境
- 确保 `PATH` 包含 `D:\Software\winlibs\mingw64\bin`（本机 mingw64 `dlltool.exe`）以及 `zig`、`cargo-zigbuild`、`gh`。
- 访问 GitHub / npm / crates.io 时，若未设置 `HTTPS_PROXY` / `HTTP_PROXY`，回退使用 `http://192.168.1.251:10814`。

## 发版步骤

1. **升级版本号与更新日志**
   - 更新 `Cargo.toml` 与 `frontend/package.json` 中的 `version`（例如 `0.3.x`）。
   - 在 `CHANGELOG.md` 顶部新增 `## [v0.3.x] - YYYY-MM-DD` 变更说明。

2. **构建前端并校验无循环依赖**
   - 在 `frontend/` 下执行 `npm run build`，确认退出码为 0 且输出不含 `Circular chunk`。

3. **运行后端单元测试**
   - 在仓库根目录执行 `cargo test`，确认全部通过。

4. **本地交叉编译 Linux 静态二进制**
   - 执行：
     ```powershell
     cargo zigbuild --release --target x86_64-unknown-linux-musl
     ```
   - 复制产物至 `dist/backup-panel-linux-amd64`，生成与 Linux 兼容格式的 `dist/sha256sums.txt`（小写 sha256 + 两个空格 + `backup-panel-linux-amd64`）。

5. **提交代码并发布 GitHub Release**
   - 提交版本改动并 `git push origin main`。
   - 从 `CHANGELOG.md` 提取对应版本说明，通过 `gh release create v0.3.x dist/backup-panel-linux-amd64 dist/sha256sums.txt --title "Backup Panel v0.3.x" --notes-file release_notes.md` 直接创建 Release 并上传产物。
   - 清理本地临时目录 `dist/` 与 `release_notes.md`。

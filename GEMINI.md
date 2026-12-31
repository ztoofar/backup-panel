# backup-panel 项目约束

- **发布必须走本地交叉编译推送**：当用户要求「发布 / 发版」时，使用 `local-release` 技能在本地完成前端构建与 `x86_64-unknown-linux-musl` 交叉编译，并通过 `gh release create` 直接上传二进制与 `sha256sums.txt`，不要依赖 GitHub Actions 云端构建。
- **Windows 本机 Rust 工具链**：本机默认使用 `x86_64-pc-windows-gnu`，执行 `cargo test` / `cargo build` 前需将 `D:\Software\winlibs\mingw64\bin` 置于 `PATH` 前部。

# GPT Refresh Fingerprint（Codex 账号指纹隔离守护 · Rust 桌面版）

单文件 Windows 桌面托盘程序（Rust + Tauri v2），参考 Cockpit Tools 工作台风格设计，支持双通道每号 1:1 独立指纹隔离、房卡柜管理、降智旧指纹定点作废与 GitHub Actions 自动构建。

推送 `master` 后，GitHub Actions 会自动递增补丁版本号、运行测试并发布 Windows x64 版本。可在 [Releases](https://github.com/huchao-hu/gpt_refresh_fingerprint/releases/latest) 下载 EXE、ZIP 和 SHA-256 校验文件。手动试构建和失败重试见[使用与构建说明](./使用与构建说明.md)。

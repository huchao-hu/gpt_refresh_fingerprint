# Codex Aegis

Windows 桌面托盘程序（Rust + Tauri v2），参考 Cockpit Tools 工作台风格设计，支持双通道每号 1:1 独立指纹隔离、房卡柜管理、降智旧指纹定点作废与 GitHub Actions 自动构建。

在 [Releases](https://github.com/huchao-hu/gpt_refresh_fingerprint/releases/latest) 下载 Windows x64 安装包或便携 ZIP。安装版支持自定义目录、更新提醒和可选后台下载，卸载默认保留数据。便携版解压即用，不检测更新。

侧栏「作废档案库」下方的[邮箱管理](./使用与构建说明.md#邮箱管理)支持 QQ、网易 163 和 iCloud。点击主邮箱卡片的「收取邮件」可从上次位置继续。官方转发目标变更后，可在本机整组更改隐私地址的收件主邮箱，并自动整理能准确匹配的本地直收邮件。QQ 和 163 支持 Duck，iCloud 直收使用 IMAP 登录邮箱，Apple 登录会话按需自动续期。

还可手动或定时创建隐私地址、登记已有地址、等待当前地址的新邮件最多 60 秒，或筛选本地 GPT 相关邮件。可从 qq-code [只读导出邮箱资料](./tools/mail-export/README.md)后导入。账号房卡柜保留原操作。

维护者首次发布前须按[使用与构建说明](./使用与构建说明.md)配置更新签名密钥。之后推送 `master` 即可自动递增版本、构建、签名和发布。测试由独立的 CI 工作流执行。

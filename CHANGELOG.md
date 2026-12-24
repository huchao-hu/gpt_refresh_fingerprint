# Codex Aegis 更新日志

## v0.1.8

### 修复作废旧指纹后立即用 Cockpit 切号触发「启动待确认」报错

- **补全空白槽全分支防双开移交逻辑**：修复在「作废旧指纹」或退出登录进入空白槽（`fresh_pending`）后，紧接着通过 Cockpit 切回老号或新号时，守护比 Cockpit 早约 200ms 抢先拉起 Codex 进程导致 Cockpit 提示 `CODEX_START_CONFIRMATION_UNCERTAIN (beforePids)` 与会话维护警告的问题。
- **全场景无缝移交**：现在无论从「已在线账号切换」还是从「作废后空白槽切回老号/新号」，只要切换前无 Codex 进程，守护均在换完指纹后统一进入 `3500ms` 移交观察窗口，完整等待 Cockpit 完成自身校验与拉起，彻底消除双开碰撞与启动待确认报错。

## v0.1.7

### Cockpit 健康指纹对齐、防双开移交加固与深度状态清理

- **Cockpit 健康指纹双通道只读对齐**：首次切入或作废旧档后重新进入 Codex App 时，自动只读反查 Cockpit（支持 `.cockpit_codex_auth.json` 与 `codex_accounts.sqlite` + `codex-api.log*`，同时覆盖 Cockpit 切号与 Codex App 直登）。若查到该账号在 Cockpit 已养熟且健康的老设备 ID，直接对齐复用实现 1 号 1 机，避免凭空多出陌生新设备触发风控；老号档案 100% 保持原指纹不动，未测速新号自动分配全新独立指纹。
- **三重安全拦截与「强制全新指纹」一票否决**：只读对齐内置合法 UUID、`_retired/` 历史作废黑名单与他号占用冲突三重闸门，曾作废的降智 ID 绝不会被误复用；针对“仅在 Cockpit 就已降智”的账号，点击「强制全新指纹」后写入一次性 `fresh_forced` 标记，下次登录 100% 跳过 Cockpit 对齐并启用全新独立指纹，总览页同步显示「强制全新就绪」状态。
- **防双开移交窗口升级（`1400ms → 3500ms`）**：适配新版 Codex App（`26.1218+`）较慢的 MSIX 冷启动耗时，彻底消除切号双开撞车、Cockpit `CODEX_START_CONFIRMATION_UNCERTAIN` 报错及短时间二次重启。
- **跨账号远控状态键深度清洗**：扩展 `.codex-global-state.sqlite` 与 `.codex-global-state.json` 清洗清单，同步清除 `codex-mobile-has-connected-device`、`electron-remote-control-catalog-ready` 与 `electron-remote-control-config-migration-completed` 三项残留（零影响本地会话、项目与工作区配置）。

## v0.1.6

### 安装版更新体验改进

- 点击「稍后」可继续在后台下载，**左上角实时显示下载进度**。点击百分比可重新打开弹窗，点击进度条右侧的 × 可取消下载。
- 检查或下载遇到临时网络错误时，**最多自动重试 3 次**。下载失败后可展开错误详情，选择「重试下载」或前往对应版本的 GitHub 发布页。
- 在「设置 → 通用」中可分别控制后台自动更新和更新提醒。在「设置 → 关于」中可**检查更新、查看更新记录**，也可打开历史版本的下载页面。
- 更新包校验通过后，可立即重启、稍后处理或跳过此版本。**确认重启后自动安装**，期间仅显示进度，保留设置、存档、日志和快捷方式。新版首次启动会显示升级前后的版本号和本次更新内容。

便携版仍需手动下载 ZIP，退出程序后解压更新。

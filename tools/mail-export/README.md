# 从 qq-code 只读导出邮箱

在能访问旧库的电脑上运行一次。需要 Python 3.9 或更高版本、MySQL 8 命令行客户端 `mysql`，以及已配置好的只读 MySQL 登录路径。桌面应用只读取生成的 JSON 文件。不要把数据库密码、邮箱授权码或令牌写入命令、脚本或导出包。

旧库需已应用 V7 至 V10 迁移。只读账号需要对以下表中参与查询的列拥有 `SELECT` 权限。

| 来源 | 处理方式 |
| --- | --- |
| `mail_receiving_accounts` | 导出原 ID、主邮箱、显示名、区域、收件配置、启停和软删除状态。 |
| `mail_service_credentials` | 只查 `receiving_account_id`、`service_provider`、`service_identifier`。 |
| `mail_privacy_aliases` | 导出别名、原 ID、归属、标签、服务商、远端标识和状态。 |
| `icloud_hme_accounts`、`duck_mail_accounts`、`private_mailboxes` | 仅在旧库核对归并关系，输出无法确认的总数，请在旧环境单独核对这些记录。 |

脚本使用同一连接的只读一致性快照。旧信、附件、授权材料、错误原文、GPT 账号、任务、定时计划与收件进度均不导出。旧应用的软删除时间按上海时间转换为 UTC 毫秒。服务商按 QQ → DUCK、APPLE_HME → ICLOUD 对应。原主邮箱与凭据的服务商不一致时，桌面端会标记为无效。

## Windows PowerShell

1. 每个独立的旧库只生成一次来源 UUID。记下输出，以后从同一库补导、分包时仍用这个 UUID。已导出过的库也可以从之前的 JSON 读取 `sourceId`。

   ```powershell
   [guid]::NewGuid().ToString()
   ```

2. 在项目根目录执行以下命令。填写已有的登录路径名称、旧库名和固定的来源 UUID。输出路径默认位于当前用户目录，已有文件不会被覆盖。

   ```powershell
   Set-Location 'G:\aa\kaiyuanxinagmu\gpt_refresh_fingerprint'
   $loginPath = Read-Host 'MySQL 只读登录路径名称'
   $database = Read-Host '旧库名'
   $sourceId = Read-Host '本库固定的来源 UUID'
   $outputFile = Join-Path $env:USERPROFILE ("mail-" + [guid]::NewGuid() + ".json")
   python -X utf8 .\tools\mail-export\export_mail.py --login-path $loginPath --database $database --source-id $sourceId --output $outputFile
   if ($LASTEXITCODE -eq 0) { Write-Output $outputFile }
   ```

   成功后核对主邮箱、别名和全库 V7/V8 未确认条数。每次导出都会生成新的 `packageId`。单包最多 32 MiB、主邮箱与别名合计最多 10 万条。需要分包时，在导出命令末尾按需重复添加 `--account-id 主邮箱原UUID`，每个主邮箱及其全部别名会一起导出。每次使用新的输出路径。

3. 在桌面应用的邮箱模块选择「导入旧邮箱」，打开文件并核对预览。确认后只新增无冲突资料，已有授权和配置保持不变。新主邮箱需要重新授权。旧配置关闭 TLS 或端口非 993 时，先保存主邮箱的安全连接设置。已停用或已删除的资料不会被自动启用或恢复。

导出文件含明文邮箱地址、标签和登录标识，请保存在仅本人可访问的位置。完成核对后妥善处理导出文件。同一包再次导入会返回原批次结果。如需修正源数据，请修正后重新导出。

## 离线自检

从项目根目录运行 `python -B -X utf8 .\tools\mail-export\test_export_mail.py -v`。测试使用内存 SQLite 和虚构数据模拟查询投影，覆盖字段白名单、服务商、时间、旧版统计、分包、输出文件保护和未完成查询。该检查不连接 MySQL。

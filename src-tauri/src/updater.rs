//! 只有安装版会编译此模块。前端只传回所见的版本号，不接受外部传入的 URL 或文件。
use super::AppRuntimeState;
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};
use tauri::{async_runtime::Mutex, AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::{Error, Update, UpdaterExt};

const REPO: &str = match option_env!("AEGIS_REPOSITORY") {
    Some(repo) => repo,
    None => "huchao-hu/gpt_refresh_fingerprint",
};

#[cfg(windows)]
fn consume_upgrade(key: &winreg::RegKey, current: &str) -> Option<String> {
    let installed: String = key.get_value("DisplayVersion").ok()?;
    if installed != current {
        return None;
    }
    let previous: String = key.get_value("UpdatedFrom").ok()?;
    key.delete_value("UpdatedFrom").ok()?;
    (previous != current && valid_tag(&format!("v{previous}"))).then_some(previous)
}

// 只由正在运行的新版消费安装器写入的标记，普通启动不会重复弹窗。
#[tauri::command]
pub(super) fn take_updated_from() -> Option<String> {
    #[cfg(windows)]
    {
        use winreg::{enums::*, RegKey};
        let key = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(
                r"Software\Microsoft\Windows\CurrentVersion\Uninstall\CodexAegis",
                KEY_QUERY_VALUE | KEY_SET_VALUE,
            )
            .ok()?;
        consume_upgrade(&key, env!("CARGO_PKG_VERSION"))
    }
    #[cfg(not(windows))]
    None
}

struct Package {
    update: Update,
    verified: Option<Vec<u8>>,
}

#[derive(Default)]
pub(super) struct Pending {
    package: Mutex<Option<Package>>,
    // 取消不能等待下载期间持有的 package 锁。
    active: Mutex<Option<(u32, tokio::task::AbortHandle)>>,
}

pub(super) fn setup(app: &AppHandle) -> tauri::Result<()> {
    app.plugin(
        tauri_plugin_updater::Builder::new()
            .pubkey(option_env!("AEGIS_UPDATE_PUBLIC_KEY").unwrap_or("").trim())
            .build(),
    )?;
    app.manage(Pending::default());
    Ok(())
}

#[derive(Serialize)]
pub(super) struct Release {
    version: String,
    notes: String,
    ready: bool,
}

impl Package {
    fn summary(&self) -> Release {
        Release {
            version: self.update.version.clone(),
            notes: self.update.body.clone().unwrap_or_default(),
            ready: self.verified.is_some(),
        }
    }
}

fn expected_url(version: &str) -> String {
    format!(
        "https://github.com/{REPO}/releases/download/v{version}/CodexAegis-Setup-v{version}.exe"
    )
}

#[tauri::command]
pub(super) async fn check_update(
    app: AppHandle,
    state: State<'_, Pending>,
) -> Result<Option<Release>, String> {
    let mut pending = state.package.lock().await;
    if let Some(pkg) = pending.as_ref().filter(|p| p.verified.is_some()) {
        return Ok(Some(pkg.summary()));
    }
    let endpoint = format!("https://github.com/{REPO}/releases/latest/download/latest.json");
    let updater = app
        .updater_builder()
        .endpoints(vec![endpoint.parse().map_err(|_| "更新地址错误")?])
        .and_then(|b| b.timeout(Duration::from_secs(25)).build())
        .map_err(|_| "无法初始化更新服务")?;
    let mut result = updater.check().await;
    const CHECK_RETRY_MS: [u64; 3] = [800, 2000, 5000];
    for (index, delay) in CHECK_RETRY_MS.into_iter().enumerate() {
        if !result.as_ref().is_err_and(retryable) {
            break;
        }
        let _ = app.emit(
            "update-check-retry",
            format!(
                "网络波动，正在重试检查 ({}/{})...",
                index + 1,
                CHECK_RETRY_MS.len()
            ),
        );
        tokio::time::sleep(Duration::from_millis(delay)).await;
        result = updater.check().await;
    }
    let Some(mut update) = result.map_err(|_| "检查更新失败，请检查 GitHub 网络连接后重试")?
    else {
        *pending = None;
        return Ok(None);
    };
    if update.download_url.as_str() != expected_url(&update.version) || update.signature.is_empty()
    {
        return Err("更新来源或签名无效，已停止更新".into());
    }
    update.timeout = Some(Duration::from_secs(600));
    let pkg = Package {
        update,
        verified: None,
    };
    let summary = pkg.summary();
    *pending = Some(pkg);
    Ok(Some(summary))
}

const STALE: &str = "版本已变化，请重新检查更新";

#[derive(Deserialize, Serialize)]
pub(super) struct HistoryItem {
    tag_name: String,
    published_at: Option<String>,
    body: Option<String>,
    draft: bool,
    prerelease: bool,
}

fn valid_tag(tag: &str) -> bool {
    let Some(version) = tag.strip_prefix('v') else {
        return false;
    };
    version.split('.').count() == 3
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

#[tauri::command]
pub(super) async fn get_release_history() -> Result<Vec<HistoryItem>, String> {
    let response = reqwest::Client::builder()
        .build()
        .map_err(|_| "无法初始化更新记录服务。")?
        .get(format!(
            "https://api.github.com/repos/{REPO}/releases?per_page=30"
        ))
        .header("User-Agent", "Codex-Aegis")
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| "无法加载更新记录，请稍后重试或前往 GitHub 查看。")?;
    let mut items: Vec<HistoryItem> = response.json().await.map_err(|_| "无法读取更新记录。")?;
    items.retain(|item| !item.draft && !item.prerelease && valid_tag(&item.tag_name));
    Ok(items)
}

#[tauri::command]
pub(super) fn release_history(tag: Option<String>) -> Result<(), String> {
    let url = match tag {
        Some(tag) if valid_tag(&tag) => format!("https://github.com/{REPO}/releases/tag/{tag}"),
        Some(_) => return Err("版本号无效".into()),
        None => format!("https://github.com/{REPO}/releases"),
    };
    std::process::Command::new("explorer.exe")
        .arg(url)
        .spawn()
        .map(|_| ())
        .map_err(|_| "无法打开 GitHub 发布记录".into())
}

const RETRY_MS: [u64; 3] = [1000, 2500, 5000];

// 插件将非成功 HTTP 状态封装为 Network("...status: 503 Service Unavailable")。
fn http_status(message: &str) -> Option<u16> {
    let (_, status) = message.split_once("status: ")?;
    status.split_whitespace().next()?.parse().ok()
}

fn retryable(error: &Error) -> bool {
    match error {
        Error::Reqwest(e) => e.is_timeout() || e.is_connect() || e.is_body() || e.is_decode(),
        Error::Network(message) => {
            http_status(message).is_some_and(|code| matches!(code, 408 | 429 | 500..=599))
        }
        _ => false,
    }
}

#[derive(Serialize)]
pub(super) struct DownloadFailure {
    message: String,
    detail: String,
}

impl From<&str> for DownloadFailure {
    fn from(message: &str) -> Self {
        Self {
            message: message.into(),
            detail: String::new(),
        }
    }
}

fn download_failure(error: Error, retries: usize) -> DownloadFailure {
    // 不发送重定向 URL、签名原文、响应内容或本机文件路径。
    let detail = match error {
        Error::Reqwest(e) if e.is_timeout() => "连接或下载超时".into(),
        Error::Reqwest(e) => e.without_url().to_string(),
        Error::Network(message) => http_status(&message)
            .map(|code| format!("下载请求失败 (HTTP {code})"))
            .unwrap_or_else(|| "无法连接到下载服务器".into()),
        Error::SignedVersionMismatch { .. } => "安装包签名中的版本与目标版本不一致".into(),
        Error::MissingSignedVersion => "安装包签名缺少版本信息".into(),
        Error::Minisign(_) | Error::Base64(_) | Error::SignatureUtf8(_) => {
            "安装包签名校验失败，已停止安装".into()
        }
        _ => "无法下载或验证安装包".into(),
    };
    let count = if retries == 0 {
        String::new()
    } else {
        format!("，已重试 {retries} 次")
    };
    DownloadFailure {
        message: format!("自动更新失败{count}。您可以稍后重试或手动下载安装。"),
        detail,
    }
}

async fn download(
    app: AppHandle,
    update: Update,
    task_id: u32,
) -> Result<Vec<u8>, DownloadFailure> {
    let report = |percent: Option<u64>, retry: Option<String>| {
        let _ = app.emit(
            "update-progress",
            serde_json::json!({
                "taskId": task_id, "percent": percent, "retry": retry
            }),
        );
    };
    let mut retries = 0;
    loop {
        let mut received = 0u64;
        let mut last = None;
        let result = update
            .download(
                |size, total| {
                    received += size as u64;
                    if let Some(total) = total.filter(|n| *n > 0) {
                        let percent = (received.saturating_mul(100) / total).min(99);
                        if last != Some(percent) {
                            report(Some(percent), None);
                            last = Some(percent);
                        }
                    } else if received == size as u64 {
                        report(None, None);
                    }
                },
                || {},
            )
            .await;
        match result {
            Ok(bytes) => return Ok(bytes),
            Err(e) if retries < RETRY_MS.len() && retryable(&e) => {
                let delay = RETRY_MS[retries];
                retries += 1;
                report(
                    None,
                    Some(format!(
                        "网络波动，正在重试下载 ({}/{})...",
                        retries,
                        RETRY_MS.len()
                    )),
                );
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            Err(e) => return Err(download_failure(e, retries)),
        }
    }
}

#[tauri::command]
pub(super) async fn download_update(
    app: AppHandle,
    state: State<'_, Pending>,
    version: String,
    task_id: u32,
) -> Result<bool, DownloadFailure> {
    let mut pending = state.package.lock().await;
    let pkg = pending
        .as_mut()
        .filter(|p| p.update.version == version)
        .ok_or(STALE)?;
    if pkg.verified.is_some() {
        return Ok(true);
    }
    let task = tokio::spawn(download(app, pkg.update.clone(), task_id));
    *state.active.lock().await = Some((task_id, task.abort_handle()));
    let result = task.await;
    // 即使取消与签名验证同时完成，也不保留用户已取消的包。
    if state.active.lock().await.take().is_none() {
        return Ok(false);
    }
    let bytes = result.map_err(|_| "更新任务中断，请重试")??;
    // download 已校验签名及版本，仅在当前会话持有验证通过的安装包。
    pkg.verified = Some(bytes);
    Ok(true)
}

impl Pending {
    async fn cancel(&self, task_id: u32) -> Result<(), String> {
        let mut active = self.active.lock().await;
        if let Some((id, handle)) = active.as_ref() {
            if *id == task_id {
                handle.abort();
                *active = None;
                return Ok(());
            }
        }
        Err("下载任务已变化，请重试".into())
    }
}

#[tauri::command]
pub(super) async fn cancel_update_download(
    state: State<'_, Pending>,
    task_id: u32,
) -> Result<(), String> {
    state.cancel(task_id).await
}

#[tauri::command]
pub(super) async fn discard_update(
    state: State<'_, Pending>,
    version: String,
) -> Result<(), String> {
    let mut pending = state.package.lock().await;
    let pkg = pending
        .as_mut()
        .filter(|p| p.update.version == version)
        .ok_or(STALE)?;
    pkg.verified = None;
    Ok(())
}

#[tauri::command]
pub(super) async fn install_update(
    state: State<'_, Pending>,
    runtime: State<'_, Arc<AppRuntimeState>>,
    version: String,
) -> Result<(), String> {
    let pending = state.package.lock().await;
    let pkg = pending
        .as_ref()
        .filter(|p| p.update.version == version)
        .ok_or(STALE)?;
    let bytes = pkg.verified.as_ref().ok_or("请先完成下载")?;
    let _storage = runtime.storage.enter()?;
    if !runtime.mail.pause(std::time::Duration::from_secs(5)) {
        runtime.mail.resume();
        return Err("邮箱任务尚未结束，请等待完成后再安装更新".into());
    }
    let result = runtime.engine.with_guard_paused(|| {
        pkg.update
            .install(bytes)
            .map_err(|_| "无法启动安装程序，请稍后重试".into())
    });
    if result.is_err() {
        runtime.mail.resume();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_failure_counts_only_retries_and_omits_private_data() {
        let first = download_failure(Error::SignatureUtf8("private value".into()), 0);
        assert!(!first.message.contains("已重试"));
        assert!(first.detail.contains("签名校验失败"));
        assert!(!first.detail.contains("private value"));
        let failed = download_failure(
            Error::Network(
                "Download request failed with status: 503 https://example.com/?token=private"
                    .into(),
            ),
            3,
        );
        assert!(failed.message.contains("已重试 3 次"));
        assert_eq!(failed.detail, "下载请求失败 (HTTP 503)");
    }

    #[test]
    fn history_only_accepts_release_tags() {
        assert!(valid_tag("v1.0.12"));
        for tag in ["1.2.3", "v1..3", "v1.2.3/..", "v1.2.3?file", "v1.2.3-beta"] {
            assert!(!valid_tag(tag));
        }
    }

    #[test]
    fn only_retry_transient_errors() {
        let status = |code| Error::Network(format!("Download request failed with status: {code}"));
        assert!(retryable(&status("503 Service Unavailable")));
        assert!(retryable(&status("429 Too Many Requests")));
        assert!(!retryable(&status("404 Not Found")));
        assert!(!retryable(&Error::SignatureUtf8(String::new())));
    }

    #[test]
    fn cancel_only_aborts_matching_task_while_package_is_locked() {
        tauri::async_runtime::block_on(async {
            let state = Pending::default();
            let _package = state.package.lock().await;
            let task = tokio::spawn(std::future::pending::<()>());
            *state.active.lock().await = Some((2, task.abort_handle()));
            assert!(state.cancel(1).await.is_err());
            assert!(state.active.lock().await.is_some());
            state.cancel(2).await.unwrap();
            assert!(state.active.lock().await.is_none());
            assert!(task.await.unwrap_err().is_cancelled());
        });
    }
}

//! 只有安装版会编译此模块。前端只传回所见的版本号，不接受外部传入的 URL 或文件。
use super::AppRuntimeState;
use serde::Serialize;
use std::{sync::Arc, time::Duration};
use tauri::{async_runtime::Mutex, AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::{Update, UpdaterExt};

const REPO: &str = match option_env!("AEGIS_REPOSITORY") {
    Some(repo) => repo,
    None => "huchao-hu/gpt_refresh_fingerprint",
};

pub(super) struct Package {
    update: Update,
    verified: Option<Vec<u8>>,
}
type Pending = Mutex<Option<Package>>;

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
    let mut pending = state.lock().await;
    if let Some(pkg) = pending.as_ref().filter(|p| p.verified.is_some()) {
        return Ok(Some(pkg.summary()));
    }
    let endpoint = format!("https://github.com/{REPO}/releases/latest/download/latest.json");
    let updater = app
        .updater_builder()
        .endpoints(vec![endpoint.parse().map_err(|_| "更新地址错误")?])
        .and_then(|b| b.timeout(Duration::from_secs(25)).build())
        .map_err(|_| "无法初始化更新服务")?;
    let Some(mut update) = updater
        .check()
        .await
        .map_err(|_| "检查更新失败，请检查 GitHub 网络连接后重试")?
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

#[tauri::command]
pub(super) fn release_history() -> Result<(), String> {
    std::process::Command::new("explorer.exe")
        .arg(format!("https://github.com/{REPO}/releases"))
        .spawn()
        .map(|_| ())
        .map_err(|_| "无法打开 GitHub 发布记录".into())
}

#[tauri::command]
pub(super) async fn download_update(
    app: AppHandle,
    state: State<'_, Pending>,
    version: String,
) -> Result<(), String> {
    let mut pending = state.lock().await;
    let pkg = pending
        .as_mut()
        .filter(|p| p.update.version == version)
        .ok_or(STALE)?;
    if pkg.verified.is_some() {
        return Ok(());
    }
    let mut received = 0u64;
    let mut last = 0;
    let bytes = pkg
        .update
        .download(
            |size, total| {
                received += size as u64;
                if let Some(total) = total.filter(|n| *n > 0) {
                    let percent = (received.saturating_mul(100) / total).min(99);
                    if percent > last {
                        let _ = app.emit("update-progress", percent);
                        last = percent;
                    }
                }
            },
            || {},
        )
        .await
        .map_err(|_| "下载或签名校验失败，未安装更新，请重试")?;
    // download 已校验签名及版本，仅在当前会话持有验证通过的安装包。
    pkg.verified = Some(bytes);
    Ok(())
}

#[tauri::command]
pub(super) async fn install_update(
    state: State<'_, Pending>,
    runtime: State<'_, Arc<AppRuntimeState>>,
    version: String,
) -> Result<(), String> {
    let pending = state.lock().await;
    let pkg = pending
        .as_ref()
        .filter(|p| p.update.version == version)
        .ok_or(STALE)?;
    let bytes = pkg.verified.as_ref().ok_or("请先完成下载")?;
    runtime.engine.with_guard_paused(|| {
        pkg.update
            .install(bytes)
            .map_err(|_| "无法启动安装程序，请稍后重试".into())
    })
}

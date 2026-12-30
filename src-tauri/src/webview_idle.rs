//! 短暂调低主窗口的驻留内存目标，保留预加载的页面和脚本。
use tauri::{webview::PlatformWebview, WebviewWindow};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL as Level,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW as LOW,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL as NORMAL,
};
use windows::core::Interface;

fn set_level(view: PlatformWebview, target: Level) -> windows::core::Result<bool> {
    // SAFETY: 仅在 with_webview 回调内使用窗口所属线程的 COM 对象。
    unsafe {
        let web = view
            .controller()
            .CoreWebView2()?
            .cast::<ICoreWebView2_19>()?;
        if target == LOW {
            let mut current = NORMAL;
            web.MemoryUsageTargetLevel(&mut current)?;
            if current != NORMAL {
                return Ok(false);
            }
        }
        web.SetMemoryUsageTargetLevel(target)?;
    }
    Ok(true)
}

#[tauri::command]
pub(super) fn release_idle_gpt_view(window: WebviewWindow) {
    if window.label() != "main"
        || !window.url().is_ok_and(|url| {
            matches!(
                (url.scheme(), url.host_str()),
                ("tauri", Some("localhost")) | ("http" | "https", Some("tauri.localhost"))
            )
        })
    {
        return;
    }
    let restore = window.clone();
    let _ = window.with_webview(move |view| {
        // 旧版运行时不支持此接口时，保留原有行为。
        if !matches!(set_level(view, LOW), Ok(true)) {
            return;
        }
        // 即使界面没有后续输入也恢复正常模式，避免长期压低其他页面的工作集。
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let _ = restore.with_webview(|view| {
                let _ = set_level(view, NORMAL);
            });
        });
    });
}

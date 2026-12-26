use super::AppRuntimeState;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State, Window};

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Behavior {
    #[default]
    Ask,
    Minimize,
    Quit,
}

const FILE_NAME: &str = "close-behavior.json";

fn read_behavior(dir: &Path) -> Behavior {
    fs::read(dir.join(FILE_NAME))
        .ok()
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default()
}

fn load(app: &AppHandle) -> Behavior {
    read_behavior(&app.state::<Arc<AppRuntimeState>>().storage.paths.settings)
}

fn save(dir: &Path, behavior: Behavior) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join(FILE_NAME);
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&tmp, serde_json::to_vec(&behavior)?)?;
    fs::rename(tmp, path)
}

// 启动时前端可能尚未订阅事件。订阅后主动读取一次，合并此前的关闭请求。
#[derive(Default)]
pub(crate) struct PendingClose {
    requested: AtomicBool,
}

#[derive(Serialize)]
pub(crate) struct CloseState {
    behavior: Behavior,
    pending: bool,
}

#[tauri::command]
pub(crate) fn read_close_state(app: AppHandle, pending: State<'_, PendingClose>) -> CloseState {
    CloseState {
        behavior: load(&app),
        pending: pending.requested.swap(false, Ordering::SeqCst),
    }
}

#[tauri::command]
pub(crate) fn save_close_behavior(app: AppHandle, behavior: Behavior) -> Result<(), &'static str> {
    let state = app.state::<Arc<AppRuntimeState>>();
    let _storage = state.storage.enter().map_err(|_| "设置正在迁移")?;
    if state.singleton_conflict.load(Ordering::Acquire) {
        return Err("请在主窗口保存设置");
    }
    state
        .storage
        .check_location()
        .map_err(|_| "请检查数据目录是否可用")?;
    save(&state.storage.paths.settings, behavior)
        .map_err(|_| "无法保存窗口关闭行为，请检查设置目录的写入权限后重试。")
}

pub(crate) fn quit(app: &AppHandle) {
    let state = Arc::clone(&app.state::<Arc<AppRuntimeState>>());
    if state.storage.busy() || state.storage.exiting.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    *state
        .storage
        .flush
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(tx);
    let _ = app.emit_to("main", "storage-flush", ());
    tauri::async_runtime::spawn_blocking(move || {
        let flushed = rx.recv_timeout(std::time::Duration::from_secs(8));
        if flushed != Ok(true) {
            let _ = state
                .storage
                .flush
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            let failed = flushed == Ok(false);
            let dialog = rfd::MessageDialog::new().set_title("设置未保存");
            let exit_anyway = if failed {
                false
            } else {
                dialog
                    .set_description(
                        "尚未收到设置保存结果。现在退出可能丢失最后的修改，仍要退出吗？",
                    )
                    .set_buttons(rfd::MessageButtons::YesNo)
                    .show()
                    == rfd::MessageDialogResult::Yes
            };
            if !exit_anyway {
                state.storage.exiting.store(false, Ordering::SeqCst);
                super::show_main_window(&app);
                if failed {
                    rfd::MessageDialog::new()
                        .set_title("设置未保存")
                        .set_description("请检查应用数据目录，保存后再退出。")
                        .show();
                }
                return;
            }
        }
        state.shutdown_flag.store(true, Ordering::SeqCst);
        state.mail.pause(std::time::Duration::ZERO);
        app.exit(0);
    });
}

fn hide_to_tray(window: &Window) -> Result<(), &'static str> {
    window.hide().map_err(|_| "无法最小化到托盘，请重试。")?;
    for view in window.webviews() {
        let _ = view.hide();
    }
    Ok(())
}

pub(crate) fn request(window: &Window) {
    let app = window.app_handle();
    if app.state::<Arc<AppRuntimeState>>().storage.busy() {
        return;
    }
    match load(app) {
        Behavior::Quit => return quit(app),
        Behavior::Minimize if hide_to_tray(window).is_ok() => return,
        _ => {}
    }
    app.state::<PendingClose>()
        .requested
        .store(true, Ordering::SeqCst);
    let _ = window.emit("guard-close-requested", ());
}

#[tauri::command]
pub(crate) fn apply_close_action(window: Window, action: Behavior) -> Result<(), &'static str> {
    match action {
        Behavior::Minimize => hide_to_tray(&window),
        Behavior::Quit => {
            quit(window.app_handle());
            Ok(())
        }
        Behavior::Ask => Err("请选择关闭窗口时的操作"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_round_trip_and_invalid_values_always_ask() {
        let dir = std::env::temp_dir().join(format!("guard-close-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let file = dir.join(FILE_NAME);
        assert_eq!(read_behavior(&dir), Behavior::Ask);
        for (behavior, value) in [
            (Behavior::Minimize, "minimize"),
            (Behavior::Quit, "quit"),
            (Behavior::Ask, "ask"),
        ] {
            save(&dir, behavior).unwrap();
            assert_eq!(read_behavior(&dir), behavior);
            assert_eq!(fs::read_to_string(&file).unwrap(), format!("{value:?}"));
        }
        for invalid in ["", "quit", r#""unknown""#] {
            fs::write(&file, invalid).unwrap();
            assert_eq!(read_behavior(&dir), Behavior::Ask);
        }
        fs::remove_file(file).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}

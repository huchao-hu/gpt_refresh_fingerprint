mod close_window;
mod data_location;
mod gpt;
mod mail;
mod manual_launch;
mod plan_sync;
#[cfg(feature = "installed")]
mod updater;
#[cfg(windows)]
mod webview_idle;

#[tauri::command]
fn installed_version() -> Option<&'static str> {
    cfg!(feature = "installed").then_some(env!("CARGO_PKG_VERSION"))
}

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Listener, Manager, State, WindowEvent};

use gpt_refresh_core::domain::paths::GuardPaths;
use gpt_refresh_core::infra::process::WindowsProcessController;
use gpt_refresh_core::infra::singleton::{
    acquire_named_mutex, stop_legacy_python_guard, SingletonAcquire, SingletonGuard,
    DEFAULT_MUTEX_NAME,
};
use gpt_refresh_core::infra::storage::DashboardSnapshot;
use gpt_refresh_core::service::engine::FingerprintGuardEngine;
use gpt_refresh_core::service::watcher::spawn_auth_watcher;

/// 全局 Tauri 托管应用状态
struct AppRuntimeState {
    storage: data_location::Storage,
    gpt: gpt::Runtime,
    mail: mail::Runtime,
    engine: Arc<FingerprintGuardEngine<WindowsProcessController>>,
    watcher_enabled: Arc<AtomicBool>,
    shutdown_flag: Arc<AtomicBool>,
    mutex_holder: Mutex<Option<SingletonGuard>>,
    singleton_conflict: AtomicBool,
    legacy_python_pid: Mutex<Option<u32>>,
}

impl AppRuntimeState {
    fn snapshot(&self) -> DashboardSnapshot {
        let legacy_pid = self.legacy_python_pid.lock().ok().and_then(|g| *g);
        self.engine.build_snapshot(
            self.watcher_enabled.load(Ordering::SeqCst),
            self.singleton_conflict.load(Ordering::SeqCst),
            legacy_pid,
        )
    }

    fn emit_refresh(&self, app: &AppHandle) {
        let _ = app.emit("guard-state-changed", self.snapshot());
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct DashboardReply {
    snapshot_version: String,
    #[serde(flatten)]
    snapshot: DashboardSnapshot,
}

/// 仅用内容版本判断轮询结果是否变化，不在后端保留第二份快照。
#[tauri::command]
fn get_dashboard_snapshot(
    state: State<'_, Arc<AppRuntimeState>>,
    known_version: Option<String>,
) -> Option<DashboardReply> {
    let _storage = state.storage.enter().ok()?;
    let snapshot = state.snapshot();
    let mut hasher = DefaultHasher::new();
    snapshot.hash(&mut hasher);
    let snapshot_version = format!("{:016x}", hasher.finish());
    if known_version.as_ref() == Some(&snapshot_version) {
        return None;
    }
    Some(DashboardReply {
        snapshot_version,
        snapshot,
    })
}

/// 切换后台守护运行/暂停状态
#[tauri::command]
fn toggle_guard_watcher(
    app: AppHandle,
    state: State<'_, Arc<AppRuntimeState>>,
) -> Result<DashboardSnapshot, String> {
    let _storage = state.storage.enter()?;
    if state.singleton_conflict.load(Ordering::SeqCst) {
        return Err(
            "检测到旧版守护正在运行，请先点击【停止旧版并接管】后再开启本程序守护。".to_string(),
        );
    }
    let prev = state.watcher_enabled.load(Ordering::SeqCst);
    let next = !prev;
    state.watcher_enabled.store(next, Ordering::SeqCst);
    state.engine.logger().info(if next {
        "[桌面端] 用户已开启后台指纹隔离守护"
    } else {
        "[桌面端] 用户已暂停后台指纹隔离守护"
    });
    let snap = state.snapshot();
    let _ = app.emit("guard-state-changed", &snap);
    Ok(snap)
}

/// 一键停止旧版 Python 守护并接管全局互斥锁（仅由用户主动点击触发）
#[tauri::command]
fn takeover_legacy_guard(
    app: AppHandle,
    state: State<'_, Arc<AppRuntimeState>>,
) -> Result<DashboardSnapshot, String> {
    let pid_file = state.engine.paths().legacy_pid_file();
    let _storage = state.storage.enter()?;
    let _ = stop_legacy_python_guard(&pid_file);
    std::thread::sleep(std::time::Duration::from_millis(500));

    match acquire_named_mutex(DEFAULT_MUTEX_NAME, Some(&pid_file)) {
        SingletonAcquire::Acquired(guard) => {
            if let Ok(mut holder) = state.mutex_holder.lock() {
                *holder = Some(guard);
            }
            state.singleton_conflict.store(false, Ordering::SeqCst);
            state.engine.logger().suspend(false);
            if let Ok(mut lp) = state.legacy_python_pid.lock() {
                *lp = None;
            }
            state.watcher_enabled.store(true, Ordering::SeqCst);
            state
                .engine
                .logger()
                .info("[桌面端] 已停止旧版守护并成功接管后台指纹隔离守护");
            let snap = state.snapshot();
            let _ = app.emit("guard-state-changed", &snap);
            Ok(snap)
        }
        SingletonAcquire::AlreadyRunning { legacy_python_pid } => {
            if let Ok(mut lp) = state.legacy_python_pid.lock() {
                *lp = legacy_python_pid;
            }
            Err("仍检测到另一个守护实例持有互斥锁，请先关闭其他同名程序实例。".to_string())
        }
    }
}

/// 强制归档当前账号并初始化全新空白指纹，随后启动干净的 Codex 登录页
#[tauri::command]
fn force_fresh_fingerprint(
    app: AppHandle,
    state: State<'_, Arc<AppRuntimeState>>,
) -> Result<String, String> {
    let _storage = state.storage.enter()?;
    state.primary()?;
    let new_id = state.engine.force_fresh_and_launch()?;
    state.emit_refresh(&app);
    Ok(new_id)
}

/// 定点作废指定降智账号旧指纹（自动识别在线或已归档）
#[tauri::command]
fn retire_account_fingerprint(
    app: AppHandle,
    state: State<'_, Arc<AppRuntimeState>>,
    account_key: String,
) -> Result<String, String> {
    let _storage = state.storage.enter()?;
    state.primary()?;
    let msg = state.engine.retire_account(&account_key)?;
    state.emit_refresh(&app);
    Ok(msg)
}

/// 彻底清理 _retired 中的单条历史作废记录
#[tauri::command]
fn delete_retired_entry(
    app: AppHandle,
    state: State<'_, Arc<AppRuntimeState>>,
    folder_name: String,
) -> Result<(), String> {
    let _storage = state.storage.enter()?;
    state.primary()?;
    state.engine.delete_retired_folder(&folder_name)?;
    state.emit_refresh(&app);
    Ok(())
}

/// 顶部按钮只打开本机应用。没有账号参数，也不调用账号或指纹操作。
#[tauri::command]
async fn launch_codex_app_cmd(app: AppHandle) -> Result<manual_launch::Outcome, String> {
    let outcome = tauri::async_runtime::spawn_blocking(manual_launch::open)
        .await
        .map_err(|_| "无法完成打开 Codex 的请求，请重试。".to_string())??;
    app.state::<Arc<AppRuntimeState>>()
        .engine
        .logger()
        .info(outcome.audit_message());
    Ok(outcome)
}

/// 一键修复 Cockpit 防抢跑开关
#[tauri::command]
fn fix_cockpit_switch_cmd(
    app: AppHandle,
    state: State<'_, Arc<AppRuntimeState>>,
) -> Result<(), String> {
    let _storage = state.storage.enter()?;
    state.primary()?;
    state.engine.fix_cockpit_switch()?;
    state.emit_refresh(&app);
    Ok(())
}

/// 打开 ~/.codex 或 _retired 目录
#[tauri::command]
fn open_codex_folder_cmd(
    state: State<'_, Arc<AppRuntimeState>>,
    target: String,
) -> Result<(), String> {
    let _storage = state.storage.enter()?;
    let dir = match target.as_str() {
        "logs" => state.storage.paths.logs.clone(),
        "retired" => state.engine.paths().retired_root(),
        "profiles" => state.engine.paths().profiles_root(),
        _ => state.engine.paths().codex_dir.clone(),
    };
    state.engine.open_directory(&dir)
}

/// 唤起并置顶主窗口
fn show_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.as_ref().show();
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

/// 应用主入口（配置单实例互斥、后台监听线程、系统托盘与窗口关闭行为）
pub fn run() {
    if data_location::run_progress_window() {
        return;
    }
    if let Err(error) = run_checked() {
        rfd::MessageDialog::new()
            .set_title("Codex Aegis")
            .set_level(rfd::MessageLevel::Error)
            .set_description(format!(
                "无法安全打开应用数据。{error}\n请检查数据目录后重试，原有数据已保留。"
            ))
            .show();
    }
}
fn run_checked() -> Result<(), String> {
    data_location::wait_parent()?;
    let defaults = GuardPaths::default_system();
    let (holder, conflict, legacy_pid) =
        match acquire_named_mutex(DEFAULT_MUTEX_NAME, Some(&defaults.legacy_pid_file())) {
            SingletonAcquire::Acquired(guard) => (Some(guard), false, None),
            SingletonAcquire::AlreadyRunning { legacy_python_pid } => {
                (None, true, legacy_python_pid)
            }
        };
    // 自动重启与手动双击可能同时到达。只让取得主实例的一方接手本次迁移。
    if conflict
        && (data_location::handoff_active() || std::env::args().any(|a| a == "--aegis-resume"))
    {
        return Ok(());
    }
    let storage = data_location::Storage::begin(!conflict)?;
    let start_minimized =
        !storage.recovery && !storage.resuming() && std::env::args().any(|a| a == "--minimized");
    let mut context = tauri::generate_context!();
    if start_minimized {
        // 照常预加载页面，但避免先显示再隐藏主窗口。
        if let Some(main) = context
            .config_mut()
            .app
            .windows
            .iter_mut()
            .find(|w| w.label == "main")
        {
            main.visible = false;
        }
    }
    let paths = defaults.with_data_root(storage.root());
    let engine = Arc::new(
        FingerprintGuardEngine::new(paths.clone(), WindowsProcessController)
            .with_account_transition(storage.take_account_transition()),
    );

    let initial_enabled = !storage.recovery && !conflict && storage.watcher;
    if storage.recovery || conflict {
        engine.logger().suspend(true);
    } else {
        engine.logger().info(&format!(
            "[Rust 桌面端 v{}] 数据位置已就绪",
            env!("CARGO_PKG_VERSION")
        ));
    }

    let runtime = Arc::new(AppRuntimeState {
        storage,
        gpt: gpt::Runtime::default(),
        mail: mail::Runtime::default(),
        engine: Arc::clone(&engine),
        watcher_enabled: Arc::new(AtomicBool::new(initial_enabled)),
        shutdown_flag: Arc::new(AtomicBool::new(false)),
        mutex_holder: Mutex::new(holder),
        singleton_conflict: AtomicBool::new(conflict),
        legacy_python_pid: Mutex::new(legacy_pid),
    });

    let runtime_for_setup = Arc::clone(&runtime);
    let runtime_for_exit = Arc::clone(&runtime);

    tauri::Builder::default()
        .manage(Arc::clone(&runtime))
        .manage(close_window::PendingClose::default())
        .invoke_handler(tauri::generate_handler![
            installed_version,
            data_location::storage_bootstrap,
            data_location::storage_pick,
            data_location::storage_info,
            data_location::storage_preview,
            data_location::storage_start,
            data_location::storage_prepare_window,
            data_location::storage_focus_window,
            data_location::storage_abort_window,
            data_location::storage_summary,
            data_location::storage_ui_ready,
            data_location::storage_status,
            data_location::storage_cancel,
            data_location::storage_relocate,
            data_location::storage_retry_cleanup,
            data_location::storage_cleanup_status,
            data_location::storage_exit,
            data_location::storage_flushed,
            data_location::storage_preferences,
            data_location::storage_image_write,
            data_location::storage_image_read,
            data_location::storage_background,
            data_location::storage_background_save,
            data_location::storage_legacy_done,
            mail::mail_command,
            gpt::gpt_command,
            #[cfg(feature = "installed")]
            updater::take_updated_from,
            #[cfg(feature = "installed")]
            updater::check_update,
            #[cfg(feature = "installed")]
            updater::download_update,
            #[cfg(feature = "installed")]
            updater::cancel_update_download,
            #[cfg(feature = "installed")]
            updater::discard_update,
            #[cfg(feature = "installed")]
            updater::install_update,
            #[cfg(feature = "installed")]
            updater::release_history,
            #[cfg(feature = "installed")]
            updater::get_release_history,
            close_window::read_close_state,
            close_window::save_close_behavior,
            close_window::apply_close_action,
            plan_sync::watch_plan_badges,
            get_dashboard_snapshot,
            toggle_guard_watcher,
            takeover_legacy_guard,
            force_fresh_fingerprint,
            retire_account_fingerprint,
            delete_retired_entry,
            launch_codex_app_cmd,
            #[cfg(windows)]
            webview_idle::release_idle_gpt_view,
            fix_cockpit_switch_cmd,
            open_codex_folder_cmd,
        ])
        .setup(move |app| {
            if runtime_for_setup.storage.recovery {
                return Ok(());
            }
            runtime_for_setup
                .storage
                .resume_cleanup(app.handle(), &runtime_for_setup);
            #[cfg(feature = "installed")]
            updater::setup(app.handle())?;
            plan_sync::start(app.handle());
            mail::start(app.handle(), Arc::clone(&runtime_for_setup));
            gpt::start(app.handle(), Arc::clone(&runtime_for_setup));
            // 保持原生窗口隐藏，让 WebView2 先完成首屏绘制，避免首次唤起时才初始化图形资源。
            if start_minimized {
                let handle = app.handle().clone();
                app.once("dashboard-ready", move |_| {
                    if let Some(win) = handle.get_webview_window("main") {
                        if matches!(win.is_visible(), Ok(false)) {
                            let _ = win.as_ref().hide();
                        }
                    }
                });
            }

            // 构建原生系统托盘菜单
            let item_show = MenuItem::with_id(app, "show", "打开主界面", true, None::<&str>)?;
            let item_toggle =
                MenuItem::with_id(app, "toggle", "暂停 / 恢复后台守护", true, None::<&str>)?;
            let item_fresh =
                MenuItem::with_id(app, "fresh", "强制初始化全新指纹并登录", true, None::<&str>)?;
            let item_launch =
                MenuItem::with_id(app, "launch", "启动最新版 Codex App", true, None::<&str>)?;
            let item_quit = MenuItem::with_id(app, "quit", "彻底退出守护程序", true, None::<&str>)?;
            let tray_menu = Menu::with_items(
                app,
                &[
                    &item_show,
                    &item_toggle,
                    &item_fresh,
                    &item_launch,
                    &item_quit,
                ],
            )?;

            let mut tray_builder = TrayIconBuilder::new()
                .menu(&tray_menu)
                .tooltip(app.package_info().name.as_str())
                .on_menu_event(|app, event| {
                    let state = app.state::<Arc<AppRuntimeState>>();
                    let Ok(_storage) = state.storage.enter() else {
                        show_main_window(app);
                        return;
                    };
                    match event.id.as_ref() {
                        "show" => show_main_window(app),
                        "toggle" => {
                            if !state.singleton_conflict.load(Ordering::SeqCst) {
                                let next = !state.watcher_enabled.load(Ordering::SeqCst);
                                state.watcher_enabled.store(next, Ordering::SeqCst);
                                state.emit_refresh(app);
                            } else {
                                show_main_window(app);
                            }
                        }
                        "fresh" if state.primary().is_ok() => {
                            let _ = state.engine.force_fresh_and_launch();
                            state.emit_refresh(app);
                        }
                        "launch" => {
                            let _ = state.engine.launch_codex_manually();
                            state.emit_refresh(app);
                        }
                        "quit" => close_window::quit(app),
                        _ => {}
                    }
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                });

            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            let _tray = tray_builder.build(app)?;

            // 启动后台监听线程并绑定实时事件推送
            let app_handle = app.handle().clone();
            let state_for_cb = Arc::clone(&runtime_for_setup);
            spawn_auth_watcher(
                Arc::clone(&runtime_for_setup.engine),
                Arc::clone(&runtime_for_setup.watcher_enabled),
                Arc::clone(&runtime_for_setup.shutdown_flag),
                move || {
                    state_for_cb.emit_refresh(&app_handle);
                },
            );

            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    if window.state::<Arc<AppRuntimeState>>().storage.recovery {
                        return;
                    }
                    api.prevent_close();
                    close_window::request(window);
                }
            }
        })
        .build(context)
        .expect("构建 Tauri 应用失败")
        .run(move |_app_handle, event| {
            if let tauri::RunEvent::ExitRequested { .. } = event {
                runtime_for_exit.shutdown_flag.store(true, Ordering::SeqCst);
                runtime_for_exit.gpt.stop_subscriptions();
                runtime_for_exit
                    .mail
                    .pause(std::time::Duration::from_secs(2));
            }
        });
    Ok(())
}

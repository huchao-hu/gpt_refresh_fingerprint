use super::*;
use std::sync::atomic::Ordering::SeqCst;

pub(super) async fn work<T: Send + 'static>(f: impl FnOnce() -> R<T> + Send + 'static) -> R<T> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|_| "数据位置操作中断，请重新检查")?
}

#[tauri::command]
pub(crate) async fn storage_bootstrap(state: State<'_, Arc<AppRuntimeState>>) -> R<Value> {
    let state = Arc::clone(&state);
    work(move || bootstrap(&state)).await
}

fn bootstrap(state: &AppRuntimeState) -> R<Value> {
    let s = &state.storage;
    let (r, cleaning) = loop {
        let cleaning = s.cleaning.load(SeqCst);
        let r = if s.repair_record {
            Record::original()
        } else {
            s.home.record()?
        };
        if cleaning == s.cleaning.load(SeqCst) {
            break (r, cleaning);
        }
    };
    let d = &s.paths.settings;
    let initial = s.root.is_some() && !s.recovery;
    let legacy = initial && r.legacy_cleanup;
    let mut info = json!({
        "unified": s.root.is_some(),
        "readonly": state.singleton_conflict.load(SeqCst),
        "recovery": s.recovery,
        "path": s.root(),
        "logPath": s.paths.logs.join("fingerprint_guard.log"),
        "profilesPath": s.paths.profiles.join("account_profiles"),
        "preferences": {},
        "legacyCleanup": legacy,
        "cleanup": r.cleanup.is_some(),
        "cleanupReport": r.cleanup_report(),
        "cleaning": cleaning,
        "migrationId": s.migration_id(),
        "legacyPreferences": {},
        "legacyBackground": null,
        "cleanupId": r.cleanup.as_ref().map(|op| op.to.id.as_str()).unwrap_or_default()
    });
    // 磁盘读取期间不持有迁移会话锁。直接移入结果，避免复制整份偏好或图库元数据。
    if initial {
        info["preferences"] = prefs::get(d, PREFS, json!({}))?;
    }
    if legacy {
        info["legacyPreferences"] = prefs::get(d, LEGACY_PREFS, json!({}))?;
        info["legacyBackground"] = prefs::get(d, LEGACY_BG, Value::Null)?;
    }
    let ss = s.session();
    let kind = if ss.success {
        "success"
    } else if ss.notice.is_empty() {
        ""
    } else {
        "warning"
    };
    info["noticeKind"] = kind.into();
    info["notice"] = ss.notice.clone().into();
    info["migration"] = ss.link.as_ref().and_then(Link::summary).unwrap_or_default();
    info["migrationActive"] = (ss.preparing.is_some() || s.moving.load(SeqCst)).into();
    Ok(info)
}
#[tauri::command]
pub(crate) async fn storage_info(state: State<'_, Arc<AppRuntimeState>>) -> R<Value> {
    let state = Arc::clone(&state);
    work(move || {
        let s = &state.storage;
        let _guard = s.enter()?;
        s.measure_stop.store(false, SeqCst);
        let mut sizes = [0u64; 4];
        visit_files(&s.paths, &s.measure_stop, |item| {
            sizes[item.kind] = sizes[item.kind].saturating_add(item.size);
        })?;
        sizes[0] = sizes[0].saturating_add(wal_size(&s.paths)?);
        let items: Vec<_> = s.paths.dirs().into_iter().enumerate().map(|(i, p)| {
            let path = if i == 1 { p.join("account_profiles") } else { p.to_owned() };
            json!({"key": BUCKETS[i], "path": path, "bytes": sizes[i]})
        }).collect();
        let current = s.home.record()?;
        Ok(json!({
            "unified": s.root.is_some(), "path": s.root(), "items": items,
            "totalBytes": sizes.iter().sum::<u64>(), "readonly": state.singleton_conflict.load(SeqCst),
            "cleanup":current.cleanup.is_some(),"cleaning":s.cleaning.load(SeqCst),"migrationId":s.migration_id(),
            "cleanupId": current.cleanup.map(|op| op.to.id).unwrap_or_default()
        }))
    }).await
}
#[tauri::command]
pub(crate) async fn storage_pick(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<AppRuntimeState>>,
) -> R<Value> {
    state.primary()?;
    if state.storage.busy() || state.storage.cleaning.load(SeqCst) {
        return Err(BUSY.into());
    }
    let state = Arc::clone(&state);
    work(move || {
        let Some(path) = rfd::FileDialog::new()
            .set_parent(&window)
            .set_title("选择应用数据目录")
            .pick_folder()
        else {
            return Ok(Value::Null);
        };
        local(&path)?;
        let mut ss = state.storage.session();
        ss.preview = None;
        ss.selection = Some(path.clone());
        Ok(json!({"path":path,"nonEmpty":!empty(&path)?}))
    })
    .await
}
#[tauri::command]
pub(crate) async fn storage_preview(
    state: State<'_, Arc<AppRuntimeState>>,
    path: PathBuf,
    subfolder: bool,
    extra_bytes: Option<u64>,
) -> R<Value> {
    let state = Arc::clone(&state);
    work(move || {
        state.primary()?;
        let s = &state.storage;
        let _guard = s.enter()?;
        if s.session().selection.as_ref() != Some(&path) {
            return Err("请通过文件夹选择器选择目录".into());
        }
        let rec = s.home.record()?;
        if rec.pending.is_some() || rec.cleanup.is_some() || rec.legacy_cleanup {
            return Err("请先完成上次迁移的清理".into());
        }
        let target = s.home.target(&path, subfolder, s.root.as_ref())?;
        let directory_id = directory_id(&path)?;
        tempfile::NamedTempFile::new_in(&path).map_err(io)?;
        // 预览不改动正式任务的取消标记。上一轮已取消或另一请求刚刚开始时都互不干扰。
        let scan = scan(&s.paths, &AtomicBool::new(false))?;
        let required = budget(
            scan.bytes,
            scan.count,
            extra_bytes.unwrap_or_default(),
            &s.paths,
        )?;
        if s.root.is_none()
            && available(&s.home.fixed)? < extra_bytes.unwrap_or_default().saturating_add(1048576)
        {
            return Err("原磁盘暂存背景图片的空间不足".into());
        }
        let free = available(&path)?;
        if free < required {
            return Err(format!(
                "磁盘空间不足，需要至少 {} MiB，可用 {} MiB",
                required.div_ceil(1048576),
                free / 1048576
            ));
        }
        let id = mail_core::id();
        let result =
            json!({"previewId":id,"path":target,"requiredBytes":required,"freeBytes":free});
        s.session().preview = Some(Preview {
            id,
            directory_id,
            pick: path,
            path: target,
            sub: subfolder,
            scan,
            uploads: None,
        });
        Ok(result)
    })
    .await
}
#[tauri::command]
pub(crate) fn storage_status(state: State<'_, Arc<AppRuntimeState>>) -> Value {
    let ss = state.storage.session();
    if let Some(id) = &ss.preparing {
        return json!({"phase":"preparing","requestId":id});
    }
    ss.progress.clone()
}
#[tauri::command]
pub(crate) async fn storage_prepare_window(
    app: AppHandle,
    state: State<'_, Arc<AppRuntimeState>>,
    preview_id: String,
    request_id: String,
) -> R<bool> {
    let state = Arc::clone(&state);
    work(move || {
        state.primary()?;
        let s = &state.storage;
        {
            let mut ss = s.session();
            if s.busy()
                || ss.link.is_some()
                || ss.preparing.is_some()
                || !safe_id(&request_id)
                || ss.preview.as_ref().map(|p| &p.id) != Some(&preview_id)
            {
                return Err("请重新检查迁移目录".into());
            }
            ss.preparing = Some(request_id.clone());
        }
        let pending = Link::prepare(&s.home, request_id.clone(), &preview_id);
        let mut ss = s.session();
        if ss.preparing.as_ref() != Some(&request_id) {
            if let Ok(link) = pending {
                link.stop()
            }
            return Err("进度窗口准备已中断".into());
        }
        if pending.is_err() {
            ss.preparing = None
        }
        let link = pending?;
        let native = link.connected;
        if s.busy() || ss.link.is_some() || ss.preview.as_ref().map(|p| &p.id) != Some(&preview_id)
        {
            ss.preparing = None;
            link.stop();
            return Err(BUSY.into());
        }
        ss.link = Some(link);
        drop(ss);
        if native {
            // 不占用 WebView 事件循环。任务排空和数据库快照期间仍能接收取消。
            let weak = Arc::downgrade(&state);
            std::thread::Builder::new()
                .name("migration-control".into())
                .spawn(move || loop {
                    std::thread::sleep(Duration::from_millis(50));
                    let Some(state) = weak.upgrade() else { break };
                    let s = &state.storage;
                    let mut ss = s.session();
                    let Some(link) = ss.link.as_mut().filter(|l| l.request == request_id) else {
                        break;
                    };
                    let cancel = link.cancel_requested();
                    if !link.connected {
                        if s.moving.load(SeqCst) && ss.progress.is_object() {
                            ss.progress["nativeWindow"] = Value::Bool(false);
                            let updated = ss.progress.clone();
                            drop(ss);
                            let _ = app.emit_to("main", "storage-progress", updated);
                        }
                        break;
                    }
                    drop(ss);
                    if cancel {
                        let _ = cancel_request(s, &request_id);
                    }
                })
                .map_err(|_| "无法监听迁移进度")?;
        }
        Ok(native)
    })
    .await
}

#[tauri::command]
pub(crate) fn storage_focus_window(
    state: State<'_, Arc<AppRuntimeState>>,
    request_id: String,
) -> bool {
    state
        .storage
        .session()
        .link
        .as_ref()
        .is_some_and(|link| !request_id.is_empty() && link.request == request_id && link.focus())
}

#[tauri::command]
pub(crate) fn storage_abort_window(state: State<'_, Arc<AppRuntimeState>>, request_id: String) {
    let s = &state.storage;
    let mut ss = s.session();
    if !s.moving.load(SeqCst)
        && !request_id.is_empty()
        && ss.preparing.as_ref() == Some(&request_id)
    {
        ss.preparing = None;
        if let Some(link) = ss.link.take() {
            link.stop()
        }
    }
}

#[tauri::command]
pub(crate) fn storage_summary(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<AppRuntimeState>>,
    id: Option<String>,
    legacy_ms: Option<u64>,
    legacy_failed: Option<bool>,
) -> Option<Value> {
    if window.label() != "main" {
        return None;
    }
    let mut ss = state.storage.session();
    let link = ss
        .link
        .as_mut()
        .filter(|l| l.request.is_empty() && id.as_ref().is_none_or(|x| l.matches(x)))?;
    if let Some(failed) = legacy_failed {
        link.legacy_done(!failed, legacy_ms);
    }
    let summary = link.summary();
    drop(ss);
    // WebView 隐藏时动画帧可能暂停。只对已确认接手本次任务的主窗口恢复显示。
    if !window.is_visible().unwrap_or(true) {
        // 关闭到托盘时宿主和内部 WebView 会分别隐藏，两者都需恢复。
        let _ = window.as_ref().show();
        let _ = window.show();
    }
    if window.is_minimized().unwrap_or(false) {
        let _ = window.unminimize();
    }
    summary
}

#[tauri::command]
pub(crate) fn storage_ui_ready(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<AppRuntimeState>>,
    id: String,
) -> bool {
    if window.label() != "main"
        || !window.is_visible().unwrap_or(false)
        || window.is_minimized().unwrap_or(true)
    {
        return false;
    }
    let mut ss = state.storage.session();
    let Some(link) = ss.link.as_ref() else {
        return true;
    };
    if !link.request.is_empty() || !link.matches(&id) || !link.visible() {
        return false;
    }
    ss.link = None;
    true
}

#[tauri::command]
pub(crate) fn storage_cancel(
    state: State<'_, Arc<AppRuntimeState>>,
    request_id: Option<String>,
) -> R<()> {
    if let Some(request) = request_id {
        cancel_request(&state.storage, &request)
    } else {
        state.storage.measure_stop.store(true, SeqCst);
        Ok(())
    }
}
pub(super) fn cancel_request(s: &Storage, request_id: &str) -> R<()> {
    let ss = s.session();
    if !s.moving.load(SeqCst)
        || ss.request.as_deref() != Some(request_id)
        || !ss.progress["cancellable"].as_bool().unwrap_or(false)
    {
        return Err("已开始切换目录，无法取消".into());
    }
    s.stop.store(true, SeqCst);
    Ok(())
}

fn restart(app: &AppHandle) -> R<()> {
    let mut command = std::process::Command::new(std::env::current_exe().map_err(io)?);
    command.arg(format!("--aegis-handoff={}", std::process::id()));
    command
        .spawn()
        .map_err(|_| "无法重新启动 Codex Aegis，请手动重启")?;
    app.exit(0);
    Ok(())
}
/// 先等原进程真正退出，再获取单实例锁，防止重启被误认为只读窗口。
pub(crate) fn wait_parent() -> R<()> {
    #[cfg(windows)]
    if let Some(pid) =
        std::env::args().find_map(|a| a.strip_prefix("--aegis-handoff=")?.parse::<u32>().ok())
    {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, WAIT_OBJECT_0},
            System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE},
        };
        // SAFETY: 仅申请等待权限，句柄只在本次等待中使用并及时关闭。
        unsafe {
            let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if !process.is_null() {
                let wait = WaitForSingleObject(process, 30000);
                CloseHandle(process);
                if wait != WAIT_OBJECT_0 {
                    return Err("原程序仍在退出，请稍后重新打开".into());
                }
            }
        }
    }
    Ok(())
}

impl Storage {
    // 无法重新取得共享锁时停止写入，不允许恢复后台任务或继续使用无锁目录。
    pub(super) fn require_lock<T>(&self, app: &AppHandle, result: R<T>) -> R<T> {
        if result.is_err() {
            self.exiting.store(true, SeqCst);
            if let Some(link) = self.session().link.take() {
                link.stop();
            }
            rfd::MessageDialog::new()
                .set_title("无法锁定应用数据目录")
                .set_description("写入已暂停。请检查磁盘连接，关闭提示后重新打开 Codex Aegis。")
                .show();
            app.exit(1);
        }
        result
    }
    pub(super) fn acquire_exclusive(&self, app: &AppHandle) -> R<()> {
        self.require_lock(app, self.access.try_exclusive())?
            .then_some(())
            .ok_or_else(|| BUSY.into())
    }
}

#[tauri::command]
pub(crate) async fn storage_start(
    app: AppHandle,
    state: State<'_, Arc<AppRuntimeState>>,
    preview_id: String,
    request_id: String,
    values: Value,
    background: Option<Value>,
) -> R<()> {
    let state = Arc::clone(&state);
    work(move || {
        state.primary()?;
        prefs::check_values(&values)?;
        let s = &state.storage;
        let preview = {
            let mut ss = s.session();
            if ss.gpt_logout {
                return Err("正在处理 GPT 全部退出，请稍后再迁移".into());
            }
            if s.busy() || s.cleaning.load(SeqCst) || ss.request.as_ref() == Some(&request_id) {
                return Err("正在处理迁移，请勿重复操作".into());
            }
            if !safe_id(&request_id) || ss.preview.as_ref().map(|v| &v.id) != Some(&preview_id) {
                return Err("目录预览已失效，请重新选择".into());
            }
            if !ss
                .link
                .as_ref()
                .is_some_and(|l| l.request == request_id && l.matches(&preview_id))
            {
                return Err("请在迁移窗口准备完成后重试".into());
            }
            s.stop.store(false, SeqCst);
            s.moving.store(true, SeqCst);
            ss.preparing = None;
            ss.request = Some(request_id);
            ss.preview.take().ok_or("目录已变化")?
        };
        s.progress(&app, "waiting", 0, 0, "等待收件、导入和后台任务完成…");
        let mut drained = false;
        let mut exclusive = false;
        let mut watcher = None;
        let result = (|| {
            let start = std::time::Instant::now();
            let _guard = loop {
                check_stop(&s.stop)?;
                match s.gate.try_write() {
                    Ok(g) => break g,
                    Err(std::sync::TryLockError::WouldBlock)
                        if start.elapsed() < Duration::from_secs(10) =>
                    {
                        std::thread::sleep(Duration::from_millis(25))
                    }
                    _ => return Err("设置或档案正在保存，请稍后重试".into()),
                }
            };
            if s.exiting.load(SeqCst) {
                return Err(BUSY.into());
            }
            s.acquire_exclusive(&app)?;
            exclusive = true;
            let enabled = state.watcher_enabled.swap(false, SeqCst);
            watcher = Some(enabled);
            state.engine.pause_storage(true)?;
            drained = true;
            state.mail.drain(Duration::from_secs(65), &s.stop)?;
            let job = Job {
                storage: s,
                mail: &state.mail,
                preview,
                values,
                background: background.unwrap_or(Value::Null),
                watcher: enabled,
                account_transition: state.engine.latest_account_transition(),
            };
            job.perform(|phase, done, total| {
                let message = match phase {
                    "copying" => "正在复制应用数据",
                    "settings" => "正在保存设置和背景",
                    "flushing" => handoff::FLUSHING_MESSAGE,
                    "verifying" => "正在核对数据库与文件",
                    _ => "正在切换目录并重启，请勿退出",
                };
                s.progress(&app, phase, done, total, message)
            })?;
            // ready 已落盘。此后只能由新主程序验证、启用或安全回退。
            // 进度进程异常退出时退回原启动方式；启动失败也不丢弃待核对副本。
            let link = s.session().link.take();
            let handed = link.is_some_and(|mut link| link.commit());
            if handed {
                app.exit(0);
            } else if restart(&app).is_err() {
                rfd::MessageDialog::new()
                    .set_title("迁移等待重启")
                    .set_description(
                        "数据副本已保存。请在程序退出后重新打开 Codex Aegis，程序会继续核对数据。",
                    )
                    .show();
                app.exit(0);
            }
            Ok(())
        })();
        if result.is_err() {
            if exclusive {
                s.require_lock(&app, s.access.downgrade())?;
            }
            if drained {
                state.mail.resume();
            }
            if let Some(enabled) = watcher {
                let _ = state.engine.pause_storage(false);
                state.watcher_enabled.store(enabled, SeqCst);
            }
            s.moving.store(false, SeqCst);
            if let Some(link) = s.session().link.take() {
                link.stop()
            }
            s.progress(&app, "idle", 0, 0, "");
        }
        result
    })
    .await
}
#[tauri::command]
pub(crate) async fn storage_cleanup_status(state: State<'_, Arc<AppRuntimeState>>) -> R<Value> {
    let state = Arc::clone(&state);
    work(move || state.storage.cleanup_status()).await
}

#[tauri::command]
pub(crate) async fn storage_retry_cleanup(
    app: AppHandle,
    state: State<'_, Arc<AppRuntimeState>>,
) -> R<String> {
    let state = Arc::clone(&state);
    work(move || {
        state.primary()?;
        let s = &state.storage;
        if s.busy() {
            return Err(BUSY.into());
        }
        let _g = s.gate.try_write().map_err(|_| BUSY)?;
        let mut rec = s.home.record()?;
        if rec.active != s.root {
            return Err("数据目录已变更，请重启".into());
        }
        if s.cleaning.load(SeqCst) {
            return Err("后台正在确认档案并清理旧数据".into());
        }
        if rec.cleanup.as_ref().is_some_and(|op| op.background) {
            s.cleaning.store(true, SeqCst);
            drop(_g);
            s.launch_cleanup(app, Arc::clone(&state))?;
            return Ok("已重新开始后台清理".into());
        }
        s.acquire_exclusive(&app)?;
        let result = cleanup(&s.home, &mut rec);
        s.require_lock(&app, s.access.downgrade())?;
        let kept = result?;
        let mut ss = s.session();
        ss.notice = if rec.directory_retained() {
            "旧目录未能安全移除，请检查旧位置。".into()
        } else if kept == 0 {
            "旧数据已清理".into()
        } else {
            format!("已保留 {kept} 个无法核对的旧文件，不会再自动删除。")
        };
        ss.success = kept == 0 && !rec.directory_retained();
        Ok(ss.notice.clone())
    })
    .await
}
#[tauri::command]
pub(crate) async fn storage_relocate(
    app: AppHandle,
    window: tauri::WebviewWindow,
    state: State<'_, Arc<AppRuntimeState>>,
    pick: bool,
) -> R<bool> {
    let state = Arc::clone(&state);
    work(move || {
        state.primary()?;
        let s = &state.storage;
        if !s.recovery {
            return Err("无需重新定位".into());
        }
        let mut rec = if s.repair_record {
            Record {
                active: s.root.clone(),
                ..Record::original()
            }
        } else {
            s.home.record()?
        };
        let mut loc = rec.active.clone().ok_or("找不到原数据标识")?;
        if pick {
            let Some(path) = rfd::FileDialog::new()
                .set_parent(&window)
                .set_title("定位原应用数据目录")
                .pick_folder()
            else {
                return Ok(false);
            };
            if path != loc.root {
                loc.owned = false;
                loc.root = path;
            }
        }
        let _g = s.gate.try_write().map_err(|_| BUSY)?;
        s.acquire_exclusive(&app)?;
        let result = (|| {
            s.home.check(&loc)?;
            let paths = Paths::unified(&loc.root);
            prefs::verify(&paths)?;
            if paths.mail.join(DB).is_file() {
                mail_core::migration::verify(&paths.mail.join(DB), false)?;
            }
            if let Some(op) = rec.cleanup.as_mut() {
                op.to = loc.clone();
                verify_resuming(&s.home, Some(op))?;
            }
            rec.active = Some(loc);
            if s.repair_record {
                store(&s.home.fixed.join("location.json"), &rec)?;
            } else {
                s.home.save(&rec)?;
            }
            restart(&app)?;
            Ok(true)
        })();
        if result.is_err() {
            s.require_lock(&app, s.access.downgrade())?
        }
        result
    })
    .await
}
#[tauri::command]
pub(crate) fn storage_exit(app: AppHandle, state: State<'_, Arc<AppRuntimeState>>) {
    if state.storage.recovery {
        app.exit(0)
    }
}
#[tauri::command]
pub(crate) fn storage_flushed(state: State<'_, Arc<AppRuntimeState>>, ok: bool) {
    if let Some(tx) = state.storage.flush.lock().ok().and_then(|mut s| s.take()) {
        let _ = tx.send(ok);
    }
}

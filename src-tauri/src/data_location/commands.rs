use super::*;
use std::sync::atomic::Ordering::SeqCst;

async fn work<T: Send + 'static>(f: impl FnOnce() -> R<T> + Send + 'static) -> R<T> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|_| "数据位置操作中断，请重新检查")?
}

#[tauri::command]
pub(crate) fn storage_bootstrap(state: State<'_, Arc<AppRuntimeState>>) -> R<Value> {
    let s = &state.storage;
    let r = if s.repair_record {
        Record::original()
    } else {
        s.home.record()?
    };
    let d = &s.paths.settings;
    let initial = s.root.is_some() && !s.recovery;
    let legacy = initial && r.legacy_cleanup;
    let ss = s.session();
    Ok(json!({
        "unified":s.root.is_some(),"readonly":state.singleton_conflict.load(SeqCst),"recovery":s.recovery,
        "path":s.root(),"notice":ss.notice,"noticeKind":if ss.success{"success"} else if ss.notice.is_empty(){""}else{"warning"},
        "logPath":s.paths.logs.join("fingerprint_guard.log"),"profilesPath":s.paths.profiles.join("account_profiles"),
        "preferences":if initial{prefs::get(d,PREFS,json!({}))?}else{json!({})},
        "legacyCleanup":legacy,"legacyPreferences":if legacy{prefs::get(d,LEGACY_PREFS,json!({}))?}else{json!({})},
        "legacyBackground":if legacy{prefs::get(d,LEGACY_BG,Value::Null)?}else{Value::Null},
        "cleanupId":r.cleanup.as_ref().map(|op|op.to.id.clone()).unwrap_or_default()
    }))
}
#[tauri::command]
pub(crate) async fn storage_info(state: State<'_, Arc<AppRuntimeState>>) -> R<Value> {
    let state = Arc::clone(&state);
    work(move || {
        let s = &state.storage;
        let _guard = s.enter()?;
        s.stop.store(false, SeqCst);
        let mut sizes = [0u64; 4];
        for item in enumerate(&s.paths, &s.stop)? {
            sizes[item.kind] += item.size;
        }
        sizes[0] = sizes[0].saturating_add(wal_size(&s.paths)?);
        let items: Vec<_> = s.paths.dirs().into_iter().enumerate().map(|(i, p)| {
            let path = if i == 1 { p.join("account_profiles") } else { p.to_owned() };
            json!({"key": BUCKETS[i], "path": path, "bytes": sizes[i]})
        }).collect();
        Ok(json!({
            "unified": s.root.is_some(), "path": s.root(), "items": items,
            "totalBytes": sizes.iter().sum::<u64>(), "readonly": state.singleton_conflict.load(SeqCst),
            "cleanupId": s.home.record()?.cleanup.map(|op| op.to.id).unwrap_or_default()
        }))
    }).await
}
#[tauri::command]
pub(crate) async fn storage_pick(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<AppRuntimeState>>,
) -> R<Value> {
    state.primary()?;
    if state.storage.busy() {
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
        s.stop.store(false, SeqCst);
        let files = enumerate(&s.paths, &s.stop)?;
        let required = budget(&files, extra_bytes.unwrap_or_default(), &s.paths)?;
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
            files,
            uploads: None,
        });
        Ok(result)
    })
    .await
}
#[tauri::command]
pub(crate) fn storage_status(state: State<'_, Arc<AppRuntimeState>>) -> Value {
    state.storage.session().progress.clone()
}
#[tauri::command]
pub(crate) fn storage_cancel(state: State<'_, Arc<AppRuntimeState>>) -> R<()> {
    let s = &state.storage;
    let ss = s.session();
    if s.moving.load(SeqCst) && !ss.progress["cancellable"].as_bool().unwrap_or(false) {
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
            if s.busy() || ss.request.as_ref() == Some(&request_id) {
                return Err("正在处理迁移，请勿重复操作".into());
            }
            if !safe_id(&request_id) || ss.preview.as_ref().map(|v| &v.id) != Some(&preview_id) {
                return Err("目录预览已失效，请重新选择".into());
            }
            s.stop.store(false, SeqCst);
            s.moving.store(true, SeqCst);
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
            s.access.exclusive()?;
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
            };
            job.perform(|phase, done, total| {
                let message = match phase {
                    "copying" => "正在复制应用数据",
                    "verifying" => "正在核对数据库与文件",
                    _ => "正在切换目录并重启，请勿退出",
                };
                s.progress(&app, phase, done, total, message)
            })?;
            if let Err(err) = restart(&app) {
                let mut rec = s.home.record()?;
                if let Some(op) = rec.pending.take() {
                    discard(&s.home, &op);
                    s.home.save(&rec)?;
                }
                return Err(err);
            }
            Ok(())
        })();
        if result.is_err() {
            if drained {
                state.mail.resume();
            }
            if let Some(enabled) = watcher {
                let _ = state.engine.pause_storage(false);
                state.watcher_enabled.store(enabled, SeqCst);
            }
            if exclusive {
                s.access.downgrade()?;
            }
            s.moving.store(false, SeqCst);
            s.progress(&app, "idle", 0, 0, "");
        }
        result
    })
    .await
}
#[tauri::command]
pub(crate) async fn storage_retry_cleanup(state: State<'_, Arc<AppRuntimeState>>) -> R<String> {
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
        s.access.exclusive()?;
        let result = cleanup(&s.home, &mut rec);
        s.access.downgrade()?;
        let kept = result?;
        let mut ss = s.session();
        ss.notice = if kept == 0 {
            "旧数据已清理".into()
        } else {
            format!("已保留 {kept} 个无法核对的旧文件，不会再自动删除。")
        };
        ss.success = kept == 0;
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
            loc.root = path;
        }
        let _g = s.gate.try_write().map_err(|_| BUSY)?;
        s.access.exclusive()?;
        let result = (|| {
            s.home.check(&loc)?;
            let paths = Paths::unified(&loc.root);
            prefs::verify(&paths)?;
            if paths.mail.join(DB).is_file() {
                mail_core::migration::verify(&paths.mail.join(DB), false)?;
            }
            if let Some(op) = rec.cleanup.as_mut() {
                op.to = loc.clone();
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
            s.access.downgrade()?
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

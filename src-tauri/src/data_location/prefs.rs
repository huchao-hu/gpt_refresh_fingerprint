use super::*;
use tauri::ipc::{InvokeBody, Request, Response};

const KEYS: [&str; 16] = [
    "cg_privacy",
    "cg_view_mode",
    "cg_retired_view_mode",
    "cg_mail_master_view_mode",
    "cg_gpt_view_mode",
    "cg_accounts_page_size",
    "cg_retired_page_size",
    "cg_mail_master_page_size",
    "cg_accounts_order_v1",
    "cg_retired_order_v1",
    "cg_mail_master_order_v1",
    "cg_plan_interval_minutes",
    "cg_plan_badges_v1",
    "cg_gpt_dismissed_v1",
    "aegis.update",
    "aegis.pendingReleaseNotes",
];
pub(super) fn check_values(v: &Value) -> R<()> {
    if !v.as_object().is_some_and(|m| {
        m.iter()
            .all(|(k, v)| KEYS.contains(&k.as_str()) && v.is_string())
    }) {
        return Err("偏好设置格式错误".into());
    }
    Ok(())
}

// 迁移前界面先冻结偏好，守护随后才暂停。仅交接这个时间差内仍未保存的切号，
// 保持偏好原件、迁移校验及旧目录清理使用的快照一致。
pub(super) fn pending_transition(values: &Value, event: &AccountTransition) -> Option<Value> {
    #[derive(Deserialize)]
    struct Order<'a> {
        transition: &'a str,
    }
    let saved = values["cg_accounts_order_v1"]
        .as_str()
        .and_then(|s| serde_json::from_str::<Order<'_>>(s).ok());
    if saved.is_some_and(|order| order.transition == event.id) {
        return None;
    }
    serde_json::to_value(event).ok()
}

pub(super) fn decode_transition(value: Value) -> Option<AccountTransition> {
    let event: AccountTransition = serde_json::from_value(value).ok()?;
    let (session, number) = event.id.split_once(':')?;
    (session.len() == 32
        && session.bytes().all(|b| b.is_ascii_hexdigit())
        && number.parse::<u64>().is_ok_and(|n| n > 0)
        && safe_id(&event.previous)
        && safe_id(&event.current)
        && event.previous != event.current)
        .then_some(event)
}

pub(super) fn get(dir: &Path, name: &str, default: Value) -> R<Value> {
    let path = dir.join(name);
    if exists(&path)? {
        load(&path)
    } else {
        Ok(default)
    }
}
fn image(dir: &Path, id: &str) -> R<PathBuf> {
    if !safe_id(id) {
        return Err("背景图片标识无效".into());
    }
    let p = dir.join("images").join(format!("{id}.webp"));
    clean_path(&p)?;
    Ok(p)
}
fn skins(v: &Value) -> R<Vec<(&str, u64)>> {
    if v.is_null() {
        return Ok(vec![]);
    }
    let mut all = Vec::new();
    for item in v["skins"].as_array().ok_or("背景图库信息无效")? {
        let id = item["id"]
            .as_str()
            .filter(|id| safe_id(id))
            .ok_or("背景图片标识无效")?;
        let bytes = item["size"].as_u64().ok_or("图片数据长度无效")?;
        if all
            .iter()
            .any(|&(old, _): &(&str, u64)| old.eq_ignore_ascii_case(id))
        {
            return Err("背景标识重复".into());
        }
        all.push((id, bytes));
    }
    Ok(all)
}
fn validate_images(dir: &Path, meta: &Value) -> R<u64> {
    let mut bytes = 0u64;
    for (id, size) in skins(meta)? {
        let m = image(dir, id)?.metadata().map_err(io)?;
        if !m.is_file() || m.len() != size {
            return Err("背景图片缺失或大小不符".into());
        }
        bytes = bytes.saturating_add(m.len());
    }
    Ok(bytes)
}

// 临时目录的直接子项是 images 目录。按实际引用的图片核对长度，不能将目录长度当作图片大小。
pub(super) fn background_bytes(meta: &Value, uploads: Option<&tempfile::TempDir>) -> R<u64> {
    let bytes = match uploads {
        Some(tmp) => validate_images(tmp.path(), meta)?,
        None if skins(meta)?.is_empty() => 0,
        None => return Err("背景图片尚未导出".into()),
    };
    let metadata = serde_json::to_vec(meta).map_err(|_| "背景图库信息无效")?;
    Ok(bytes.saturating_add(metadata.len() as u64 * 2))
}
pub(super) fn verify(paths: &Paths) -> R<()> {
    crate::gpt::verify_store(&paths.settings.join(GPT_ACCOUNTS))?;
    check_values(&get(&paths.settings, PREFS, json!({}))?)?;
    validate_images(
        &paths.settings,
        &get(&paths.settings, BACKGROUND, Value::Null)?,
    )?;
    let behavior = paths.settings.join("close-behavior.json");
    if exists(&behavior)? {
        let _: crate::close_window::Behavior = load(&behavior)?;
    }
    Ok(())
}
pub(super) fn import(
    dst: &Paths,
    values: &Value,
    bg: &Value,
    uploads: Option<&tempfile::TempDir>,
    stop: &AtomicBool,
    flush: &mut dyn FnMut(File) -> R<()>,
) -> R<()> {
    check_values(values)?;
    for (id, _) in skins(bg)? {
        let src = image(uploads.ok_or("背景图片尚未导出")?.path(), id)?;
        let target = image(&dst.settings, id)?;
        // 背景需要立即回读校验，不能在落盘前就开始核对。
        let (_, hash) = copy_file(&src, &target, stop, |_| {}, &mut |file| {
            file.sync_all().map_err(io)
        })?;
        if digest(&target, stop)?.1 != hash {
            return Err("背景图片校验未通过".into());
        }
    }
    validate_images(&dst.settings, bg)?;
    // 仅写入首次迁移的全新暂存目录。文件随整个目录发布，禁止覆盖意外出现的同名文件。
    for (names, data) in [
        ([PREFS, LEGACY_PREFS], values),
        ([BACKGROUND, LEGACY_BG], bg),
    ] {
        let bytes = serde_json::to_vec(data).map_err(|_| "无法保存界面设置")?;
        for name in names {
            check_stop(stop)?;
            let path = dst.settings.join(name);
            clean_path(&path)?;
            let mut file = File::create_new(path).map_err(io)?;
            file.write_all(&bytes).map_err(io)?;
            flush(file)?;
        }
    }
    Ok(())
}

fn writing(state: &AppRuntimeState) -> R<std::sync::RwLockReadGuard<'_, ()>> {
    // 退出前前端仍需提交最后一次调整的背景和偏好。
    state.primary()?;
    let s = &state.storage;
    let guard = s.gate.try_read().map_err(|_| BUSY)?;
    if s.recovery || s.moving.load(Ordering::Acquire) {
        return Err(BUSY.into());
    }
    if let Some(loc) = &s.root {
        s.home.check(loc)?;
    }
    Ok(guard)
}
#[tauri::command]
pub(crate) fn storage_preferences(state: State<'_, Arc<AppRuntimeState>>, values: Value) -> R<()> {
    let _guard = writing(&state)?;
    let s = &state.storage;
    if s.root.is_none() {
        return Err("尚未切换数据位置".into());
    }
    check_values(&values)?;
    let _settings = s.settings_lock.write().map_err(|_| BUSY)?;
    store(&s.paths.settings.join(PREFS), &values)
}
#[tauri::command]
pub(crate) fn storage_background(state: State<'_, Arc<AppRuntimeState>>) -> R<Value> {
    let s = &state.storage;
    if s.recovery || s.root.is_none() {
        return Ok(Value::Null);
    }
    get(&s.paths.settings, BACKGROUND, Value::Null)
}
#[tauri::command]
pub(crate) fn storage_image_write(
    state: State<'_, Arc<AppRuntimeState>>,
    request: Request<'_>,
) -> R<()> {
    let _guard = writing(&state)?;
    let id = request
        .headers()
        .get("x-image-id")
        .and_then(|s| s.to_str().ok())
        .ok_or("未选择背景图片")?;
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err("图片格式无效".into());
    };
    let s = &state.storage;
    if s.root.is_some() {
        let _settings = s.settings_lock.write().map_err(|_| BUSY)?;
        atomic(&image(&s.paths.settings, id)?, bytes)
    } else {
        let mut session = s.session();
        let p = session.preview.as_mut().ok_or("请重新选择位置")?;
        if p.uploads.is_none() {
            p.uploads = Some(tempfile::tempdir_in(&s.home.fixed).map_err(io)?)
        }
        atomic(&image(p.uploads.as_ref().unwrap().path(), id)?, bytes)
    }
}
#[tauri::command]
pub(crate) fn storage_image_read(
    state: State<'_, Arc<AppRuntimeState>>,
    id: String,
) -> R<Response> {
    let s = &state.storage;
    if s.recovery || s.root.is_none() {
        return Err("数据目录不可用".into());
    }
    Ok(Response::new(
        fs::read(image(&s.paths.settings, &id)?).map_err(io)?,
    ))
}
#[tauri::command]
pub(crate) fn storage_background_save(
    state: State<'_, Arc<AppRuntimeState>>,
    metadata: Value,
) -> R<()> {
    let _guard = writing(&state)?;
    let s = &state.storage;
    if s.root.is_none() {
        return Err("尚未切换数据位置".into());
    }
    let d = &s.paths.settings;
    let _settings = s.settings_lock.write().map_err(|_| BUSY)?;
    validate_images(d, &metadata)?;
    let old = get(d, BACKGROUND, Value::Null)?;
    let now = skins(&metadata)?;
    store(&d.join(BACKGROUND), &metadata)?;
    for (id, _) in skins(&old)? {
        if !now.iter().any(|(n, _)| n.eq_ignore_ascii_case(id)) {
            let _ = fs::remove_file(image(d, id)?);
        }
    }
    Ok(())
}
#[tauri::command]
pub(crate) async fn storage_legacy_done(state: State<'_, Arc<AppRuntimeState>>) -> R<()> {
    let state = Arc::clone(&state);
    // 检查点正在落盘时，在工作线程等记录锁，避免阻塞界面。
    commands::work(move || {
        let _guard = writing(&state)?;
        let s = &state.storage;
        let record = s.lock_record()?;
        let mut r = s.home.record()?;
        if s.root.is_some() && r.active == s.root && r.legacy_cleanup {
            r.legacy_cleanup = false;
            s.home.save(&r)?;
            drop(record);
            for file in [LEGACY_PREFS, LEGACY_BG] {
                let _ = fs::remove_file(s.paths.settings.join(file));
            }
        }
        Ok(())
    })
    .await
}

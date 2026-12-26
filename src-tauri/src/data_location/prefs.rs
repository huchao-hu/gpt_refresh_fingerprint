use super::*;
use tauri::ipc::{InvokeBody, Request, Response};

const KEYS: [&str; 9] = [
    "cg_privacy",
    "cg_view_mode",
    "cg_retired_view_mode",
    "cg_accounts_page_size",
    "cg_retired_page_size",
    "cg_plan_interval_minutes",
    "cg_plan_badges_v1",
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
fn validate_images(dir: &Path, meta: &Value) -> R<()> {
    for (id, size) in skins(meta)? {
        let p = image(dir, id)?;
        if !p.is_file() || p.metadata().map_err(io)?.len() != size {
            return Err("背景图片缺失或大小不符".into());
        }
    }
    Ok(())
}
pub(super) fn verify(paths: &Paths) -> R<()> {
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
) -> R<()> {
    check_values(values)?;
    for (id, _) in skins(bg)? {
        let src = image(uploads.ok_or("背景图片尚未导出")?.path(), id)?;
        let target = image(&dst.settings, id)?;
        let (_, hash) = put_file(&src, &target, stop, |_| {})?;
        if digest(&target, stop)?.1 != hash {
            return Err("背景图片校验未通过".into());
        }
    }
    validate_images(&dst.settings, bg)?;
    for file in [PREFS, LEGACY_PREFS] {
        store(&dst.settings.join(file), values)?
    }
    for file in [BACKGROUND, LEGACY_BG] {
        store(&dst.settings.join(file), bg)?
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
pub(crate) fn storage_legacy_done(state: State<'_, Arc<AppRuntimeState>>) -> R<()> {
    let _guard = writing(&state)?;
    let s = &state.storage;
    let mut r = s.home.record()?;
    if s.root.is_some() && r.active == s.root && r.legacy_cleanup {
        r.legacy_cleanup = false;
        s.home.save(&r)?;
        for file in [LEGACY_PREFS, LEGACY_BG] {
            let _ = fs::remove_file(s.paths.settings.join(file));
        }
    }
    Ok(())
}

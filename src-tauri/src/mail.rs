//! 邮箱只在首次使用或已有邮箱库时打开，故障不影响房卡柜及守护进程。
use super::AppRuntimeState;
use mail_core::{Files, Mailbox, MAX_PACKAGE};
use rfd::FileDialog;
use serde_json::Value;
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

#[derive(Default)]
pub(super) struct Runtime {
    slot: Mutex<Option<Arc<Mailbox>>>,
    paused: AtomicBool,
}
fn directory(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_local_data_dir()
        .map(|p| p.join("mail"))
        .map_err(|_| "无法定位当前用户的邮箱目录".into())
}
impl Runtime {
    fn get(&self, app: &AppHandle, primary: bool) -> Result<Arc<Mailbox>, String> {
        let mut slot = self.slot.lock().map_err(|_| "邮箱模块暂不可用")?;
        if self.paused.load(Ordering::SeqCst) {
            return Err("邮箱正在退出或更新".into());
        }
        if let Some(mail) = &*slot {
            if !primary || !mail.read_only() {
                return Ok(Arc::clone(mail));
            }
        }
        let target = app.clone();
        let service = Mailbox::open(&directory(app)?, primary, move |payload| {
            let _ = target.emit_to("main", "mail-job-changed", payload);
        })
        .map_err(|e| e.to_string())?;
        *slot = Some(Arc::clone(&service));
        Ok(service)
    }
    pub(super) fn pause(&self, timeout: Duration) -> bool {
        self.paused.store(true, Ordering::SeqCst);
        let Ok(slot) = self.slot.lock() else {
            return false;
        };
        slot.as_ref().map(|m| m.pause(timeout)).unwrap_or(true)
    }
    #[cfg(feature = "installed")]
    pub(super) fn resume(&self) {
        if let Ok(slot) = self.slot.lock() {
            if let Some(m) = &*slot {
                m.resume()
            }
            self.paused.store(false, Ordering::SeqCst)
        }
    }
}
pub(super) fn start(app: &AppHandle, state: Arc<AppRuntimeState>) {
    let app = app.clone();
    let _ = std::thread::Builder::new()
        .name("mail-scheduler".into())
        .spawn(move || {
            let Ok(dir) = directory(&app) else { return };
            let path = dir.join("mail.sqlite3");
            let mut writer = None;
            let mut open_failed = false;
            while !state.shutdown_flag.load(Ordering::SeqCst) {
                if !state.singleton_conflict.load(Ordering::SeqCst)
                    && !state.mail.paused.load(Ordering::SeqCst)
                {
                    if writer.is_none() && path.is_file() {
                        // 升级失败时不在每个调度周期重跑迁移。用户打开邮箱重试成功后复用新实例。
                        let opened = if open_failed {
                            state.mail.slot.lock().ok().and_then(|slot| slot.clone())
                        } else {
                            match state.mail.get(&app, true) {
                                Ok(mail) => Some(mail),
                                Err(_) => {
                                    open_failed = true;
                                    None
                                }
                            }
                        };
                        writer = opened.filter(|m| !m.read_only());
                    }
                    if let Some(m) = &writer {
                        let _ = m.tick();
                    }
                }
                if let Some(mail) = &writer {
                    mail.wait_for_tick(Duration::from_millis(750));
                } else {
                    std::thread::sleep(Duration::from_secs(3));
                }
            }
        });
}

struct Dialogs(WebviewWindow);
fn suggested_name(input: &str) -> String {
    let name=input.rsplit(['\\','/']).next().unwrap_or_default().chars()
        .filter(|c|!c.is_control()&&!matches!(c,'<'|'>'|':'|'"'|'|'|'?'|'*'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .take(120).collect::<String>();
    let safe = name.trim_matches([' ', '.']);
    let stem = safe
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if safe.is_empty()
        || matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        || (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.chars().nth(3).is_some_and(char::is_numeric)
    {
        return "附件.bin".into();
    }
    safe.into()
}
impl Files for Dialogs {
    fn pick(&self) -> Result<Option<Vec<u8>>, String> {
        let Some(path) = FileDialog::new()
            .set_parent(&self.0)
            .set_title("选择邮箱资料包")
            .add_filter("邮箱资料包", &["json"])
            .pick_file()
        else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        File::open(path)
            .and_then(|f| f.take(MAX_PACKAGE + 1).read_to_end(&mut bytes))
            .map_err(|_| "无法读取资料包，请检查文件权限")?;
        Ok(Some(bytes))
    }
    fn save(&self, name: &str, contents: &[u8]) -> Result<bool, String> {
        let Some(path) = FileDialog::new()
            .set_parent(&self.0)
            .set_title("另存为新文件")
            .set_file_name(suggested_name(name))
            .save_file()
        else {
            return Ok(false);
        };
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|_| "无法新建文件，请选择可写目录和未使用的文件名")?;
        if file
            .write_all(contents)
            .and_then(|_| file.sync_all())
            .is_err()
        {
            drop(file);
            let _ = std::fs::remove_file(path);
            return Err("文件保存失败，请检查磁盘空间".into());
        }
        Ok(true)
    }
}

#[tauri::command]
pub(super) async fn mail_command(
    window: WebviewWindow,
    state: State<'_, Arc<AppRuntimeState>>,
    request: Value,
) -> Result<Value, String> {
    let url = window.url().map_err(|_| "无法确认邮箱窗口")?;
    if window.label() != "main"
        || !matches!(
            (url.scheme(), url.host_str()),
            ("tauri", Some("localhost")) | ("http" | "https", Some("tauri.localhost"))
        )
    {
        return Err("请在应用主窗口中使用邮箱".into());
    }
    let runtime = Arc::clone(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let primary = !runtime.singleton_conflict.load(Ordering::SeqCst);
        let mail = runtime.mail.get(window.app_handle(), primary)?;
        mail.handle(request, &Dialogs(window))
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|_| "邮箱操作中断，请刷新后核对")?
}

#[cfg(test)]
mod tests {
    #[test]
    fn safe_default_name() {
        use super::suggested_name;
        assert_eq!(suggested_name(r"..\q/项目.txt"), "项目.txt");
        assert_eq!(suggested_name("NUL.pdf"), "附件.bin");
        assert_eq!(suggested_name("a:\u{202e}exe.txt"), "aexe.txt");
    }
}

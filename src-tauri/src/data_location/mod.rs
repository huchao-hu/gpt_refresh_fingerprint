//! 启动时先选择且只选择一份数据。迁移过程中旧位置保持有效，
//! 只有新进程验证通过并持久化 active 后，才允许清理上一份。
mod background;
mod commands;
mod drive;
mod flush;
mod handoff;
mod paths;
mod prefs;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::with_sandbox_runtime;
mod transfer;

use super::AppRuntimeState;
pub(crate) use commands::*;
use fs2::FileExt;
use gpt_refresh_core::infra::storage::AccountTransition;
pub(crate) use handoff::{handoff_active, run_progress_window};
use handoff::{Cleanup, Link, Phase};
use paths::*;
pub(crate) use paths::{child_metadata, clean_path, GPT_MARKER};
pub(crate) use prefs::*;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, RwLock,
};
use std::time::Duration;
use tauri::{AppHandle, Emitter, State};
use transfer::*;
type R<T> = Result<T, String>;

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
struct Location {
    root: PathBuf,
    id: String,
    // 旧版记录无法确认根目录的归属。只移除明确由本应用创建的专用目录。
    #[serde(default)]
    owned: bool,
}
#[derive(Serialize, Deserialize)]
struct Marker {
    version: u32,
    id: String,
    mail: bool,
    profiles: bool,
}
#[derive(Clone, Serialize, Deserialize)]
struct Transfer {
    to: Location,
    from: Option<Location>,
    ready: bool,
    created: bool,
    watcher: bool,
    // 只用于跨重启交接，旧版本或无待提交顺序时省略。解析失败不影响数据目录核验。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_transition: Option<Value>,
    #[serde(default)]
    digest: String,
    // 旧记录缺省为同步清理。新进程在核对清单后才能交给后台继续处理。
    #[serde(default)]
    background: bool,
    // 按清单顺序逐组记录。true 已确认落盘，false 整组已被移走，须保留旧件。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    archived: Vec<bool>,
}
#[derive(Serialize, Deserialize, Default, Clone)]
struct Record {
    version: u32,
    #[serde(deserialize_with = "Option::deserialize")]
    active: Option<Location>,
    #[serde(deserialize_with = "Option::deserialize")]
    pending: Option<Transfer>,
    #[serde(deserialize_with = "Option::deserialize")]
    cleanup: Option<Transfer>,
    #[serde(default)]
    legacy_cleanup: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_cleanup: Option<Retained>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct Retained {
    count: usize,
    bytes: u64,
    profiles: usize,
    #[serde(default)]
    directory: bool,
}

impl Record {
    fn directory_retained(&self) -> bool {
        self.last_cleanup.as_ref().is_some_and(|r| r.directory)
    }

    fn cleanup_report(&self) -> Value {
        let (state, reason, totals) = if self.cleanup.is_some() {
            (
                "pending",
                "旧文件仍在使用或暂时无法核对。请检查磁盘连接并稍后重试。",
                None,
            )
        } else if let Some(r) = self.last_cleanup.as_ref() {
            match (r.count, r.directory) {
                (_, true) => (
                    "retained",
                    "旧目录未能安全移除，请检查旧位置。新数据可正常使用。",
                    Some(r),
                ),
                (0, false) => ("done", "已核对并清理本次迁移的旧数据。", Some(r)),
                _ if r.profiles > 0 => (
                    "retained",
                    "档案组已被移动或替换，无法确认的旧副本已保留。",
                    Some(r),
                ),
                _ => (
                    "retained",
                    "部分文件已变化或缺少可核对的副本，原件已保留。",
                    Some(r),
                ),
            }
        } else {
            return Value::Null;
        };
        let count = totals.map_or(0, |r| r.count);
        let profiles = totals.map_or(0, |r| r.profiles);
        json!({"state":state, "reason":reason, "count":count, "profiles":profiles,
               "changed":count.saturating_sub(profiles), "bytes":totals.map_or(0, |r| r.bytes)})
    }

    fn original() -> Self {
        Self {
            version: 1,
            ..Default::default()
        }
    }
}
pub(crate) fn load<T: DeserializeOwned>(path: &Path) -> R<T> {
    clean_path(path)?;
    let reader = std::io::BufReader::new(File::open(path).map_err(io)?);
    serde_json::from_reader(reader).map_err(|_| "应用数据记录损坏，请检查存储目录".into())
}
fn atomic(path: &Path, bytes: &[u8]) -> R<()> {
    atomic_write(path, |file| file.write_all(bytes).map_err(io))
}
fn atomic_write(path: &Path, write: impl FnOnce(&mut File) -> R<()>) -> R<()> {
    let parent = path.parent().ok_or("文件路径无效")?;
    clean_path(path)?;
    fs::create_dir_all(parent).map_err(io)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(io)?;
    write(tmp.as_file_mut())?;
    tmp.as_file().sync_all().map_err(io)?;
    tmp.persist(path).map_err(|e| io(e.error))?;
    Ok(())
}
pub(crate) fn store(path: &Path, value: &impl Serialize) -> R<()> {
    atomic(
        path,
        &serde_json::to_vec(value).map_err(|_| "无法保存数据记录")?,
    )
}
fn lock_file(path: &Path) -> R<File> {
    clean_path(path)?;
    let mut options = OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(3);
    }
    options
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
        .map_err(io)
}
struct Access(File);
impl Access {
    fn acquire(home: &Home) -> R<Self> {
        clean_path(&home.fixed)?;
        fs::create_dir_all(&home.fixed).map_err(io)?;
        let f = lock_file(&home.fixed.join("access.lock"))?;
        FileExt::try_lock_shared(&f).map_err(|_| BUSY)?;
        Ok(Self(f))
    }
    fn exclusive(&self) -> R<()> {
        self.try_exclusive()?
            .then_some(())
            .ok_or_else(|| BUSY.into())
    }
    // Ok(false) 表示独占失败但共享锁已经恢复，只有这个分支可以安全地继续使用。
    fn try_exclusive(&self) -> R<bool> {
        FileExt::unlock(&self.0).map_err(io)?;
        if FileExt::try_lock_exclusive(&self.0).is_ok() {
            return Ok(true);
        }
        FileExt::lock_shared(&self.0).map_err(io)?;
        Ok(false)
    }
    fn downgrade(&self) -> R<()> {
        FileExt::unlock(&self.0).map_err(io)?;
        FileExt::lock_shared(&self.0).map_err(io)
    }
}
impl Home {
    fn record(&self) -> R<Record> {
        let file = self.fixed.join("location.json");
        if !exists(&file)? && !exists(&self.fixed.join("location.prev.json"))? {
            return Ok(Record::original());
        }
        Self::read_record(&file)
    }
    fn read_record(file: &Path) -> R<Record> {
        let rec: Record = load(file)?;
        if rec.version != 1 {
            return Err("数据位置记录版本不兼容".into());
        }
        if rec
            .active
            .as_ref()
            .is_some_and(|l| !safe_id(&l.id) || !l.root.is_absolute())
            || rec
                .pending
                .as_ref()
                .is_some_and(|t| t.from != rec.active || rec.cleanup.is_some())
            || rec
                .cleanup
                .as_ref()
                .is_some_and(|t| !t.ready || Some(&t.to) != rec.active.as_ref())
            || (rec.legacy_cleanup && rec.active.is_none())
        {
            return Err("数据位置记录不一致".into());
        }
        Ok(rec)
    }
    // 备用记录只能提供待用户确认的目录标识。不能重放上一次的迁移或删除动作。
    fn recovery_location(&self) -> R<Location> {
        let backup = Self::read_record(&self.fixed.join("location.prev.json"))?;
        match backup.pending {
            Some(op) if op.ready && safe_id(&op.to.id) => Ok(op.to),
            None => backup
                .active
                .ok_or_else(|| "备用记录没有已确认的数据目录".into()),
            _ => Err("备用记录中的迁移尚未完成".into()),
        }
    }
    fn save(&self, r: &Record) -> R<()> {
        let path = self.fixed.join("location.json");
        if exists(&path)? {
            let old: Record = load(&path)?;
            store(&self.fixed.join("location.prev.json"), &old)?
        }
        store(&path, r)
    }
    fn check(&self, loc: &Location) -> R<Marker> {
        self.check_root(&loc.root)?;
        let m: Marker = load(&loc.root.join(MARK))?;
        if m.version != 1 || !safe_id(&m.id) || m.id != loc.id {
            return Err("目录不属于这份应用数据，请重新定位".into());
        }
        let paths = Paths::unified(&loc.root);
        for dir in paths.dirs() {
            clean_path(dir)?;
        }
        let db = paths.mail.join(DB);
        check_link(&db)?;
        for sidecar in [
            "mail.sqlite3-wal",
            "mail.sqlite3-shm",
            "mail.sqlite3-journal",
            "writer.lock",
        ] {
            check_link(&paths.mail.join(sidecar))?;
        }
        check_link(&paths.settings.join(PREFS))?;
        if m.mail && !db.is_file() {
            return Err("已迁移的邮箱库缺失，已停止写入".into());
        }
        if m.profiles && (!paths.profiles.is_dir() || !paths.settings.join(PREFS).is_file()) {
            return Err("账号档案目录或应用设置缺失".into());
        }
        Ok(m)
    }
    fn check_startup(&self, loc: &Location, primary: bool) -> R<()> {
        let mut marker = self.check(loc)?;
        // 安装器明确清除了应用资料时，首次启动恢复空的资料目录和标记。
        if primary && !marker.profiles {
            let paths = self.layout(Some(loc));
            fs::create_dir_all(&paths.profiles).map_err(io)?;
            let file = paths.settings.join(PREFS);
            if !exists(&file)? {
                store(&file, &json!({}))?;
            }
            marker.profiles = true;
            store(&loc.root.join(MARK), &marker)?;
        }
        Ok(())
    }
    fn activate(&self, rec: &mut Record, progress: impl FnMut(u64, u64)) -> R<(String, bool)> {
        let Some(op) = rec.pending.clone() else {
            return Ok((String::new(), true));
        };
        if op.from != rec.active || !safe_id(&op.to.id) {
            return Err("迁移位置记录不一致".into());
        }
        let valid = if op.ready {
            verify_target(self, &op, progress)
        } else {
            Err("复制未完成".to_string())
        };
        if let Err(err) = valid {
            if let Some(loc) = &rec.active {
                self.check(loc)?;
            }
            if op.ready || !op.digest.is_empty() {
                verify_original(self, &op)?;
            }
            discard(self, &op);
            rec.pending = None;
            rec.last_cleanup = None;
            self.save(rec)?;
            return Ok((format!("迁移未生效，仍使用原位置。{err}"), op.watcher));
        }
        rec.active = Some(op.to.clone());
        rec.pending = None;
        rec.last_cleanup = None;
        rec.cleanup = Some(op.clone());
        rec.legacy_cleanup = op.from.is_none();
        self.save(rec)?;
        Ok(("已从新位置启动，数据校验通过。".into(), op.watcher))
    }
}

struct Preview {
    id: String,
    path: PathBuf,
    pick: PathBuf,
    directory_id: String,
    sub: bool,
    scan: Scan,
    uploads: Option<tempfile::TempDir>,
}
#[derive(Default)]
struct Session {
    gpt_logout: bool,
    selection: Option<PathBuf>,
    preview: Option<Preview>,
    request: Option<String>,
    progress: Value,
    notice: String,
    success: bool,
    account_transition: Option<AccountTransition>,
    // 原进程和接手进程先后占用同一进度通道。普通启动不创建窗口和线程。
    link: Option<Link>,
    preparing: Option<String>,
}
pub(crate) struct Storage {
    pub paths: Paths,
    pub recovery: bool,
    repair_record: bool,
    pub watcher: bool,
    pub moving: AtomicBool,
    cleaning: AtomicBool,
    // 只用于调度。后台工人观察业务访问，不反向申请写锁、阻塞前台。
    cleanup_activity: AtomicBool,
    pub exiting: AtomicBool,
    gate: RwLock<()>,
    record_lock: Mutex<()>,
    settings_lock: RwLock<()>,
    home: Home,
    access: Access,
    root: Option<Location>,
    session: Mutex<Session>,
    stop: AtomicBool,
    measure_stop: AtomicBool,
    pub flush: Mutex<Option<std::sync::mpsc::Sender<bool>>>,
}
pub(crate) struct LogoutGuard<'a>(&'a Storage);
impl Drop for LogoutGuard<'_> {
    fn drop(&mut self) {
        self.0.session().gpt_logout = false;
    }
}

impl Storage {
    // 与迁移启动共用极短的互斥区，远程等待期间不持有目录锁、设置锁或数据库事务。
    pub(crate) fn begin_gpt_logout(&self) -> R<LogoutGuard<'_>> {
        let mut session = self.session();
        if self.busy() || session.gpt_logout {
            return Err(BUSY.into());
        }
        session.gpt_logout = true;
        Ok(LogoutGuard(self))
    }
    fn gpt_path(&self) -> R<PathBuf> {
        self.check_location()?;
        let path = self.paths.settings.join(GPT_ACCOUNTS);
        clean_path(&path)?;
        Ok(path)
    }

    /// 与迁移、清理共用写入边界。网络请求期间不占有存储锁。
    pub(crate) fn with_gpt<T>(&self, f: impl FnOnce(&Path) -> R<T>) -> R<T> {
        let _gate = self.enter()?;
        let _lock = self.settings_lock.write().map_err(|_| BUSY)?;
        f(&self.gpt_path()?)
    }

    /// 共享路径和初始化保护。只读快照与订阅的单写入者使用独立 SQLite 连接，
    /// 结果写入由订阅写锁和事务保护。建库、迁移、修改账号和配置仍需独占。
    pub(crate) fn with_gpt_snapshot<T>(&self, f: impl FnOnce(&Path) -> R<T>) -> R<T> {
        let _gate = self.enter()?;
        let read = self.settings_lock.read().map_err(|_| BUSY)?;
        let path = self.gpt_path()?;
        if path.with_file_name(GPT_MARKER).is_file() {
            return f(&path);
        }
        drop(read);
        let _lock = self.settings_lock.write().map_err(|_| BUSY)?;
        f(&self.gpt_path()?)
    }

    pub(crate) fn take_account_transition(&self) -> Option<AccountTransition> {
        if self.recovery {
            return None;
        }
        self.session().account_transition.take()
    }

    pub(crate) fn resuming(&self) -> bool {
        self.session()
            .link
            .as_ref()
            .is_some_and(|l| l.request.is_empty())
    }
    pub fn begin(primary: bool) -> R<Self> {
        Self::open(Home::system()?, primary)
    }
    fn open(home: Home, primary: bool) -> R<Self> {
        let access = Access::acquire(&home)?;
        let (mut rec, repair_record) = match home.record() {
            Ok(r) => (r, false),
            Err(err) => {
                let file = home.fixed.join("location.json");
                if load::<Value>(&file).is_ok_and(|v| v["version"].as_u64().is_some_and(|v| v != 1))
                {
                    return Err(err);
                }
                let active = home
                    .recovery_location()
                    .map_err(|_| format!("{err}。请核对 {}，未创建空数据库。", file.display()))?;
                (
                    Record {
                        active: Some(active),
                        ..Record::original()
                    },
                    true,
                )
            }
        };
        let mut session = Session::default();
        if primary {
            session.link = Link::resume(&home, &rec);
            if let Some(link) = &mut session.link {
                link.step(Phase::Activating, 0, 0)
            }
        }
        let mut status = Cleanup::Unneeded;
        let mut cleaning = false;
        let mut watcher = true;
        let mut recovery = false;
        let activating = rec.pending.is_some();
        if activating {
            if !primary {
                return Err(BUSY.into());
            }
            access.exclusive()?;
            // activate 成功后 pending 会变为 cleanup，切号提示不能跟着清理记录反复生效。
            let incoming = rec
                .pending
                .as_mut()
                .and_then(|op| op.account_transition.take());
            let (message, enabled) = home.activate(&mut rec, |done, total| {
                if let Some(link) = &mut session.link {
                    link.step(Phase::Activating, done, total)
                }
            })?;
            watcher = enabled;
            session.success = rec.cleanup.is_some();
            if session.success {
                session.account_transition = incoming.and_then(prefs::decode_transition);
            }
            session.notice = message;
            access.downgrade()?;
        }
        if let Some(loc) = rec.active.as_ref() {
            if repair_record {
                recovery = true;
                session.notice =
                    "数据位置记录损坏。请确认备用记录中的目录，核对通过后恢复。".into();
            } else if let Err(e) = home.check_startup(loc, primary).and_then(|()| {
                // 首次接手已经完整读回，只有中途退出后的再次启动才复核剩余档案。
                if !activating {
                    verify_resuming(&home, rec.cleanup.as_ref())?;
                }
                Ok(())
            }) {
                session.notice = format!("无法访问数据目录。{e}");
                recovery = true;
            } else if primary && rec.cleanup.as_ref().is_some_and(|op| op.background) {
                cleaning = true;
                status = Cleanup::Background;
                session.success = true;
                session.notice = "新位置已启用，正在后台确认档案写入并清理旧数据。".into();
            } else if primary && rec.cleanup.is_some() {
                if let Some(link) = &mut session.link {
                    link.step(Phase::Cleaning, 0, 0)
                }
                let result = if access.try_exclusive()? {
                    let res = cleanup_progress(&home, &mut rec, |done, total| {
                        if let Some(link) = &mut session.link {
                            link.step(Phase::Cleaning, done, total)
                        }
                    });
                    access.downgrade()?;
                    res
                } else {
                    Err(BUSY.into())
                };
                match result {
                    Ok(0) if rec.directory_retained() => {
                        status = Cleanup::Kept(0);
                        session.success = false;
                        session.notice = "迁移成功，旧目录未能安全移除，请检查旧位置。".into();
                    }
                    Ok(0) => {
                        status = Cleanup::Done;
                        session.success = true;
                        session.notice.push_str("已自动删除本次迁移的旧数据。")
                    }
                    Ok(n) => {
                        status = Cleanup::Kept(n as u64);
                        session.success = false;
                        session.notice = format!("迁移成功。因源文件或目标文件变更，已保留 {n} 个旧文件，不会再自动删除。")
                    }
                    Err(e) => {
                        status = Cleanup::Pending;
                        session.success = false;
                        session.notice = format!("迁移成功，部分旧数据待清理。{e}")
                    }
                }
            }
        }
        if let Some(link) = &mut session.link {
            let phase = if recovery {
                Phase::Recovery
            } else if !rec.active.as_ref().is_some_and(|loc| link.matches(&loc.id)) {
                Phase::Reverted
            } else {
                if session.notice.is_empty() {
                    session.success = true;
                    session.notice = "已从新位置重新打开，迁移记录已核对。".into();
                }
                if rec.legacy_cleanup {
                    Phase::Legacy
                } else {
                    Phase::Opening
                }
            };
            link.finish(phase, status);
        }
        Ok(Self {
            paths: home.layout(rec.active.as_ref()),
            home,
            access,
            root: rec.active,
            watcher,
            recovery,
            repair_record,
            session: Mutex::new(session),
            moving: AtomicBool::new(false),
            cleaning: AtomicBool::new(cleaning),
            cleanup_activity: AtomicBool::new(false),
            exiting: AtomicBool::new(false),
            gate: RwLock::new(()),
            record_lock: Mutex::new(()),
            settings_lock: RwLock::new(()),
            stop: AtomicBool::new(false),
            measure_stop: AtomicBool::new(false),
            flush: Mutex::new(None),
        })
    }
    pub fn root(&self) -> Option<PathBuf> {
        self.root.as_ref().map(|l| l.root.clone())
    }
    pub(crate) fn check_location(&self) -> R<()> {
        if self.recovery {
            return Err("数据位置需要恢复".into());
        }
        if let Some(loc) = &self.root {
            self.home.check(loc)?;
        }
        Ok(())
    }
    pub(crate) fn mail_ready(&self) -> R<()> {
        if let Some(loc) = &self.root {
            let mut marker = self.home.check(loc)?;
            if !marker.mail && self.paths.mail.join(DB).is_file() {
                marker.mail = true;
                store(&loc.root.join(MARK), &marker)?;
            }
        }
        Ok(())
    }
    pub fn busy(&self) -> bool {
        self.recovery || self.moving.load(Ordering::Acquire) || self.exiting.load(Ordering::Acquire)
    }
    pub fn enter(&self) -> R<std::sync::RwLockReadGuard<'_, ()>> {
        let guard = self.gate.try_read().map_err(|_| BUSY)?;
        if self.busy() {
            return Err(BUSY.into());
        }
        if self.cleaning.load(Ordering::Relaxed) {
            self.cleanup_activity.store(true, Ordering::Relaxed);
        }
        Ok(guard)
    }
    fn session(&self) -> std::sync::MutexGuard<'_, Session> {
        self.session.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn progress(&self, app: &AppHandle, phase: &str, done: u64, total: u64, message: &str) {
        let mut ss = self.session();
        let step = match phase {
            "waiting" => Some(Phase::Waiting),
            "copying" => Some(Phase::Copying),
            "settings" => Some(Phase::Settings),
            "flushing" => Some(Phase::Flushing),
            "verifying" => Some(Phase::Verifying),
            "switching" => Some(Phase::Switching),
            _ => None,
        };
        if let (Some(link), Some(step)) = (&mut ss.link, step) {
            link.step(step, done, total)
        }
        let event = json!({
            "phase": phase, "done": done, "total": total, "message":message,
            "cancellable": step.is_some_and(Phase::cancellable),
            "requestId":ss.request,
            "nativeWindow":ss.link.as_ref().is_some_and(|l|l.connected)
        });
        // 独立窗口负责刷新计数。原窗口仅接收阶段变化和失联通知，可随时查询最新进度。
        let notify = event["nativeWindow"] != true
            || event["phase"] != ss.progress["phase"]
            || event["message"] != ss.progress["message"];
        ss.progress = event;
        let event = notify.then(|| ss.progress.clone());
        drop(ss);
        if let Some(event) = event {
            let _ = app.emit_to("main", "storage-progress", event);
        }
    }
}
impl AppRuntimeState {
    pub(crate) fn primary(&self) -> R<()> {
        if self.singleton_conflict.load(Ordering::SeqCst) {
            Err("请在主窗口中操作".into())
        } else {
            Ok(())
        }
    }
}

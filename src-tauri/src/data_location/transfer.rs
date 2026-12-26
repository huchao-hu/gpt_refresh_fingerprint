use super::*;
use sha2::{Digest, Sha256};
use std::time::Instant;

#[derive(Serialize, Deserialize)]
struct Entry {
    item: Item,
    identity: String,
    hash: String,
}
#[derive(Serialize, Deserialize, Default)]
struct Inventory {
    source: Vec<Entry>,
    destination: Vec<Entry>,
}
fn covers(files: &Inventory) -> R<()> {
    for original in &files.source {
        let key = (original.item.kind, &original.item.name);
        let pos = files
            .destination
            .binary_search_by(|f| (f.item.kind, &f.item.name).cmp(&key))
            .map_err(|_| "目标目录缺少已登记的文件")?;
        if !is_database(&original.item)
            && !(original.item.kind == 2 && original.item.name == Path::new(PREFS))
            && original.hash != files.destination[pos].hash
        {
            return Err("目标文件内容校验失败".into());
        }
    }
    Ok(())
}

#[cfg(windows)]
fn identity(f: &File) -> R<String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut i = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: 借用的文件句柄在此调用期间保持打开，输出结构由本线程独占。
    if unsafe { GetFileInformationByHandle(f.as_raw_handle(), i.as_mut_ptr()) } == 0 {
        return Err(io(std::io::Error::last_os_error()));
    }
    // SAFETY: GetFileInformationByHandle 成功后填充了输出结构。
    let i = unsafe { i.assume_init() };
    Ok(format!(
        "{}:{}:{}",
        i.dwVolumeSerialNumber, i.nFileIndexHigh, i.nFileIndexLow
    ))
}
#[cfg(not(windows))]
fn identity(f: &File) -> R<String> {
    use std::os::unix::fs::MetadataExt;
    let i = f.metadata().map_err(io)?;
    Ok(format!("{}:{}", i.dev(), i.ino()))
}

pub(super) fn directory_id(path: &Path) -> R<String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    }
    identity(&options.open(path).map_err(io)?)
}

fn read_file(
    file: &Path,
    mut out: Option<&mut File>,
    stop: &AtomicBool,
    mut advance: impl FnMut(u64),
) -> R<(String, String)> {
    clean_path(file)?;
    let mut input = File::open(file).map_err(io)?;
    let id = identity(&input)?;
    let mut buf = vec![0; 256 * 1024];
    let mut hash = Sha256::new();
    loop {
        check_stop(stop)?;
        let n = input.read(&mut buf).map_err(io)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        if let Some(w) = out.as_mut() {
            w.write_all(&buf[..n]).map_err(io)?;
        }
        advance(n as u64);
    }
    Ok((id, hex::encode(hash.finalize())))
}
pub(super) fn digest(path: &Path, stop: &AtomicBool) -> R<(String, String)> {
    read_file(path, None, stop, |_| {})
}

impl Transfer {
    fn stage(&self) -> PathBuf {
        self.to.root.join(format!(".aegis-stage-{}", self.to.id))
    }
    fn file(&self, home: &Home) -> PathBuf {
        home.fixed.join(format!("transfer-{}.json", self.to.id))
    }
    fn inventory(&self, home: &Home) -> R<Inventory> {
        if !safe_id(&self.to.id) {
            return Err("无效的迁移标识".into());
        }
        let p = self.file(home);
        if self.digest.is_empty() || digest(&p, &AtomicBool::new(false))?.1 != self.digest {
            return Err("迁移记录不完整，已保留原数据".into());
        }
        load(&p)
    }
}
fn is_database(i: &Item) -> bool {
    i.kind == 0 && i.name == Path::new(DB)
}
fn database_quiet(dir: &Path) -> R<()> {
    for s in ["-wal", "-journal"] {
        let p = dir.join(format!("{DB}{s}"));
        check_link(&p)?;
        if exists(&p)? && p.metadata().map_err(io)?.len() > 0 {
            return Err("旧邮箱库仍有未归并记录，已保留旧库".into());
        }
    }
    Ok(())
}
pub(super) fn budget(files: &[Item], extra: u64, source: &Paths) -> R<u64> {
    let bytes = files
        .iter()
        .fold(extra.saturating_add(2 * 1024 * 1024), |n, f| {
            n.saturating_add(f.size).saturating_add(4096)
        });
    Ok(bytes.saturating_add(wal_size(source)?))
}
pub(super) fn wal_size(paths: &Paths) -> R<u64> {
    let wal = paths.mail.join("mail.sqlite3-wal");
    check_link(&wal)?;
    match wal.metadata() {
        Ok(meta) => Ok(meta.len()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(io(e)),
    }
}
pub(super) fn available(p: &Path) -> R<u64> {
    fs2::available_space(p).map_err(io)
}
pub(super) fn put_file(
    src: &Path,
    dst: &Path,
    stop: &AtomicBool,
    progress: impl FnMut(u64),
) -> R<(String, String)> {
    clean_path(dst)?;
    fs::create_dir_all(dst.parent().ok_or("缺少目标目录")?).map_err(io)?;
    let mut out = File::create_new(dst).map_err(io)?;
    let result = read_file(src, Some(&mut out), stop, progress)?;
    out.sync_all().map_err(io)?;
    Ok(result)
}

pub(super) struct Job<'a> {
    pub storage: &'a Storage,
    pub mail: &'a crate::mail::Runtime,
    pub preview: Preview,
    pub values: Value,
    pub background: Value,
    pub watcher: bool,
}
impl Job<'_> {
    pub fn perform(&self, mut progress: impl FnMut(&str, u64, u64)) -> R<()> {
        let s = self.storage;
        let stop = &s.stop;
        let home = &s.home;
        let mut rec = home.record()?;
        if rec.active != s.root
            || rec.pending.is_some()
            || rec.cleanup.is_some()
            || rec.legacy_cleanup
        {
            return Err("请先完成上次迁移的核对与清理".into());
        }
        if let Some(from) = &s.root {
            home.check(from)?;
        }
        let pv = &self.preview;
        let target = home.target(&pv.pick, pv.sub, s.root.as_ref())?;
        if target != pv.path || directory_id(&pv.pick)? != pv.directory_id {
            return Err("目标位置已变化，请重新选择".into());
        }
        let files = enumerate(&s.paths, stop)?;
        // 在用户查看确认窗口时日志、收件进度仍可能更新。最终以排空写入后的清单为准。
        let mut extra = serde_json::to_vec(&self.values)
            .map_err(|_| "设置无效")?
            .len() as u64
            * 2;
        if let Some(temp) = &pv.uploads {
            for file in fs::read_dir(temp.path()).map_err(io)? {
                extra += file.map_err(io)?.metadata().map_err(io)?.len()
            }
        }
        let required = budget(&files, extra, &s.paths)?;
        if available(&pv.pick)? < required {
            return Err("目标磁盘空间不足，请释放空间后重试".into());
        }
        if pv.files.iter().any(|i| {
            i.kind == 0
                && files
                    .binary_search_by(|f| (f.kind, &f.name).cmp(&(i.kind, &i.name)))
                    .is_err()
        }) {
            return Err("原邮箱库或备份已变化，请重新检查".into());
        }
        let mut op = Transfer {
            from: s.root.clone(),
            to: Location {
                root: target,
                id: mail_core::id(),
            },
            ready: false,
            created: pv.sub,
            watcher: self.watcher,
            digest: String::new(),
        };
        rec.pending = Some(op.clone());
        home.save(&rec)?;
        let copy = (|| {
            if op.created {
                fs::create_dir(&op.to.root).map_err(io)?
            }
            clean_path(&op.to.root)?;
            if !empty(&op.to.root)? {
                return Err("目标目录已有其他文件".into());
            }
            let stage = op.stage();
            fs::create_dir(&stage).map_err(io)?;
            let dst = Paths::unified(&stage);
            store(&stage.join(".owner"), &op.to.id)?;
            for dir in dst.dirs() {
                fs::create_dir(dir).map_err(io)?
            }
            let mut total = files.iter().map(|v| v.size).sum::<u64>();
            let mut bytes = 0;
            let mut tick = Instant::now();
            let mut result = Inventory::default();
            let mut db = false;
            progress("copying", 0, total);
            for item in files {
                check_stop(stop)?;
                let src = s.paths.file(&item)?;
                let to = dst.file(&item)?;
                let mut item = item;
                let (identity, hash) = if is_database(&item) {
                    db = true;
                    let mut copied = 0;
                    self.mail.snapshot(&s.paths.mail, &to, stop, |done, size| {
                        copied = size;
                        if tick.elapsed() >= Duration::from_millis(100) {
                            progress("copying", bytes + done, total - item.size + size);
                            tick = Instant::now();
                        }
                    })?;
                    File::options()
                        .write(true)
                        .open(&to)
                        .map_err(io)?
                        .sync_all()
                        .map_err(io)?;
                    total = total - item.size + copied;
                    bytes += copied;
                    database_quiet(&s.paths.mail)?;
                    let m = src.metadata().map_err(io)?;
                    item.size = m.len();
                    item.modified = stamp(&m);
                    digest(&src, stop)?
                } else {
                    put_file(&src, &to, stop, |n| {
                        bytes += n;
                        if tick.elapsed() >= Duration::from_millis(100) {
                            progress("copying", bytes, total);
                            tick = Instant::now();
                        }
                    })?
                };
                result.source.push(Entry {
                    item,
                    identity,
                    hash,
                });
            }
            progress("copying", total, total);
            if s.root.is_none() {
                prefs::import(
                    &dst,
                    &self.values,
                    &self.background,
                    pv.uploads.as_ref(),
                    stop,
                )?
            } else {
                store(&dst.settings.join(PREFS), &self.values)?;
            }
            prefs::verify(&dst)?;
            let generated = enumerate(&dst, stop)?;
            progress("verifying", 0, generated.len() as u64);
            for (index, item) in generated.iter().enumerate() {
                let (identity, hash) = digest(&dst.file(item)?, stop)?;
                result.destination.push(Entry {
                    item: item.clone(),
                    identity,
                    hash,
                });
                if tick.elapsed() >= Duration::from_millis(100) {
                    progress("verifying", index as u64 + 1, generated.len() as u64);
                    tick = Instant::now()
                }
            }
            covers(&result)?;
            if enumerate(&s.paths, stop)?
                .iter()
                .ne(result.source.iter().map(|s| &s.item))
            {
                return Err("复制期间原目录内容发生变化，请重试".into());
            }
            store(&op.file(home), &result)?;
            op.digest = digest(&op.file(home), stop)?.1;
            store(
                &stage.join(MARK),
                &Marker {
                    version: 1,
                    id: op.to.id.clone(),
                    mail: db,
                    profiles: true,
                },
            )?;
            rec.pending = Some(op.clone());
            home.save(&rec)?;
            progress("verifying", generated.len() as u64, generated.len() as u64);
            check_stop(stop)?;
            if directory_id(&pv.pick)? != pv.directory_id
                || fs::read_dir(&op.to.root)
                    .map_err(io)?
                    .any(|entry| entry.map_or(true, |e| e.path() != stage))
            {
                return Err("迁移期间目标目录发生变化，已停止切换".into());
            }
            progress("switching", 0, 0);
            // 与取消命令共享进度状态锁，防止最后一条已被确认的取消请求被遗漏。
            check_stop(stop)?;
            for name in BUCKETS.into_iter().chain([MARK]) {
                let dest = op.to.root.join(name);
                clean_path(&dest)?;
                if exists(&dest)? {
                    return Err("目标位置已被占用，请重试".into());
                }
                fs::rename(stage.join(name), dest).map_err(io)?;
            }
            fs::remove_file(stage.join(".owner")).map_err(io)?;
            fs::remove_dir(stage).map_err(io)?;
            op.ready = true;
            rec.pending = Some(op.clone());
            home.save(&rec)
        })();
        if copy.is_err() {
            discard(home, &op);
            rec.pending = None;
            home.save(&rec)?;
        }
        copy
    }
}

fn unchanged(path: &Path, e: &Entry) -> bool {
    let Ok(m) = path.metadata() else { return false };
    m.is_file()
        && m.len() == e.item.size
        && digest(path, &AtomicBool::new(false))
            .is_ok_and(|(id, h)| id == e.identity && h == e.hash)
}
pub(super) fn verify_target(home: &Home, op: &Transfer) -> R<()> {
    let marker = home.check(&op.to)?;
    let dst = Paths::unified(&op.to.root);
    let inventory = op.inventory(home)?;
    covers(&inventory)?;
    for entry in &inventory.destination {
        if !unchanged(&dst.file(&entry.item)?, entry) {
            return Err("新目录文件缺失或内容已变化".into());
        }
    }
    for dir in dst.dirs() {
        tempfile::NamedTempFile::new_in(dir).map_err(io)?;
    }
    if marker.mail {
        let lock = lock_file(&dst.mail.join("writer.lock"))?;
        FileExt::try_lock_exclusive(&lock).map_err(|_| BUSY)?;
        mail_core::migration::verify(&dst.mail.join(DB), true)?;
    }
    prefs::verify(&dst)
}
pub(super) fn verify_original(home: &Home, op: &Transfer) -> R<()> {
    let paths = home.layout(op.from.as_ref());
    for e in op.inventory(home)?.source {
        if !unchanged(&paths.file(&e.item)?, &e) {
            return Err("迁移后原数据也发生了变化，已同时保留两个位置，请核对磁盘后重试".into());
        }
    }
    Ok(())
}
fn prune(path: &Path, boundary: &Path) {
    let mut parent = path.parent();
    while let Some(p) = parent {
        if p == boundary || !p.starts_with(boundary) || fs::remove_dir(p).is_err() {
            break;
        }
        parent = p.parent();
    }
}
pub(super) fn discard(home: &Home, op: &Transfer) {
    // 失败时只处理本次暂存区及已登记并能核对的目标文件。
    if home.check_root(&op.to.root).is_err() || !safe_id(&op.to.id) {
        return;
    }
    let stage = op.stage();
    let owned_stage = load::<String>(&stage.join(".owner")).is_ok_and(|v| v == op.to.id);
    let owned_target = load::<Marker>(&op.to.root.join(MARK)).is_ok_and(|m| m.id == op.to.id);
    if owned_stage {
        let temp = Paths::unified(&stage);
        if let Ok(files) = enumerate(&temp, &AtomicBool::new(false)) {
            for f in files {
                if let Ok(p) = temp.file(&f) {
                    if fs::remove_file(&p).is_ok() {
                        prune(&p, &stage)
                    }
                }
            }
            for d in temp.dirs() {
                let _ = fs::remove_dir(d);
            }
            let _ = fs::remove_file(stage.join(MARK));
            let _ = fs::remove_file(stage.join(".owner"));
            let _ = fs::remove_dir(&stage);
        }
    }
    if let Ok(list) = op.inventory(home) {
        let dst = Paths::unified(&op.to.root);
        for e in list.destination {
            if let Ok(p) = dst.file(&e.item) {
                if unchanged(&p, &e) && fs::remove_file(&p).is_ok() {
                    prune(&p, &op.to.root)
                }
            }
        }
        for dir in dst.dirs() {
            let _ = fs::remove_dir(dir);
        }
        let marker = op.to.root.join(MARK);
        if load::<Marker>(&marker).is_ok_and(|m| m.id == op.to.id) {
            let _ = fs::remove_file(marker);
        }
    }
    if op.created && (owned_stage || owned_target) && !stage.exists() {
        let _ = fs::remove_dir(&op.to.root);
    }
    let _ = fs::remove_file(op.file(home));
}
pub(super) fn cleanup(home: &Home, rec: &mut Record) -> R<usize> {
    let Some(op) = rec.cleanup.as_ref() else {
        return Ok(0);
    };
    if rec.active.as_ref() != Some(&op.to) || !op.ready {
        return Err("清理记录已失效".into());
    }
    home.check(&op.to)?;
    if let Some(from) = &op.from {
        home.check_root(&from.root)?;
        if overlap(&from.root, &op.to.root) || from.id == op.to.id {
            return Err("已跳过正在使用的数据目录".into());
        }
        let m: Marker = load(&from.root.join(MARK))?;
        if m.id != from.id {
            return Err("旧位置已被替换".into());
        }
    }
    let items = op.inventory(home)?;
    covers(&items)?;
    let old = home.layout(op.from.as_ref());
    let new = home.layout(Some(&op.to));
    let stop = AtomicBool::new(false);
    let mut remaining = 0;
    let mut changed = 0;
    for e in items.source {
        let p = old.file(&e.item)?;
        let mut delete = || -> R<()> {
            clean_path(&p)?;
            if !exists(&p)? {
                return Ok(());
            }
            // 清理可能因文件占用延至下一次启动。此时新库及档案可能已变更甚至丢失。
            let pos = items
                .destination
                .binary_search_by(|f| (f.item.kind, &f.item.name).cmp(&(e.item.kind, &e.item.name)))
                .map_err(|_| "目标清单缺失")?;
            let target = &items.destination[pos];
            if !unchanged(&new.file(&target.item)?, target) {
                changed += 1;
                return Ok(());
            }
            let _lock = if is_database(&e.item) {
                let f = lock_file(&old.mail.join("writer.lock"))?;
                FileExt::try_lock_exclusive(&f).map_err(|_| BUSY)?;
                database_quiet(&old.mail)?;
                Some(f)
            } else {
                None
            };
            let (id, h) = digest(&p, &stop)?;
            if id != e.identity || h != e.hash {
                changed += 1;
                return Ok(());
            }
            fs::remove_file(&p).map_err(io)?;
            if is_database(&e.item) {
                for suffix in ["-wal", "-journal", "-shm"] {
                    let extra = old.mail.join(format!("{DB}{suffix}"));
                    if check_link(&extra).is_ok()
                        && extra.metadata().is_ok_and(|m| m.is_file() && m.len() == 0)
                    {
                        let _ = fs::remove_file(extra);
                    }
                }
                drop(_lock);
                let lock = old.mail.join("writer.lock");
                if check_link(&lock).is_ok() && lock.metadata().is_ok_and(|m| m.len() == 0) {
                    let _ = fs::remove_file(lock);
                }
            }
            prune(&p, old.dirs()[e.item.kind]);
            Ok(())
        };
        if delete().is_err() {
            remaining += 1
        }
    }
    if remaining > 0 {
        return Err(format!("还有 {remaining} 个旧文件正在使用或已变更。"));
    }
    let file = op.file(home);
    let old_root = op.from.clone();
    rec.cleanup = None;
    home.save(rec)?;
    let _ = fs::remove_file(file);
    if changed > 0 {
        return Ok(changed);
    }
    if let Some(root) = old_root {
        let marker = root.root.join(MARK);
        if load::<Marker>(&marker).is_ok_and(|m| m.id == root.id) {
            let _ = fs::remove_file(marker);
            for dir in old.dirs() {
                let _ = fs::remove_dir(dir);
            }
        }
    }
    Ok(0)
}

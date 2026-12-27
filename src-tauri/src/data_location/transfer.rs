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
fn identity_and_len(f: &File) -> R<(String, u64)> {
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
    let id = format!(
        "{}:{}:{}",
        i.dwVolumeSerialNumber, i.nFileIndexHigh, i.nFileIndexLow
    );
    Ok((
        id,
        (u64::from(i.nFileSizeHigh) << 32) | u64::from(i.nFileSizeLow),
    ))
}
#[cfg(not(windows))]
fn identity_and_len(f: &File) -> R<(String, u64)> {
    use std::os::unix::fs::MetadataExt;
    let i = f.metadata().map_err(io)?;
    Ok((format!("{}:{}", i.dev(), i.ino()), i.len()))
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
    identity_and_len(&options.open(path).map_err(io)?).map(|(id, _)| id)
}

fn read_file(
    file: &Path,
    mut out: Option<&mut File>,
    stop: &AtomicBool,
    mut advance: impl FnMut(u64),
) -> R<(String, String)> {
    clean_path(file)?;
    let mut input = File::open(file).map_err(io)?;
    let (id, length) = identity_and_len(&input)?;
    // 档案和设置多为小文件，无需每次校验都申请 256 KiB。长度仅用于选择缓冲区，
    // 读取仍持续到 EOF，文件内容变化交由后面的清单核对。
    let size = length.clamp(4096, 128 * 1024);
    let mut buf = vec![0; size as usize];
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
pub(super) fn budget(bytes: u64, count: usize, extra: u64, source: &Paths) -> R<u64> {
    Ok(bytes
        .saturating_add(extra)
        .saturating_add(2 * 1024 * 1024)
        .saturating_add((count as u64).saturating_mul(4096))
        .saturating_add(wal_size(source)?))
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
pub(super) fn copy_file(
    src: &Path,
    dst: &Path,
    stop: &AtomicBool,
    progress: impl FnMut(u64),
    flush: &mut dyn FnMut(File) -> R<()>,
) -> R<(String, String)> {
    clean_path(dst)?;
    fs::create_dir_all(dst.parent().ok_or("缺少目标目录")?).map_err(io)?;
    let mut out = File::create_new(dst).map_err(io)?;
    let result = read_file(src, Some(&mut out), stop, progress)?;
    flush(out)?;
    Ok(result)
}

// 只并行等待普通文件落盘。读取、复制、散列和 SQLite 备份仍然串行。
// 每个工作线程至多在处理一个文件并排队一个句柄；不复制文件内容到队列。
fn with_flushes(count: usize, copy: impl FnOnce(&mut dyn FnMut(File) -> R<()>) -> R<()>) -> R<()> {
    if count < 8 {
        return copy(&mut |file| file.sync_all().map_err(io));
    }
    std::thread::scope(|scope| {
        let mut workers = Vec::with_capacity(3);
        for _ in 0..3 {
            let (send, recv) = std::sync::mpsc::sync_channel::<File>(1);
            let Ok(handle) = std::thread::Builder::new()
                .name("migration-flush".into())
                .spawn_scoped(scope, move || -> R<()> {
                    for file in recv {
                        file.sync_all().map_err(io)?;
                    }
                    Ok(())
                })
            else {
                break;
            };
            workers.push((send, handle));
        }
        let mut i = 0;
        let result = copy(&mut |file| {
            if workers.is_empty() {
                return file.sync_all().map_err(io);
            }
            let tx = &workers[i].0;
            i = (i + 1) % workers.len();
            tx.send(file).map_err(|_| "写入目标文件失败".into())
        });
        // 取消和出错也要等待所有句柄关闭，才允许验证、发布或清除暂存区。
        let mut synced = Ok(());
        for (sender, worker) in workers {
            drop(sender);
            let done = worker
                .join()
                .unwrap_or_else(|_| Err("数据写入线程异常".into()));
            synced = synced.and(done);
        }
        synced.and(result)
    })
}

#[cfg(all(test, windows))]
#[test]
fn flush_error_is_reported_before_the_stage_can_be_published() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("read-only-handle");
    fs::write(&path, b"test").unwrap();
    for count in [1, 32] {
        let result = with_flushes(count, |send| {
            for _ in 0..count {
                // Windows 禁止在只读句柄上执行 FlushFileBuffers。
                send(File::open(&path).unwrap())?;
            }
            Ok(())
        });
        assert!(result.is_err());
    }
}

pub(super) struct Job<'a> {
    pub storage: &'a Storage,
    pub mail: &'a crate::mail::Runtime,
    pub preview: Preview,
    pub values: Value,
    pub background: Value,
    pub watcher: bool,
}
impl Transfer {
    fn prepare_stage(&self) -> R<Paths> {
        if self.created {
            fs::create_dir(&self.to.root).map_err(io)?
        }
        clean_path(&self.to.root)?;
        if !empty(&self.to.root)? {
            return Err("目标目录已有其他文件".into());
        }
        let stage = self.stage();
        fs::create_dir(&stage).map_err(io)?;
        let dst = Paths::unified(&stage);
        store(&stage.join(".owner"), &self.to.id)?;
        for dir in dst.dirs() {
            fs::create_dir(dir).map_err(io)?
        }
        Ok(dst)
    }

    fn publish(&self, stage: &Path) -> R<()> {
        for name in BUCKETS.into_iter().chain([MARK]) {
            let dest = self.to.root.join(name);
            clean_path(&dest)?;
            if exists(&dest)? {
                return Err("目标位置已被占用，请重试".into());
            }
            fs::rename(stage.join(name), dest).map_err(io)?;
        }
        fs::remove_file(stage.join(".owner")).map_err(io)?;
        fs::remove_dir(stage).map_err(io)
    }
}

impl Inventory {
    // 在发布前重新读取目标，复核源文件没有变化，并持久化清单。
    fn verify_and_save(
        mut self,
        source: &Paths,
        dst: &Paths,
        manifest: &Path,
        stop: &AtomicBool,
        progress: &mut impl FnMut(&str, u64, u64),
    ) -> R<(String, u64)> {
        let mut tick = Instant::now();
        let generated = enumerate(dst, stop)?;
        let count = generated.len() as u64;
        self.destination.reserve_exact(generated.len());
        progress("verifying", 0, count);
        for (index, item) in generated.into_iter().enumerate() {
            let (identity, hash) = digest(&dst.file(&item)?, stop)?;
            self.destination.push(Entry {
                item,
                identity,
                hash,
            });
            if tick.elapsed() >= Duration::from_millis(100) {
                progress("verifying", index as u64 + 1, count);
                tick = Instant::now()
            }
        }
        covers(&self)?;
        if enumerate(source, stop)?
            .iter()
            .ne(self.source.iter().map(|s| &s.item))
        {
            return Err("复制期间原目录内容发生变化，请重试".into());
        }
        // 大清单直接分块写到临时文件，避免再构造一份与清单等大的 JSON 字节数组。
        atomic_write(manifest, |file| {
            let mut writer = std::io::BufWriter::new(file);
            serde_json::to_writer(&mut writer, &self).map_err(|_| "无法保存迁移清单")?;
            writer.flush().map_err(io)
        })?;
        drop(self);
        Ok((digest(manifest, stop)?.1, count))
    }
}

impl Job<'_> {
    pub fn perform(self, mut progress: impl FnMut(&str, u64, u64)) -> R<()> {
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
        if s.root.is_none() {
            extra = extra.saturating_add(prefs::background_bytes(
                &self.background,
                pv.uploads.as_ref(),
            )?);
        }
        let total = files.iter().fold(0u64, |n, f| n.saturating_add(f.size));
        let required = budget(total, files.len(), extra, &s.paths)?;
        if available(&pv.pick)? < required {
            return Err("目标磁盘空间不足，请释放空间后重试".into());
        }
        if pv.scan.mail.iter().any(|name| {
            files
                .binary_search_by(|f| (f.kind, &f.name).cmp(&(0, name)))
                .is_err()
        }) {
            return Err("原邮箱库或备份已变化，请重新检查".into());
        }
        let mut op = Transfer {
            from: s.root.clone(),
            to: Location {
                root: target,
                // 预览标识由后端生成且只能消费一次，跨进程重启后用它核对同一份副本。
                id: pv.id.clone(),
            },
            ready: false,
            created: pv.sub,
            watcher: self.watcher,
            digest: String::new(),
        };
        rec.pending = Some(op.clone());
        home.save(&rec)?;
        let copy = (|| {
            let dst = op.prepare_stage()?;
            let stage = op.stage();
            let inventory = self.copy_files(files, total, &dst, &mut progress)?;
            let has_mail = inventory.source.iter().any(|e| is_database(&e.item));
            let (hash, count) =
                inventory.verify_and_save(&s.paths, &dst, &op.file(home), stop, &mut progress)?;
            op.digest = hash;
            store(
                &stage.join(MARK),
                &Marker {
                    version: 1,
                    id: op.to.id.clone(),
                    mail: has_mail,
                    profiles: true,
                },
            )?;
            rec.pending = Some(op.clone());
            home.save(&rec)?;
            progress("verifying", count, count);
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
            op.publish(&stage)?;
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

    fn copy_files(
        &self,
        files: Vec<Item>,
        mut total: u64,
        dst: &Paths,
        progress: &mut impl FnMut(&str, u64, u64),
    ) -> R<Inventory> {
        let s = self.storage;
        let stop = &s.stop;
        let mut bytes = 0;
        let mut tick = Instant::now();
        let mut result = Inventory {
            source: Vec::with_capacity(files.len()),
            destination: Vec::new(),
        };
        progress("copying", 0, total);
        let first_move = s.root.is_none();
        // 首次迁移还会生成偏好、图库及它们的旧版备份，复用同一批落盘线程。
        with_flushes(files.len() + if first_move { 4 } else { 0 }, |flush| {
            for item in files {
                check_stop(stop)?;
                let src = s.paths.file(&item)?;
                let to = dst.file(&item)?;
                let mut item = item;
                let (identity, hash) = if is_database(&item) {
                    let mut copied = 0;
                    // mail_core::migration::snapshot 在完成数据库校验后已对目标执行
                    // sync_all，后续只归并源库 WAL。此处无需重开并再次刷写同一文件。
                    self.mail.snapshot(&s.paths.mail, &to, stop, |done, size| {
                        copied = size;
                        if tick.elapsed() >= Duration::from_millis(100) {
                            progress("copying", bytes + done, total - item.size + size);
                            tick = Instant::now();
                        }
                    })?;
                    total = total - item.size + copied;
                    bytes += copied;
                    database_quiet(&s.paths.mail)?;
                    let m = src.metadata().map_err(io)?;
                    item.size = m.len();
                    item.modified = stamp(&m);
                    digest(&src, stop)?
                } else {
                    copy_file(
                        &src,
                        &to,
                        stop,
                        |n| {
                            bytes += n;
                            if tick.elapsed() >= Duration::from_millis(100) {
                                progress("copying", bytes, total);
                                tick = Instant::now();
                            }
                        },
                        flush,
                    )?
                };
                result.source.push(Entry {
                    item,
                    identity,
                    hash,
                });
            }
            check_stop(stop)?;
            progress("settings", total, total);
            if first_move {
                prefs::import(
                    dst,
                    &self.values,
                    &self.background,
                    self.preview.uploads.as_ref(),
                    stop,
                    flush,
                )?;
            }
            Ok(())
        })?;
        check_stop(stop)?;
        if !first_move {
            store(&dst.settings.join(PREFS), &self.values)?;
        }
        prefs::verify(dst)?;
        Ok(result)
    }
}

fn unchanged(path: &Path, e: &Entry) -> bool {
    let Ok(m) = path.metadata() else { return false };
    m.is_file()
        && m.len() == e.item.size
        && digest(path, &AtomicBool::new(false))
            .is_ok_and(|(id, h)| id == e.identity && h == e.hash)
}
pub(super) fn verify_target(
    home: &Home,
    op: &Transfer,
    mut progress: impl FnMut(u64, u64),
) -> R<()> {
    let marker = home.check(&op.to)?;
    let dst = Paths::unified(&op.to.root);
    let inventory = op.inventory(home)?;
    covers(&inventory)?;
    let total = inventory.destination.len() as u64;
    let mut tick = Instant::now();
    progress(0, total);
    for (index, entry) in inventory.destination.iter().enumerate() {
        if !unchanged(&dst.file(&entry.item)?, entry) {
            return Err("新目录文件缺失或内容已变化".into());
        }
        if tick.elapsed() >= Duration::from_millis(100) {
            progress(index as u64 + 1, total);
            tick = Instant::now();
        }
    }
    drop(inventory);
    progress(total, total);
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
    cleanup_progress(home, rec, |_, _| {})
}
pub(super) fn cleanup_progress(
    home: &Home,
    rec: &mut Record,
    mut progress: impl FnMut(u64, u64),
) -> R<usize> {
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
    let total = items.source.len() as u64;
    let mut tick = Instant::now();
    progress(0, total);
    for (index, e) in items.source.into_iter().enumerate() {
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
        if tick.elapsed() >= Duration::from_millis(100) || index as u64 + 1 == total {
            progress(index as u64 + 1, total);
            tick = Instant::now();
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

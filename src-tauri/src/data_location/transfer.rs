use super::flush::with_flushes;
use super::*;
use sha2::{Digest, Sha256};
use std::time::Instant;

mod archives;
mod bulk;
mod copier;
mod empty_dirs;
mod manifest;
mod removal;
pub(super) use archives::verify_resuming;
pub(super) use bulk::lower_priority;

// 清单仍写入与旧版兼容的十六进制字符串。在内存中每份摘要固定 32 字节。
type FileHash = [u8; 32];
mod hash_text {
    use super::*;
    pub fn serialize<S: serde::Serializer>(
        hash: &FileHash,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut output = [0; 64];
        hex::encode_to_slice(hash, &mut output).map_err(serde::ser::Error::custom)?;
        serializer.serialize_str(std::str::from_utf8(&output).map_err(serde::ser::Error::custom)?)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<FileHash, D::Error> {
        let value = String::deserialize(deserializer)?;
        let mut bytes = [0; 32];
        hex::decode_to_slice(value, &mut bytes).map_err(serde::de::Error::custom)?;
        Ok(bytes)
    }
}

#[derive(Serialize, Deserialize)]
struct Entry {
    item: Item,
    identity: Box<str>,
    #[serde(with = "hash_text")]
    hash: FileHash,
}
impl Entry {
    fn new(item: Item, identity: String, hash: FileHash) -> Self {
        Self {
            item,
            identity: identity.into_boxed_str(),
            hash,
        }
    }
}
#[derive(Serialize, Deserialize, Default)]
struct Inventory {
    #[serde(deserialize_with = "manifest::entries")]
    source: Vec<Entry>,
    #[serde(deserialize_with = "manifest::entries")]
    destination: Vec<Entry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    archives: Vec<archives::Group>,
    #[serde(skip)]
    written: Vec<Box<str>>,
}

// 只允许档案内容走批量路径。账号元数据、安装标识、数据库、备份、配置均在前台确认。
fn profile_file(item: &Item) -> bool {
    if item.kind != 1 {
        return false;
    }
    let Ok(path) = item.name.strip_prefix("account_profiles") else {
        return false;
    };
    let mut parts = path.strip_prefix("_retired").unwrap_or(path).iter();
    parts.next().is_some()
        && parts.next().is_some_and(|s| s == "web_Codex")
        && parts.next().is_some()
}

const BULK_MIN: usize = 128;
fn covers(files: &Inventory) -> R<()> {
    let mut targets = files.destination.iter();
    for original in &files.source {
        let target = matching(&mut targets, original)?;
        if !is_database(&original.item)
            && !(original.item.kind == 2 && original.item.name.as_ref() == Path::new(PREFS))
            && original.hash != target.hash
        {
            return Err("目标文件内容校验失败".into());
        }
    }
    Ok(())
}

// 两份清单均按类别和路径排序，目标可能多出首次迁移时生成的偏好文件。
fn matching<T: std::borrow::Borrow<Entry>>(
    targets: &mut impl Iterator<Item = T>,
    original: &Entry,
) -> R<T> {
    targets
        .find(|t| {
            let item = &t.borrow().item;
            item.kind == original.item.kind && item.name == original.item.name
        })
        .ok_or_else(|| "目标目录缺少已登记的文件".into())
}

fn check_sources(paths: &Paths, entries: &[Entry], stop: &AtomicBool) -> R<()> {
    // 目录枚举顺序不固定。逐项核对，记录每个文件是否已出现，无需再分配一份路径清单。
    let mut seen = vec![false; entries.len()];
    let mut valid = true;
    let mut next = 0;
    visit_files(paths, stop, |item| {
        if entries.get(next).is_some_and(|e| e.item == item) && !seen[next] {
            seen[next] = true;
            next += 1;
            return;
        }
        let key = (item.kind, &item.name);
        let found = entries.binary_search_by(|e| (e.item.kind, &e.item.name).cmp(&key));
        if let Ok(i) = found {
            valid &= entries[i].item == item && !seen[i];
            seen[i] = true;
            next = i + 1;
        } else {
            valid = false;
        }
    })?;
    if valid && seen.into_iter().all(|v| v) {
        Ok(())
    } else {
        Err("复制期间原目录内容发生变化，请重试".into())
    }
}

// 清理时从同一份句柄信息核对文件类型、身份、长度和时间，避免重复查询元数据。
struct FileInfo {
    identity: String,
    len: u64,
    modified: u128,
    regular: bool,
}

fn identity_and_len(f: &File) -> R<(String, u64)> {
    let info = file_info(f)?;
    Ok((info.identity, info.len))
}

#[cfg(windows)]
fn file_info(f: &File) -> R<FileInfo> {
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
    let info = unsafe { i.assume_init() };
    Ok(windows_file_info(&info))
}

#[cfg(windows)]
fn windows_file_info(
    i: &windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION,
) -> FileInfo {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    };
    // FILETIME 从 1601 年开始按 100ns 计，与清单的 stamp 一样将 Unix 纪元之前的值记为零。
    const UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
    let time = i.ftLastWriteTime;
    let ticks = (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    FileInfo {
        identity: format!(
            "{}:{}:{}",
            i.dwVolumeSerialNumber, i.nFileIndexHigh, i.nFileIndexLow
        ),
        len: (u64::from(i.nFileSizeHigh) << 32) | u64::from(i.nFileSizeLow),
        modified: u128::from(ticks.saturating_sub(UNIX_EPOCH_TICKS)) * 100,
        regular: i.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
            == 0,
    }
}

#[cfg(not(windows))]
fn file_info(f: &File) -> R<FileInfo> {
    use std::os::unix::fs::MetadataExt;
    let i = f.metadata().map_err(io)?;
    Ok(FileInfo {
        identity: format!("{}:{}", i.dev(), i.ino()),
        len: i.len(),
        modified: stamp(&i),
        regular: i.is_file(),
    })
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

const STREAM_BYTES: usize = 128 * 1024;

#[derive(Default)]
struct Reader {
    buf: Vec<u8>,
    verify_buffer: usize,
    // 近期需要再次核对时，让系统按可用内存管理文件缓存，无需在进程中保留文件内容。
    reuse_cache: bool,
}

fn open_input(path: &Path, reuse_cache: bool) -> R<Option<(File, FileInfo)>> {
    open_for_check(path, reuse_cache, false)
}

// 普通磁盘路径逐级检查父目录，叶文件在同一打开句柄上验证，避免额外查询一次属性。
fn open_for_check(path: &Path, _reuse_cache: bool, sync: bool) -> R<Option<(File, FileInfo)>> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(sync);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_SEQUENTIAL_SCAN,
        };
        clean_path(path.parent().ok_or("缺少文件目录")?)?;
        // 流式摘要始终从头读到 EOF，提示系统预读并尽早回收已读缓存。
        let scan = if _reuse_cache {
            0
        } else {
            FILE_FLAG_SEQUENTIAL_SCAN
        };
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | scan);
    }
    #[cfg(not(windows))]
    clean_path(path)?;
    let file = match opts.open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io(e)),
    };
    let info = file_info(&file)?;
    if !info.regular {
        return Err("迁移文件已被替换或指向链接".into());
    }
    Ok(Some((file, info)))
}

impl Reader {
    fn read(
        &mut self,
        path: &Path,
        out: Option<&mut File>,
        stop: &AtomicBool,
        advance: impl FnMut(u64),
    ) -> R<(String, FileHash)> {
        check_stop(stop)?;
        let (mut input, info) = open_input(path, self.reuse_cache)?.ok_or("迁移文件不存在")?;
        let hash = self.stream(&mut input, info.len, out, stop, advance)?;
        Ok((info.identity, hash))
    }

    fn stream(
        &mut self,
        input: &mut File,
        length: u64,
        mut out: Option<&mut File>,
        stop: &AtomicBool,
        mut advance: impl FnMut(u64),
    ) -> R<FileHash> {
        // 只在首次遇到更大的文件时扩容。读取到 EOF，不能因预览大小过时而截断文件。
        let limit = if out.is_some() {
            STREAM_BYTES
        } else if length >= bulk::LARGE {
            self.verify_buffer.max(32 * 1024)
        } else {
            16 * 1024
        };
        let size = length.clamp(4096, limit as u64) as usize;
        if self.buf.len() < size {
            self.buf.resize(size.next_power_of_two(), 0);
        }
        let mut hash = Sha256::new();
        loop {
            check_stop(stop)?;
            let n = input.read(&mut self.buf[..size]).map_err(io)?;
            if n == 0 {
                break;
            }
            let data = &self.buf[..n];
            hash.update(data);
            if let Some(w) = out.as_mut() {
                w.write_all(data).map_err(io)?;
            }
            advance(n as u64);
        }
        Ok(hash.finalize().into())
    }

    fn digest(&mut self, path: &Path, stop: &AtomicBool) -> R<(String, FileHash)> {
        self.read(path, None, stop, |_| {})
    }
}

pub(super) fn digest(path: &Path, stop: &AtomicBool) -> R<(String, FileHash)> {
    Reader::default().digest(path, stop)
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
        manifest::read(&self.file(home), &self.digest)
    }
}
fn is_database(i: &Item) -> bool {
    i.kind == 0 && i.name.as_ref() == Path::new(DB)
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
) -> R<(String, FileHash)> {
    let mut out = copier::Output::default().create(dst)?;
    let result = Reader::default().read(src, Some(&mut out), stop, progress)?;
    flush(out)?;
    Ok(result)
}
#[cfg(all(test, windows))]
#[test]
fn flush_error_is_reported_before_the_stage_can_be_published() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("read-only-handle");
    fs::write(&path, b"test").unwrap();
    for count in [1, 32] {
        let result = with_flushes(count, true, &AtomicBool::new(false), |send| {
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
    pub account_transition: Option<AccountTransition>,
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
    // 普通档案记录期望摘要和写入句柄身份。新进程启用前仍须从目标逐字节读回校验。
    fn verify_and_save(
        mut self,
        source: &Paths,
        dst: &Paths,
        manifest: &Path,
        stop: &AtomicBool,
        progress: &mut impl FnMut(&str, u64, u64),
    ) -> R<(String, u64)> {
        let mut tick = Instant::now();
        let generated = enumerate_sized(dst, stop, self.source.len().saturating_add(4))?;
        #[cfg(test)]
        if std::env::var_os("AEGIS_BENCH_SAMPLE").is_some() {
            eprintln!(
                "target_enumeration_ms={:.3}",
                tick.elapsed().as_secs_f64() * 1000.0
            );
        }
        let count = generated.len() as u64;
        self.destination.reserve_exact(generated.len());
        progress("verifying", 0, count);
        let mut reader = Reader::default();
        let bulk = !self.written.is_empty();
        let mut written = std::mem::take(&mut self.written).into_iter();
        let mut expected = self.source.iter().filter(|e| profile_file(&e.item));
        for (index, item) in generated.into_iter().enumerate() {
            check_stop(stop)?;
            if bulk && profile_file(&item) {
                let origin = expected
                    .next()
                    .filter(|e| e.item.name == item.name && e.item.size == item.size)
                    .ok_or("迁移期间档案列表发生变化")?;
                let identity = written.next().ok_or("缺少已写入档案的标识")?;
                self.destination.push(Entry {
                    item,
                    identity,
                    hash: origin.hash,
                });
            } else {
                let (identity, hash) = reader.digest(&dst.file(&item)?, stop)?;
                self.destination.push(Entry::new(item, identity, hash));
            }
            if tick.elapsed() >= Duration::from_millis(100) {
                progress("verifying", index as u64 + 1, count);
                tick = Instant::now()
            }
        }
        if written.len() != 0 {
            return Err("目标目录缺少已写入的档案".into());
        }
        drop(written);
        if bulk {
            self.archives = archives::groups(dst, &self.destination)?;
        }
        covers(&self)?;
        check_sources(source, &self.source, stop)?;
        // 大清单直接分块写到临时文件，避免再构造一份与清单等大的 JSON 字节数组。
        atomic_write(manifest, |file| {
            let mut writer = std::io::BufWriter::new(file);
            serde_json::to_writer(&mut writer, &self).map_err(|_| "无法保存迁移清单")?;
            writer.flush().map_err(io)
        })?;
        drop(self);
        Ok((hex::encode(digest(manifest, stop)?.1), count))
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
        let files = enumerate_sized(&s.paths, stop, pv.scan.count)?;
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
                .binary_search_by(|f| (f.kind, f.name.as_ref()).cmp(&(0, name.as_path())))
                .is_err()
        }) {
            return Err("原邮箱库或备份已变化，请重新检查".into());
        }
        let mut op = Transfer {
            from: s.root.clone(),
            to: Location {
                root: target,
                owned: pv.sub,
                // 预览标识由后端生成且只能消费一次，跨进程重启后用它核对同一份副本。
                id: pv.id.clone(),
            },
            ready: false,
            created: pv.sub,
            watcher: self.watcher,
            account_transition: self
                .account_transition
                .as_ref()
                .and_then(|event| prefs::pending_transition(&self.values, event)),
            digest: String::new(),
            archived: Vec::new(),
            background: files
                .iter()
                .filter(|i| profile_file(i))
                .take(BULK_MIN)
                .count()
                == BULK_MIN,
        };
        rec.pending = Some(op.clone());
        home.save(&rec)?;
        let copy = (|| {
            let dst = op.prepare_stage()?;
            let stage = op.stage();
            let inventory = self.copy_files(files, total, &dst, op.background, &mut progress)?;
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
        total: u64,
        dst: &Paths,
        background: bool,
        progress: &mut impl FnMut(&str, u64, u64),
    ) -> R<Inventory> {
        let s = self.storage;
        let stop = &s.stop;
        let first_move = s.root.is_none();
        let mut source = Vec::with_capacity(files.len());
        let mut meter = copier::Progress::new(total, progress);
        #[cfg(test)]
        let started = Instant::now();
        // 备份文件可能排在数据库之前。先确认此前的写入，活动库始终独占快照流程。
        let critical = if background {
            files.iter().filter(|i| !profile_file(i)).count()
        } else {
            files.len()
        };
        let layout = if background {
            drive::layout(&s.paths.profiles, &dst.profiles)
        } else {
            drive::Layout::Unknown
        };
        let grouped = critical >= 8
            && match layout {
                drive::Layout::SharedHdd | drive::Layout::SeparateHdd => true,
                drive::Layout::Solid | drive::Layout::HddToSolid => false,
                drive::Layout::Unknown => drive::seek_penalty(&dst.profiles),
            };
        let database = files.iter().position(is_database);
        let mut files = files.into_iter();
        let mut copier = copier::Copier::new(&s.paths, dst, stop);
        if background {
            copier.layout = layout;
            copier.written = Some(Vec::with_capacity(files.len() - critical));
        }
        let mut written = Vec::new();
        if let Some(index) = database {
            with_flushes(index, grouped, stop, |flush| {
                copier.copy(files.by_ref().take(index), &mut source, &mut meter, flush)
            })?;
            let item = files
                .next()
                .filter(is_database)
                .ok_or("缺少待迁移的邮箱数据库")?;
            source.push(self.copy_database(item, dst, &mut meter)?);
        }
        with_flushes(
            critical - source.len() + if first_move { 4 } else { 0 },
            grouped,
            stop,
            |flush| {
                copier.copy(files, &mut source, &mut meter, flush)?;
                written = copier.written.take().unwrap_or_default();
                drop(copier);
                check_stop(stop)?;
                meter.phase("settings");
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
                check_stop(stop)?;
                meter.phase("flushing");
                Ok(())
            },
        )?;
        #[cfg(test)]
        if std::env::var_os("AEGIS_BENCH_SAMPLE").is_some() {
            eprintln!(
                "copy_through_flush_ms={:.3}",
                started.elapsed().as_secs_f64() * 1000.0
            );
        }
        check_stop(stop)?;
        if !first_move {
            store(&dst.settings.join(PREFS), &self.values)?;
        }
        prefs::verify(dst)?;
        Ok(Inventory {
            source,
            destination: Vec::new(),
            archives: Vec::new(),
            written,
        })
    }

    fn copy_database(
        &self,
        mut item: Item,
        dst: &Paths,
        meter: &mut copier::Progress<'_>,
    ) -> R<Entry> {
        let s = self.storage;
        let src = s.paths.file(&item)?;
        let to = dst.file(&item)?;
        let mut copied = 0;
        // 快照内部已完成目标落盘，源库 WAL 归并后再记录源文件身份、大小和摘要。
        self.mail
            .snapshot(&s.paths.mail, &to, &s.stop, |done, size| {
                copied = size;
                meter.snapshot(done, item.size, size);
            })?;
        meter.finish_snapshot(item.size, copied);
        database_quiet(&s.paths.mail)?;
        let m = src.metadata().map_err(io)?;
        item.size = m.len();
        item.modified = stamp(&m);
        let (identity, hash) = digest(&src, &s.stop)?;
        Ok(Entry::new(item, identity, hash))
    }
}
fn unchanged(path: &Path, e: &Entry, reader: &mut Reader) -> bool {
    compare_file(path, e, reader, &AtomicBool::new(false)).unwrap_or(false)
}

// 内容已变化应保留旧件；共享冲突、临时断开等读取错误需保留任务，以便下次重试。
fn compare_file(path: &Path, e: &Entry, reader: &mut Reader, stop: &AtomicBool) -> R<bool> {
    let Some((mut file, info)) = open_input(path, reader.reuse_cache)? else {
        return Ok(false);
    };
    if info.len != e.item.size || info.identity != *e.identity {
        return Ok(false);
    }
    Ok(reader.stream(&mut file, info.len, None, stop, |_| {})? == e.hash)
}
pub(super) fn verify_target(
    home: &Home,
    op: &Transfer,
    mut progress: impl FnMut(u64, u64),
) -> R<()> {
    #[cfg(test)]
    let started = Instant::now();
    let marker = home.check(&op.to)?;
    let dst = Paths::unified(&op.to.root);
    let inventory = op.inventory(home)?;
    covers(&inventory)?;
    drop(inventory.source);
    #[cfg(test)]
    let loaded = started.elapsed();
    let total = inventory.destination.len() as u64;
    let mut tick = Instant::now();
    let mut done = 0;
    progress(0, total);
    let verify = |reader: &mut Reader, entry: &Entry| -> R<()> {
        // 首次读回复用 64 KiB 缓冲。后台确认线程更多，仍保留其 32 KiB 上限。
        reader.verify_buffer = 64 * 1024;
        reader.reuse_cache = total <= bulk::WINDOW as u64;
        if !unchanged(&dst.file(&entry.item)?, entry, reader) {
            return Err("新目录文件缺失或内容已变化".into());
        }
        Ok(())
    };
    let mut on_verified = |_: &Entry| {
        done += 1;
        if tick.elapsed() >= Duration::from_millis(100) {
            progress(done, total);
            tick = Instant::now();
        }
    };
    if op.background {
        let layout = drive::layout(&home.layout(op.from.as_ref()).profiles, &dst.profiles);
        bulk::with_workers(layout.verifiers(), false, verify, |pool| {
            for window in inventory.destination.chunks(bulk::WINDOW) {
                pool.run(window, &mut on_verified)?;
            }
            Ok(())
        })?;
    } else {
        let mut reader = Reader::default();
        for entry in &inventory.destination {
            verify(&mut reader, entry)?;
            on_verified(entry);
        }
    }
    drop(inventory.destination);
    #[cfg(test)]
    let checked = started.elapsed();
    progress(total, total);
    for dir in dst.dirs() {
        tempfile::NamedTempFile::new_in(dir).map_err(io)?;
    }
    #[cfg(test)]
    let writable = started.elapsed();
    if marker.mail {
        let lock = lock_file(&dst.mail.join("writer.lock"))?;
        FileExt::try_lock_exclusive(&lock).map_err(|_| BUSY)?;
        mail_core::migration::verify(&dst.mail.join(DB), true)?;
    }
    prefs::verify(&dst)?;
    #[cfg(test)]
    if std::env::var_os("AEGIS_BENCH_SAMPLE").is_some() {
        eprintln!(
            "load_ns={} readback_ns={} writable_ns={} db_prefs_ns={}",
            loaded.as_nanos(),
            (checked - loaded).as_nanos(),
            (writable - checked).as_nanos(),
            (started.elapsed() - writable).as_nanos()
        );
    }
    Ok(())
}
pub(super) fn verify_original(home: &Home, op: &Transfer) -> R<()> {
    let mut reader = Reader::default();
    let paths = home.layout(op.from.as_ref());
    for e in op.inventory(home)?.source {
        if !unchanged(&paths.file(&e.item)?, &e, &mut reader) {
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
    let mut reader = Reader::default();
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
                if unchanged(&p, &e, &mut reader) && fs::remove_file(&p).is_ok() {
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
    progress: impl FnMut(u64, u64),
) -> R<usize> {
    cleanup_running(home, rec, progress, None)
}

pub(super) fn cleanup_running(
    home: &Home,
    rec: &mut Record,
    mut progress: impl FnMut(u64, u64),
    live: Option<&AppRuntimeState>,
) -> R<usize> {
    let Some(op) = rec.cleanup.clone() else {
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
    #[cfg(test)]
    let started = Instant::now();
    let items = op.inventory(home)?;
    covers(&items)?;
    let old = home.layout(op.from.as_ref());
    let new = home.layout(Some(&op.to));
    let total = items.source.len() as u64;
    progress(0, total);
    #[cfg(test)]
    let loaded = started.elapsed();
    let layout = if op.background {
        drive::layout(&old.profiles, &new.profiles)
    } else {
        drive::Layout::Unknown
    };
    let mut pressure = bulk::Pressure::new(live.map(|s| &s.storage.cleanup_activity));
    let keep = archives::confirm(home, rec, &items, &new, live, layout, &mut pressure)?;
    #[cfg(test)]
    let confirmed = started.elapsed();
    let cleaner = removal::Cleanup {
        old: &old,
        new: &new,
        keep: &keep,
        live,
        solid_target: layout.solid_target(),
    };
    let workers = if op.background { layout.removals() } else { 0 };
    let mut changed = cleaner.run(items, workers, &mut pressure, progress)?;
    #[cfg(test)]
    if op.background && std::env::var_os("AEGIS_BENCH_SAMPLE").is_some() {
        println!(
            "manifest_ns={} confirm_ns={} remove_ns={}",
            loaded.as_nanos(),
            (confirmed - loaded).as_nanos(),
            (started.elapsed() - confirmed).as_nanos()
        );
    }
    let file = op.file(home);
    let old_root = op.from.clone();
    // 首次启动还会单独提交旧版设置清理结果。只在提交时锁住并重新读取记录。
    let gate = live
        .map(|s| s.storage.gate.read().map_err(|_| BUSY))
        .transpose()?;
    let commit = live.map(|s| s.storage.lock_record()).transpose()?;
    if live.is_some() {
        home.check(&op.to)?;
        if let Some(original) = &old_root {
            home.check_root(&original.root)?;
            let old_marker: Marker = load(&original.root.join(MARK))?;
            if old_marker.id != original.id {
                return Err("原目录已变化，后台清理未完成".into());
            }
        }
        let current = home.record()?;
        if current.active != rec.active
            || current.pending.is_some()
            || !current.cleanup.as_ref().is_some_and(|task| {
                task.to == op.to && task.from == op.from && task.digest == op.digest
            })
        {
            return Err("后台清理记录已变化".into());
        }
        rec.legacy_cleanup = current.legacy_cleanup;
    }
    rec.cleanup = None;
    let kept = changed.count;
    // 提交清单后才允许删除旧位置标记。收尾过程中断时不能误报已清理完毕。
    changed.directory = kept == 0 && old_root.is_some();
    rec.last_cleanup = Some(changed);
    home.save(rec)?;
    let _ = fs::remove_file(file);
    if kept > 0 {
        return Ok(kept);
    }
    drop(commit);
    drop(gate);
    if let Some(root) = old_root {
        let owned = root.owned
            && root
                .root
                .file_name()
                .is_some_and(|name| name == "AegisData");
        if empty_dirs::finish(&old, &root, owned) {
            // 仅更新展示结果，不能再用旧清单重放删除。
            let _gate = live
                .map(|s| s.storage.gate.read().map_err(|_| BUSY))
                .transpose()?;
            let _commit = live.map(|s| s.storage.lock_record()).transpose()?;
            let mut current = home.record()?;
            if current.active == rec.active
                && current.cleanup.is_none()
                && current.pending.is_none()
            {
                current.last_cleanup = Some(Retained::default());
                home.save(&current)?;
                *rec = current;
            }
        }
    }
    Ok(0)
}

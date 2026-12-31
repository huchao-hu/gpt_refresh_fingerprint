use super::*;
use std::collections::HashSet;

#[cfg(test)]
mod update_tests;
mod updates;

pub(super) struct Cleanup<'a> {
    pub old: &'a Paths,
    pub new: &'a Paths,
    pub keep: &'a HashSet<PathBuf>,
    pub live: Option<&'a AppRuntimeState>,
    pub solid_target: bool,
}

impl Cleanup<'_> {
    fn keep_profile(&self, item: &Item) -> bool {
        item.kind == 1 && !self.keep.is_empty() && self.keep.contains(&archives::profile(item))
    }

    fn retained(&self, item: &Item, changed: &mut Retained) -> R<()> {
        // 重试时整组保留的档案可能只剩部分文件，按当前仍在旧位置的实际大小统计。
        let path = self.old.file(item)?;
        clean_path(&path)?;
        let metadata = match fs::symlink_metadata(path) {
            Ok(m) if m.is_file() => m,
            Ok(_) => return Err("旧文件已变为其他类型，请检查后重试".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(io(e)),
        };
        changed.count += 1;
        changed.bytes = changed.bytes.saturating_add(metadata.len());
        if self.keep_profile(item) {
            changed.profiles += 1;
        }
        Ok(())
    }

    fn remove(
        &self,
        reader: &mut Reader,
        source: &Entry,
        target: &Entry,
        stop: &AtomicBool,
    ) -> R<bool> {
        check_stop(stop)?;
        let item = &source.item;
        if self.keep_profile(item) {
            return Ok(false);
        }
        let path = self.old.file(item)?;
        let dst = self.new.file(&target.item)?;
        let pair = Pair {
            path: &path,
            source,
            dst: &dst,
            target,
        };
        if !is_database(item) {
            return pair.remove(reader, stop, self.live, self.solid_target);
        }
        clean_path(&path)?;
        if !exists(&path)? {
            return Ok(true);
        }
        let lock_path = self.old.mail.join("writer.lock");
        let lock = lock_file(&lock_path)?;
        FileExt::try_lock_exclusive(&lock).map_err(|_| BUSY)?;
        database_quiet(&self.old.mail)?;
        if !pair.remove(reader, stop, self.live, false)? {
            return Ok(false);
        }
        for suffix in ["-wal", "-journal", "-shm"] {
            remove_empty(&self.old.mail.join(format!("{DB}{suffix}")));
        }
        drop(lock);
        remove_empty(&lock_path);
        Ok(true)
    }

    pub(super) fn run(
        &self,
        items: Inventory,
        workers: usize,
        pressure: &mut bulk::Pressure<'_>,
        mut progress: impl FnMut(u64, u64),
    ) -> R<Retained> {
        let idle = AtomicBool::new(false);
        let stop = self.live.map_or(&idle, |s| &s.storage.exiting);
        let mut remaining = 0;
        let mut changed = Retained::default();
        let total = items.source.len() as u64;
        let mut done = 0;
        let mut tick = Instant::now();
        // 两端条目随窗口一起释放，不把已处理目标的路径和标识保留到最后。
        let mut targets = items.destination.into_iter();
        let mut files = items.source.into_iter().peekable();
        let mut batch = Vec::new();
        let mut reader = Reader::default();
        bulk::with_workers(
            workers,
            true,
            |reader: &mut Reader, (source, target): &(Entry, Entry)| {
                check_stop(stop)?;
                Ok(self.remove(reader, source, target, stop))
            },
            |pool| {
                while let Some(entry) = files.next() {
                    check_stop(stop)?;
                    let target = matching(&mut targets, &entry)?;
                    let parallel = workers > 0 && profile_file(&entry.item);
                    batch.push((entry, target));
                    if parallel {
                        // 只并行普通档案。数据库和设置始终串行处理。
                        while batch.len() < 128 {
                            let Some(next) = files.next_if(|e| profile_file(&e.item)) else {
                                break;
                            };
                            let target = matching(&mut targets, &next)?;
                            batch.push((next, target));
                        }
                    }
                    let mut advanced = |_: &(Entry, Entry)| {
                        done += 1;
                        if tick.elapsed() >= Duration::from_millis(100) || done == total {
                            progress(done, total);
                            tick = Instant::now();
                        }
                    };
                    let results = if parallel && batch.len() >= 32 {
                        pool.limit(pressure.limit(workers));
                        let start = Instant::now();
                        let results;
                        (batch, results) = pool.run(batch, advanced)?;
                        pressure.observe(batch.len(), start.elapsed());
                        results
                    } else {
                        batch
                            .iter()
                            .map(|pair| {
                                let result = self.remove(&mut reader, &pair.0, &pair.1, stop);
                                advanced(pair);
                                result
                            })
                            .collect()
                    };
                    check_stop(stop)?;
                    for (index, result) in results.into_iter().enumerate() {
                        match result {
                            Ok(false) => self.retained(&batch[index].0.item, &mut changed)?,
                            Err(_) => remaining += 1,
                            Ok(true) => {
                                let item = &batch[index].0.item;
                                // 兄弟文件处理完再尝试收起空目录，避免每删一件都访问非空父目录。
                                let next =
                                    batch.get(index + 1).map(|v| &v.0).or_else(|| files.peek());
                                if !next.is_some_and(|e| {
                                    e.item.kind == item.kind
                                        && e.item.name.parent() == item.name.parent()
                                }) {
                                    let p = self.old.file(item)?;
                                    clean_path(&p)?;
                                    prune(&p, self.old.dirs()[item.kind]);
                                }
                            }
                        }
                    }
                    batch.clear();
                }
                Ok(())
            },
        )?;
        if remaining > 0 {
            return Err(format!(
                "还有 {remaining} 个旧文件正在使用或暂时无法核对，请稍后重试。"
            ));
        }
        Ok(changed)
    }
}

fn remove_empty(path: &Path) {
    if check_link(path).is_ok() && path.metadata().is_ok_and(|m| m.is_file() && m.len() == 0) {
        let _ = fs::remove_file(path);
    }
}

// 小档案在原有的后台缓冲上限内复用已核对的源内容。锁内只读取一个固态盘小文件。
const INLINE_LIMIT: u64 = 32 * 1024;

// 只对旧件提前申请删除权限。Windows 通过同一源句柄标记删除。
pub(super) struct Pair<'a> {
    pub path: &'a Path,
    pub source: &'a Entry,
    pub dst: &'a Path,
    pub target: &'a Entry,
}

impl Pair<'_> {
    fn inline(&self, solid_target: bool) -> bool {
        solid_target
            && self.source.item.size <= INLINE_LIMIT
            && self.source.item.size == self.target.item.size
            && self.source.hash == self.target.hash
            && profile_file(&self.source.item)
    }

    pub(super) fn remove(
        &self,
        reader: &mut Reader,
        stop: &AtomicBool,
        live: Option<&AppRuntimeState>,
        solid_target: bool,
    ) -> R<bool> {
        check_stop(stop)?;
        let Some(mut original) = checked_open(self.path, self.source, true, false)? else {
            return Ok(!exists(self.path)?);
        };
        let inline = self.inline(solid_target);
        let exact = inline || compare_file(self.dst, self.target, reader, stop)?;
        if inline {
            // 只使用本次同一受保护句柄读出的字节。检查点、时间戳都不能代替内容核对。
            let size = self.source.item.size as usize;
            if reader.buf.len() < size {
                reader.buf.resize(size.next_power_of_two(), 0);
            }
            let bytes = &mut reader.buf[..size];
            original.read_exact(bytes).map_err(io)?;
            if original.read(&mut [0]).map_err(io)? != 0
                || FileHash::from(Sha256::digest(bytes)) != self.source.hash
            {
                return Ok(false);
            }
        } else if (!exact && !updates::supported(self))
            || reader.stream(&mut original, self.source.item.size, None, stop, |_| {})?
                != self.source.hash
        {
            return Ok(false);
        }
        // 先在业务锁外完成大文件摘要。禁止写入的目标句柄仅在对应写锁内持有。
        let finish = |active: bool| -> R<bool> {
            check_stop(stop)?;
            let destination = if !exact {
                let Some((file, snapshot)) = updates::verify(self, &mut original, reader, stop)?
                else {
                    return Ok(false);
                };
                clean_path(self.path)?;
                clean_path(self.dst)?;
                let current = file_info(&file)?;
                if !matches_entry(&file_info(&original)?, self.source)
                    || !current.regular
                    || current.identity != snapshot.identity
                    || current.len != snapshot.len
                    || current.modified != snapshot.modified
                {
                    return Ok(false);
                }
                file
            } else {
                let Some(mut file) = checked_open(self.dst, self.target, false, active)? else {
                    return Ok(false);
                };
                // 目标只打开一次，逐字节比较后持有同一禁止写入和替换的句柄直到删除完成。
                if inline && !same_bytes(&mut file, &reader.buf[..self.source.item.size as usize])?
                {
                    return Ok(false);
                }
                file
            };
            check_stop(stop)?;
            #[cfg(windows)]
            let removed = mark_for_deletion(&original)?;
            #[cfg(not(windows))]
            let removed = unlink_if_same(self.path, &original, self.dst, &destination)?;
            drop(original);
            #[cfg(windows)]
            if active {
                FileExt::unlock(&destination).map_err(io)?;
            }
            drop(destination);
            Ok(removed)
        };
        if let Some(state) = live {
            let _gate = state.storage.gate.read().map_err(|_| BUSY)?;
            if self.source.item.kind == 1 {
                return state.engine.with_guard_paused(|| finish(false));
            }
            if is_database(&self.source.item) {
                return state.mail.with_idle_database(finish);
            }
            if self.source.item.kind == 3 {
                return state.engine.logger().with_log_locked(|| finish(false));
            }
            if self.source.item.kind == 2 {
                let _settings = state.storage.settings_lock.write().map_err(|_| BUSY)?;
                return finish(false);
            }
            return finish(false);
        }
        finish(false)
    }
}

fn same_bytes(file: &mut File, expected: &[u8]) -> R<bool> {
    let mut buf = [0; 8192];
    for chunk in expected.chunks(buf.len()) {
        let bytes = &mut buf[..chunk.len()];
        file.read_exact(bytes).map_err(io)?;
        if bytes != chunk {
            return Ok(false);
        }
    }
    Ok(file.read(&mut [0]).map_err(io)? == 0)
}

#[cfg(test)]
fn checked_remove(path: &Path, source: &Entry, dst: &Path, target: &Entry) -> R<bool> {
    Pair {
        path,
        source,
        dst,
        target,
    }
    .remove(&mut Reader::default(), &AtomicBool::new(false), None, true)
}

fn matches_entry(info: &FileInfo, entry: &Entry) -> bool {
    info.regular
        && info.identity == *entry.identity
        && info.len == entry.item.size
        && info.modified == entry.item.modified
}

fn checked_open(path: &Path, entry: &Entry, deleting: bool, active_db: bool) -> R<Option<File>> {
    Ok(guarded_open(path, deleting, active_db)?
        .and_then(|(file, info)| matches_entry(&info, entry).then_some(file)))
}

pub(super) fn guarded_open(
    path: &Path,
    _deleting: bool,
    _active_db: bool,
) -> R<Option<(File, FileInfo)>> {
    #[cfg(not(windows))]
    clean_path(path)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_SHARE_READ,
            FILE_SHARE_WRITE,
        };
        // 逐级重查父目录，叶节点由同一 OPEN_REPARSE_POINT 句柄核对，不跟随链接。
        clean_path(path.parent().ok_or("缺少文件目录")?)?;
        options
            .share_mode(if _active_db {
                FILE_SHARE_READ | FILE_SHARE_WRITE
            } else {
                FILE_SHARE_READ
            })
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        if _deleting {
            options.access_mode(FILE_GENERIC_READ | DELETE);
        }
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io(e)),
    };
    // 已经打开的 SQLite 主连接保有写句柄。只在持有本机写连接互斥锁时允许该句柄共存。
    // 禁止替换目标，同时以非阻塞共享区间锁防止写入。锁失败则保留原件，稍后重试。
    #[cfg(windows)]
    if _active_db {
        FileExt::try_lock_shared(&file).map_err(|_| "新邮箱库正在使用，稍后可重试清理")?;
    }
    let info = file_info(&file)?;
    if !info.regular {
        return Err("清理文件已被替换或指向链接".into());
    }
    Ok(Some((file, info)))
}

#[cfg(windows)]
pub(super) fn mark_for_deletion(file: &File) -> R<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
    };
    let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    // SAFETY: 句柄由调用方持有且带 DELETE 权限，传入的结构与信息类和长度一致。
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            std::ptr::addr_of!(info).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    };
    if ok == 0 {
        return Err(io(std::io::Error::last_os_error()));
    }
    Ok(true)
}

#[cfg(not(windows))]
fn unlink_if_same(path: &Path, original: &File, dst: &Path, destination: &File) -> R<bool> {
    use std::os::unix::fs::MetadataExt;
    // Unix 的 unlink 使用路径，删除前再核对两端的目录项是否仍指向已打开的文件。
    for (name, file) in [(dst, destination), (path, original)] {
        let current = match fs::symlink_metadata(name) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(io(e)),
        };
        let held = file.metadata().map_err(io)?;
        if (current.dev(), current.ino()) != (held.dev(), held.ino()) {
            return Ok(false);
        }
    }
    fs::remove_file(path).map_err(io)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf, Entry, PathBuf, Entry) {
        let dir = tempfile::tempdir().unwrap();
        let create = |name: &str| {
            let path = dir.path().join(name);
            fs::write(&path, b"data").unwrap();
            let (id, hash) = digest(&path, &AtomicBool::new(false)).unwrap();
            let item = Item {
                kind: 1,
                name: Path::new(name).into(),
                size: 4,
                modified: stamp(&path.metadata().unwrap()),
            };
            (path, Entry::new(item, id, hash))
        };
        let (src, source) = create("source");
        let (dst, target) = create("target");
        (dir, src, source, dst, target)
    }

    #[test]
    fn handle_info_matches_manifest_timestamp_and_rejects_directories() {
        let (dir, src, source, _, _) = fixture();
        let file = File::open(src).unwrap();
        let info = file_info(&file).unwrap();
        assert!(info.regular);
        assert_eq!(info.modified, source.item.modified);
        assert_eq!(info.len, source.item.size);

        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
            options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
        }
        let folder = options.open(dir.path()).unwrap();
        assert!(!file_info(&folder).unwrap().regular);
    }

    #[cfg(windows)]
    #[test]
    fn windows_info_rejects_reparse_points_and_preserves_filetime_precision() {
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        // SAFETY: 结构中仅有整数和由整数构成的 FILETIME，零值有效。
        let mut raw: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        raw.dwFileAttributes = FILE_ATTRIBUTE_REPARSE_POINT;
        let info = windows_file_info(&raw);
        assert!(!info.regular);
        assert_eq!(info.modified, 0);

        let ticks = 116_444_736_000_000_001_u64;
        raw.ftLastWriteTime.dwHighDateTime = (ticks >> 32) as u32;
        raw.ftLastWriteTime.dwLowDateTime = ticks as u32;
        assert_eq!(windows_file_info(&raw).modified, 100);
    }

    #[test]
    fn matching_size_and_timestamp_never_substitute_for_the_file_contents() {
        for edit_source in [true, false] {
            let (_dir, src, source, dst, target) = fixture();
            let changed = if edit_source { &src } else { &dst };
            let timestamp = changed.metadata().unwrap().modified().unwrap();
            fs::write(changed, b"edit").unwrap();
            File::options()
                .write(true)
                .open(changed)
                .unwrap()
                .set_modified(timestamp)
                .unwrap();
            assert_eq!(changed.metadata().unwrap().modified().unwrap(), timestamp);
            assert!(!checked_remove(&src, &source, &dst, &target).unwrap());
            assert!(src.is_file() && dst.is_file());
        }
    }

    #[cfg(windows)]
    #[test]
    fn database_lock_does_not_permit_external_writes_during_deletion() {
        let (_dir, _src, _source, dst, target) = fixture();
        let mut other = File::options().write(true).open(&dst).unwrap();
        let pinned = checked_open(&dst, &target, false, true).unwrap().unwrap();
        assert!(other.write_all(b"edit").is_err());
        assert_eq!(fs::read(&dst).unwrap(), b"data");
        FileExt::unlock(&pinned).unwrap();
        other.write_all(b"edit").unwrap();
    }

    #[test]
    fn replaced_source_or_destination_preserves_both_files() {
        for replace_source in [true, false] {
            let (dir, src, source, dst, target) = fixture();
            let path = if replace_source { &src } else { &dst };
            fs::rename(path, dir.path().join("previous")).unwrap();
            fs::write(path, b"data").unwrap();
            assert!(!checked_remove(&src, &source, &dst, &target).unwrap());
            assert!(src.is_file() && dst.is_file());
        }
    }

    #[test]
    fn changed_timestamp_preserves_source_and_matching_files_allow_removal() {
        let (_dir, src, source, dst, mut target) = fixture();
        target.item.modified ^= 1;
        assert!(!checked_remove(&src, &source, &dst, &target).unwrap());
        assert!(src.is_file());
        target.item.modified ^= 1;
        assert!(checked_remove(&src, &source, &dst, &target).unwrap());
        assert!(!src.exists() && dst.is_file());
    }

    #[cfg(windows)]
    #[test]
    fn active_writer_on_either_side_requires_retry() {
        let (_dir, src, source, dst, target) = fixture();
        for path in [&src, &dst] {
            let writer = OpenOptions::new().write(true).open(path).unwrap();
            assert!(checked_remove(&src, &source, &dst, &target).is_err());
            assert!(src.is_file() && dst.is_file());
            drop(writer);
        }
        assert!(checked_remove(&src, &source, &dst, &target).unwrap());
    }
}

//! 只有普通档案允许并行读写。活动数据库由调用方单独处理。
use super::*;

#[cfg(test)]
#[path = "copier_tests.rs"]
mod tests;

type Copied = (String, FileHash, Box<str>);
const PARALLEL_LIMIT: u64 = 16 * 1024 * 1024;

// 机械源盘的小文件允许并发取件。大文件密集时收窄并发，不按大小重排源盘读取顺序。
fn source_width(files: usize, bytes: u64) -> usize {
    if bytes >= files as u64 * bulk::LARGE {
        2
    } else {
        3
    }
}

// 预留较大文件的数据区，减少几个文件交错增长时的碎片。不改变 EOF，
// 不支持预分配的文件系统仍完整执行写入、长度和摘要校验。
#[cfg(windows)]
fn reserve_space(file: &File, size: u64) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileAllocationInfo, SetFileInformationByHandle, FILE_ALLOCATION_INFO,
    };
    if !(1024 * 1024..=i64::MAX as u64).contains(&size) {
        return;
    }
    let info = FILE_ALLOCATION_INFO {
        AllocationSize: size as i64,
    };
    // SAFETY: 只对本次新建且仍然打开的目标操作，结构与传入的长度匹配。
    unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileAllocationInfo,
            std::ptr::addr_of!(info).cast(),
            std::mem::size_of_val(&info) as u32,
        );
    }
}

pub(super) struct Progress<'p> {
    done: u64,
    total: u64,
    tick: Instant,
    report: &'p mut dyn FnMut(&str, u64, u64),
}

impl<'p> Progress<'p> {
    pub fn new(total: u64, report: &'p mut dyn FnMut(&str, u64, u64)) -> Self {
        report("copying", 0, total);
        Self {
            done: 0,
            total,
            tick: Instant::now(),
            report,
        }
    }

    fn update(&mut self, done: u64, total: u64) {
        if self.tick.elapsed() >= Duration::from_millis(100) {
            (self.report)("copying", done, total);
            self.tick = Instant::now();
        }
    }

    fn written(&mut self, size: u64) {
        self.done += size;
        self.update(self.done, self.total);
    }

    pub fn snapshot(&mut self, done: u64, original: u64, size: u64) {
        self.update(self.done + done, self.total - original + size);
    }

    pub fn finish_snapshot(&mut self, original: u64, size: u64) {
        self.total = self.total - original + size;
        self.done += size;
    }

    pub fn phase(&mut self, name: &str) {
        (self.report)(name, self.total, self.total);
    }
}

#[derive(Default)]
pub(super) struct Output {
    last_dir: PathBuf,
}

impl Output {
    pub fn create(&mut self, path: &Path) -> R<File> {
        // 只跳过相邻文件的重复建目录操作。上一次检查不能替代当前文件的路径检查。
        let dir = path.parent().ok_or("缺少目标目录")?;
        // create_new 原子拒绝任何已存在的叶节点（包括链接），逐级核对父目录。
        clean_path(dir)?;
        if self.last_dir != dir {
            fs::create_dir_all(dir).map_err(io)?;
            self.last_dir.clear();
            self.last_dir.push(dir);
        }
        File::create_new(path).map_err(io)
    }
}

pub(super) struct Copier<'a> {
    from: &'a Paths,
    to: &'a Paths,
    stop: &'a AtomicBool,
    reader: Reader,
    output: Output,
    pub(super) layout: drive::Layout,
    pub(super) written: Option<Vec<Box<str>>>,
}

impl<'a> Copier<'a> {
    pub fn new(from: &'a Paths, to: &'a Paths, stop: &'a AtomicBool) -> Self {
        Self {
            from,
            to,
            stop,
            reader: Reader::default(),
            output: Output::default(),
            layout: drive::Layout::Unknown,
            written: None,
        }
    }

    pub fn copy(
        &mut self,
        files: impl Iterator<Item = Item>,
        entries: &mut Vec<Entry>,
        meter: &mut Progress<'_>,
        flush: &mut dyn FnMut(File) -> R<()>,
    ) -> R<()> {
        let (from, to, stop) = (self.from, self.to, self.stop);
        let reuse_cache = files.size_hint().1.is_some_and(|n| n <= bulk::WINDOW);
        let count = if self.written.is_some() && files.size_hint().0 >= 32 {
            self.layout.copy_workers()
        } else {
            0
        };
        bulk::with_workers(
            count,
            false,
            |(reader, output): &mut (Reader, Output), item: &Item| {
                check_stop(stop)?;
                reader.reuse_cache = reuse_cache;
                let mut out = output.create(&to.file(item)?)?;
                #[cfg(windows)]
                reserve_space(&out, item.size);
                let (identity, hash) =
                    reader.read(&from.file(item)?, Some(&mut out), stop, |_| {})?;
                let (id, len) = identity_and_len(&out)?;
                if len != item.size {
                    return Err("复制期间档案长度发生变化".into());
                }
                Ok((identity, hash, id.into_boxed_str()))
            },
            |pool| self.copy_files(files, entries, meter, flush, pool),
        )
    }

    fn copy_files(
        &mut self,
        files: impl Iterator<Item = Item>,
        entries: &mut Vec<Entry>,
        meter: &mut Progress<'_>,
        flush: &mut dyn FnMut(File) -> R<()>,
        pool: &mut bulk::Pool<'_, Item, Vec<Item>, Copied>,
    ) -> R<()> {
        let mut files = files.peekable();
        let mut batch = Vec::new();
        let layout = self.layout;
        let parallel = |item: &Item| item.size <= PARALLEL_LIMIT && profile_file(item);
        while let Some(item) = files.next() {
            check_stop(self.stop)?;
            if let Some(ids) = self.written.as_mut().filter(|_| parallel(&item)) {
                let mut bytes = item.size;
                batch.push(item);
                while batch.len() < bulk::WINDOW {
                    let Some(next) = files
                        .next_if(|next| parallel(next) && bytes + next.size <= bulk::WINDOW_BYTES)
                    else {
                        break;
                    };
                    bytes += next.size;
                    batch.push(next);
                }
                let results;
                if layout == drive::Layout::HddToSolid {
                    pool.limit(source_width(batch.len(), bytes));
                }
                #[cfg(test)]
                let started = Instant::now();
                (batch, results) = pool.run_limited(
                    batch,
                    layout.large_writers(),
                    |i| i.size >= bulk::LARGE,
                    |item| meter.written(item.size),
                )?;
                #[cfg(test)]
                if std::env::var_os("AEGIS_BENCH_SAMPLE").is_some() {
                    let large = batch.iter().filter(|i| i.size >= bulk::LARGE).count();
                    eprintln!("batch={} bytes={bytes} large={large} lanes={} large_limit={} elapsed_ms={:.2}", batch.len(), pool.width(), layout.large_writers(), started.elapsed().as_secs_f64()*1000.0);
                }
                for (item, (identity, hash, id)) in batch.drain(..).zip(results) {
                    ids.push(id);
                    entries.push(Entry::new(item, identity, hash));
                }
                continue;
            }
            let src = self.from.file(&item)?;
            let mut out = self.output.create(&self.to.file(&item)?)?;
            #[cfg(windows)]
            reserve_space(&out, item.size);
            let before = meter.done;
            let (identity, hash) = self
                .reader
                .read(&src, Some(&mut out), self.stop, |n| meter.written(n))?;
            if meter.done - before != item.size {
                return Err("复制期间原文件大小发生变化，请重试".into());
            }
            if let Some(ids) = self.written.as_mut().filter(|_| profile_file(&item)) {
                let (id, length) = identity_and_len(&out)?;
                if length != item.size {
                    return Err("写入档案时文件长度不匹配".into());
                }
                ids.push(id.into_boxed_str());
                drop(out);
            } else {
                flush(out)?;
            }
            entries.push(Entry::new(item, identity, hash));
        }
        Ok(())
    }
}

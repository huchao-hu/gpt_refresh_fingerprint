//! 一次确认一份完整档案。检查点持久化之前，不删除任何原件。
//! 普通切号会整体移走或替换 web_Codex，不能把已使用的旧档案还原到当前账号。
use super::*;
use std::collections::HashSet;

#[derive(Serialize, Deserialize)]
pub(super) struct Group {
    start: usize,
    end: usize,
    directory: String,
}

pub(super) fn profile(item: &Item) -> PathBuf {
    let depth = if item.name.starts_with("account_profiles/_retired") {
        3
    } else {
        2
    };
    item.name.iter().take(depth).collect()
}

pub(super) fn groups(paths: &Paths, entries: &[Entry]) -> R<Vec<Group>> {
    let mut result = Vec::new();
    let mut start = 0;
    while let Some(entry) = entries.get(start) {
        if !profile_file(&entry.item) {
            start += 1;
            continue;
        }
        let folder = profile(&entry.item).join("web_Codex");
        let path = paths.profiles.join(&folder);
        clean_path(&path)?;
        let mut end = start + 1;
        while entries
            .get(end)
            .is_some_and(|e| e.item.kind == 1 && e.item.name.starts_with(&folder))
        {
            end += 1;
        }
        result.push(Group {
            start,
            end,
            directory: directory_id(&path)?,
        });
        start = end;
    }
    Ok(result)
}

impl Group {
    fn files<'a>(&self, items: &'a Inventory) -> R<&'a [Entry]> {
        items
            .destination
            .get(self.start..self.end)
            .filter(|slice| !slice.is_empty() && profile_file(&slice[0].item))
            .ok_or_else(|| "迁移档案分组无效".into())
    }
    fn same_folder(&self, paths: &Paths, files: &[Entry]) -> R<bool> {
        let path = paths
            .profiles
            .join(profile(&files[0].item))
            .join("web_Codex");
        clean_path(&path)?;
        Ok(exists(&path)? && directory_id(&path)? == self.directory)
    }

    fn check<'a>(
        &self,
        paths: &Paths,
        files: &'a [Entry],
        stop: &AtomicBool,
        pool: &mut bulk::Pool<'_, Entry, &'a [Entry], ()>,
        workers: usize,
        pressure: &mut bulk::Pressure<'_>,
    ) -> R<bool> {
        check_stop(stop)?;
        if !self.same_folder(paths, files)? {
            return Ok(false);
        }
        for window in files.chunks(128) {
            pool.limit(pressure.limit(workers));
            let start = Instant::now();
            let result = pool.run(window, |_| {});
            pressure.observe(window.len(), start.elapsed());
            if let Err(error) = result {
                if !self.same_folder(paths, files)? {
                    return Ok(false);
                }
                return Err(error);
            }
        }
        self.same_folder(paths, files)
    }
}

fn check_file(
    paths: &Paths,
    stop: &AtomicBool,
    sync: bool,
    reader: &mut Reader,
    entry: &Entry,
) -> R<()> {
    check_stop(stop)?;
    let path = paths.file(&entry.item)?;
    // 清理前还要核实当前目标。保留系统默认缓存，身份或长度已变化时无需读取整件。
    let (mut file, info) = open_for_check(&path, true, sync)?.ok_or("迁移档案缺失")?;
    if info.identity != *entry.identity
        || info.len != entry.item.size
        || reader.stream(&mut file, info.len, None, stop, |_| {})? != entry.hash
    {
        return Err("档案内容或标识已变化".into());
    }
    if sync {
        file.sync_all().map_err(io)?;
    }
    Ok(())
}

pub(in crate::data_location) fn verify_resuming(home: &Home, op: Option<&Transfer>) -> R<()> {
    let Some(op) = op.filter(|t| t.background) else {
        return Ok(());
    };
    let items = op.inventory(home)?;
    let paths = Paths::unified(&op.to.root);
    let pending = unconfirmed(&items, op)?;
    if pending.is_empty() {
        return Ok(());
    }
    let stop = AtomicBool::new(false);
    let mut pressure = bulk::Pressure::new(None);
    let workers =
        drive::layout(&home.layout(op.from.as_ref()).profiles, &paths.profiles).verifiers();
    bulk::with_workers(
        workers,
        false,
        |reader, entry| check_file(&paths, &stop, false, reader, entry),
        |pool| {
            for group in pending {
                let files = group.files(&items)?;
                group
                    .check(&paths, files, &stop, pool, workers, &mut pressure)
                    .map_err(|e| {
                        format!("未完成写入的档案无法通过复核，原数据和迁移清单已保留。{e}")
                    })?;
            }
            Ok(())
        },
    )
}

fn unconfirmed<'a>(items: &'a Inventory, op: &Transfer) -> R<&'a [Group]> {
    if items.archives.is_empty() || op.archived.len() > items.archives.len() {
        return Err("待确认档案清单不完整".into());
    }
    Ok(&items.archives[op.archived.len()..])
}

pub(super) fn confirm(
    home: &Home,
    rec: &mut Record,
    items: &Inventory,
    paths: &Paths,
    live: Option<&AppRuntimeState>,
    layout: drive::Layout,
    pressure: &mut bulk::Pressure<'_>,
) -> R<HashSet<PathBuf>> {
    let Some(op) = rec.cleanup.as_ref().filter(|t| t.background) else {
        return Ok(HashSet::new());
    };
    let idle = AtomicBool::new(false);
    let stop = live.map_or(&idle, |s| &s.storage.exiting);
    let mut settled = op.archived.clone();
    let mut checkpoint = Instant::now();
    let pending = unconfirmed(items, op)?;
    let workers = if pending.is_empty() {
        0
    } else {
        layout.confirmations()
    };
    bulk::with_workers(
        workers,
        true,
        |reader, entry| check_file(paths, stop, true, reader, entry),
        |pool| {
            for group in pending {
                let ok = group.check(paths, group.files(items)?, stop, pool, workers, pressure)?;
                settled.push(ok);
                // 限制大量小档案时位置记录的更新频率。最后一个检查点成功后才允许删除。
                if settled.len() == items.archives.len()
                    || checkpoint.elapsed() >= Duration::from_secs(5)
                {
                    check_stop(stop)?;
                    let _gate = live
                        .map(|s| s.storage.gate.read().map_err(|_| BUSY))
                        .transpose()?;
                    let _record = live.map(|s| s.storage.lock_record()).transpose()?;
                    check_stop(stop)?;
                    let mut current = home.record()?;
                    let task = current
                        .cleanup
                        .as_mut()
                        .filter(|t| t.to == op.to && t.from == op.from && t.digest == op.digest)
                        .ok_or("后台清理记录已变化")?;
                    task.archived.clone_from(&settled);
                    home.save(&current)?;
                    checkpoint = Instant::now();
                }
            }
            Ok(())
        },
    )?;
    let mut keep = HashSet::new();
    for (group, ok) in items.archives.iter().zip(&settled) {
        let files = group.files(items)?;
        if !ok || !group.same_folder(paths, files)? {
            keep.insert(profile(&files[0].item));
        }
    }
    rec.cleanup.as_mut().unwrap().archived = settled;
    Ok(keep)
}

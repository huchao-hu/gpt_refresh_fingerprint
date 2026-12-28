//! 迁移时只操作现有库，不执行初始化、升级、任务恢复或网络请求。
use crate::{storage, Mailbox, Result};
use rusqlite::{
    backup::{Backup, StepResult},
    Connection, OpenFlags, TransactionBehavior,
};
use std::{
    fs::{self, File},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::SeqCst) {
        return Err("已取消数据迁移".into());
    }
    Ok(())
}

impl Mailbox {
    /// 仅供旧库删除前的短核验使用。拿不到主连接就留待重试，闭包内不得调用邮箱业务。
    pub fn with_idle_writer<T>(
        &self,
        action: impl FnOnce() -> std::result::Result<T, String>,
    ) -> std::result::Result<T, String> {
        let db = self.db.try_lock().map_err(|_| "邮箱库正忙，请稍后重试")?;
        if self.read_only()
            || self.paused.load(Ordering::SeqCst)
            || self.draining.load(Ordering::SeqCst)
            || !db.is_autocommit()
            || db.is_readonly(rusqlite::DatabaseName::Main).unwrap_or(true)
        {
            return Err("邮箱库暂不可用，已保留旧库".into());
        }
        action()
    }

    /// 与更新、退出时的 pause 不同，等待在途命令及其子任务结束，不发送取消信号。
    pub fn drain(&self, timeout: Duration, cancel: &AtomicBool) -> std::result::Result<(), String> {
        self.draining.store(true, Ordering::SeqCst);
        let start = Instant::now();
        loop {
            check_cancel(cancel).map_err(|e| e.to_string())?;
            if *self.active.lock().map_err(|_| "无法确认邮箱任务状态")? == 0 {
                return Ok(());
            }
            let remaining = timeout.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Err("邮箱仍有任务执行中，请等待结束后再迁移".into());
            }
            std::thread::sleep(remaining.min(Duration::from_millis(25)));
        }
    }
}

fn existing(path: &Path, writable: bool) -> Result<Connection> {
    let flags = if writable {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let db = Connection::open_with_flags(path, flags)
        .map_err(|_| "无法打开已有邮箱库，请检查路径和权限")?;
    // SQLite 可能将 READ_WRITE 降级为只读。
    if writable && db.is_readonly(rusqlite::DatabaseName::Main)? {
        return Err("邮箱库为只读，请检查权限".into());
    }
    db.busy_timeout(Duration::from_secs(2))?;
    Ok(db)
}

// 重定位或重启验收可能早于主窗口首次打开旧库。在这里验证原版本，禁止顺带升级。
fn counts(db: &Connection) -> Result<(i64, Vec<i64>)> {
    let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    storage::check_schema(db, version)?;
    // 只统计固定清单中的表，不读取授权内容或邮件原件。
    let rows = [
        "mail_account",
        "mail_alias",
        "mail_address",
        "mail_auth",
        "mail_message",
        "mail_content",
        "mail_cursor",
        "mail_schedule",
        "mail_job",
        "mail_job_item",
        "mail_import",
        "mail_import_map",
        "mail_qq_seen",
        "mail_receive_route",
        "mail_route_epoch",
        "mail_rearchive_task",
    ]
    .into_iter()
    .map(|table| {
        db.query_row(&format!("SELECT count(*) FROM main.{table}"), [], |r| {
            r.get(0)
        })
        .map_err(|_| "邮箱库表结构不完整".into())
    })
    .collect::<Result<Vec<_>>>()?;
    Ok((version, rows))
}

fn validate(path: &Path, writable: bool, full: bool) -> Result<(i64, Vec<i64>)> {
    let mut db = existing(path, writable)?;
    // 验证写事务能启动，始终回滚且不改业务表。
    let behavior = if writable {
        TransactionBehavior::Immediate
    } else {
        TransactionBehavior::Deferred
    };
    let tx = db.transaction_with_behavior(behavior)?;
    let rows = counts(&tx)?;
    // 复制后完整核对索引。重启时已重新匹配整库摘要，只需再检查可读写性与关系。
    let check = if full {
        "PRAGMA integrity_check"
    } else {
        "PRAGMA quick_check"
    };
    if tx.query_row(check, [], |r| r.get::<_, String>(0))? != "ok"
        || !storage::valid_relations(&tx, rows.0)?
        || !tx
            .prepare("SELECT 1 FROM mail_route_epoch WHERE id=1")?
            .exists([])?
    {
        return Err("邮箱库完整性校验失败".into());
    }
    tx.rollback()?;
    Ok(rows)
}

/// 仅校验，路径缺失时禁止创建空库。可写校验由外层持有目标目录写锁。
pub fn verify(path: &Path, writable: bool) -> std::result::Result<(), String> {
    validate(path, writable, false)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn copy(
    db: &Connection,
    dest: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64, u64),
) -> Result<()> {
    // 读取事务固定同一时刻的已提交数据，涵盖尚未归并的 WAL 页。
    let tx = db.unchecked_transaction()?;
    let size = tx.query_row("PRAGMA page_size", [], |r| r.get::<_, u64>(0))?;
    let rows = counts(&tx)?;
    check_cancel(cancel)?;
    let mut output = existing(dest, true)?;
    {
        let backup = Backup::new(&tx, &mut output)?;
        loop {
            check_cancel(cancel)?;
            let step = backup.step((1024 * 1024 / size) as i32)?;
            if !matches!(step, StepResult::More | StepResult::Done) {
                return Err("邮箱库仍被占用，请关闭其他实例后重试".into());
            }
            let p = backup.progress();
            progress(
                (p.pagecount - p.remaining) as u64 * size,
                p.pagecount as u64 * size,
            );
            if step == StepResult::Done {
                break;
            }
        }
    }
    drop(output);
    tx.rollback()?;
    check_cancel(cancel)?;
    if validate(dest, true, true)? != rows {
        return Err("邮箱库迁移前后记录数不一致".into());
    }
    check_cancel(cancel)
}

// 切换后按源文件摘要清理旧数据。仍有读者占用 WAL 时不能把当前主文件记为最终版本。
fn checkpoint(db: &Connection, source: &Path) -> Result<()> {
    let (busy, pages): (i64, i64) = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })?;
    // 非 WAL 模式返回 -1，WAL 成功截断后返回 0。
    let empty = match source.with_extension("sqlite3-wal").metadata() {
        Ok(meta) => meta.len() == 0,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    };
    if busy != 0 || pages > 0 || !empty {
        return Err("无法完成邮箱日志归并，请关闭其他实例后重试".into());
    }
    Ok(())
}

/// 冷库单独获取写锁，调用者必须保存返回的文件句柄直至退出或取消迁移。
pub fn snapshot(
    dir: &Path,
    mailbox: Option<&Mailbox>,
    dest: &Path,
    cancel: &AtomicBool,
    progress: impl FnMut(u64, u64),
) -> std::result::Result<Option<File>, String> {
    let run = || -> Result<Option<File>> {
        check_cancel(cancel)?;
        let source = dir.join("mail.sqlite3");
        let mut lock = None;
        let open;
        let cold;
        let db = if let Some(m) = mailbox {
            if m.read_only()
                || !m.draining.load(Ordering::SeqCst)
                || *m.active.lock().map_err(|_| "无法确认邮箱任务状态")? != 0
            {
                return Err("请在主实例等待邮箱任务结束后再迁移".into());
            }
            open = m.db()?;
            let path = open.path().ok_or("无法定位当前邮箱库")?;
            if fs::canonicalize(path).map_err(|_| "当前邮箱库不存在")?
                != fs::canonicalize(&source).map_err(|_| "原邮箱库不存在")?
            {
                return Err("当前邮箱库与迁移目录不一致".into());
            }
            &*open
        } else {
            lock = Some(Mailbox::writer_lock(dir)?.ok_or("邮箱库正由其他实例写入")?);
            cold = existing(&source, true)?;
            &cold
        };
        let file = File::create_new(dest).map_err(|_| "无法新建邮箱快照，请检查目录和文件名")?;
        let result = copy(db, dest, cancel, progress)
            .and_then(|_| file.sync_all().map_err(|_| "无法保存邮箱快照".into()))
            .and_then(|_| checkpoint(db, &source))
            .and_then(|_| check_cancel(cancel));
        drop(file);
        if let Err(error) = result {
            let _ = fs::remove_file(dest);
            return Err(error);
        }
        Ok(lock)
    };
    run().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_requires_an_idle_autocommit_writer_and_releases_it_on_error() {
        let dir = tempfile::tempdir().unwrap();
        let mailbox = Mailbox::open(dir.path(), true, |_| {}).unwrap();
        let must_skip = || -> std::result::Result<(), String> {
            panic!("连接忙或存在事务时不应执行清理");
        };
        {
            let db = mailbox.db().unwrap();
            assert!(mailbox.with_idle_writer(must_skip).is_err());
            db.execute_batch("BEGIN").unwrap();
        }
        assert!(mailbox.with_idle_writer(must_skip).is_err());
        mailbox.db().unwrap().execute_batch("ROLLBACK").unwrap();
        let result = mailbox.with_idle_writer(|| {
            assert!(mailbox.db.try_lock().is_err());
            Err::<(), _>("临时占用".into())
        });
        assert_eq!(result.unwrap_err(), "临时占用");
        mailbox.with_idle_writer(|| Ok(())).unwrap();
    }
}

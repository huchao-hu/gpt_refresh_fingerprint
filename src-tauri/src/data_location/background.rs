//! 新位置已启用后，旧数据清理仍受本机访问锁、清单和文件身份约束。
//! 不用迁移的全局写锁包住整个任务，避免收件和设置界面等待机械盘。
use super::*;
use std::sync::atomic::Ordering::SeqCst;

impl Storage {
    // 先持有 gate 读锁，再串行执行位置记录的读取、合并和保存。
    // 文件校验与删除在记录锁外进行，普通业务无需等待检查点落盘。
    pub(super) fn lock_record(&self) -> R<std::sync::MutexGuard<'_, ()>> {
        self.record_lock
            .lock()
            .map_err(|_| "无法锁定应用数据位置记录".into())
    }

    pub(super) fn migration_id(&self) -> &str {
        self.root.as_ref().map_or("", |location| &location.id)
    }

    pub(super) fn cleanup_status(&self) -> R<Value> {
        // 读盘时后台可能刚刚结束。保持进度与同一轮清理记录一致。
        let (record, ss, cleaning) = loop {
            let before = self.cleaning.load(SeqCst);
            let record = self.home.record()?;
            let ss = self.session();
            if before == self.cleaning.load(SeqCst) {
                break (record, ss, before);
            }
        };
        Ok(json!({
            "migrationId": self.migration_id(),
            "cleanupId": record.cleanup.as_ref().map_or("", |op| op.to.id.as_str()),
            "cleanup": record.cleanup.is_some(),
            "cleanupReport": record.cleanup_report(),
            "cleaning": cleaning,
            "success": ss.success,
            "notice": ss.notice,
        }))
    }

    pub(crate) fn resume_cleanup(&self, app: &AppHandle, state: &Arc<AppRuntimeState>) {
        if self.cleaning.load(SeqCst) {
            // 启动失败也可从设置页重试。原位置与持久化清单在收尾前始终保留。
            let _ = self.launch_cleanup(app.clone(), Arc::clone(state));
        }
    }

    pub(super) fn launch_cleanup(&self, app: AppHandle, state: Arc<AppRuntimeState>) -> R<()> {
        let worker = std::thread::Builder::new()
            .name("migration-cleanup".into())
            .spawn(move || {
                lower_priority();
                let storage = &state.storage;
                let outcome = storage.run_cleanup(&app, &state);
                storage.finish_cleanup(outcome);
                if let Ok(status) = storage.cleanup_status() {
                    let _ = app.emit("storage-cleanup-finished", status);
                }
            });
        if worker.is_err() {
            let message = "无法启动后台清理，请稍后重试";
            self.finish_cleanup(Err(message.into()));
            return Err(message.into());
        }
        Ok(())
    }

    fn run_cleanup(&self, app: &AppHandle, state: &AppRuntimeState) -> R<Retained> {
        state.primary()?;
        if self.busy() {
            return Err(BUSY.into());
        }
        self.acquire_exclusive(app)?;
        let result = (|| {
            let mut record = self.home.record()?;
            if record.active != self.root
                || !record.cleanup.as_ref().is_some_and(|op| op.background)
            {
                return Err("清理任务已变化，已停止操作".into());
            }
            cleanup_running(&self.home, &mut record, |_, _| {}, Some(state))?;
            record.last_cleanup.ok_or_else(|| "无法确认清理结果".into())
        })();
        self.require_lock(app, self.access.downgrade())?;
        result
    }

    fn finish_cleanup(&self, result: R<Retained>) {
        let mut ss = self.session();
        ss.success = result.as_ref().is_ok_and(|r| !r.directory && r.count == 0);
        ss.notice = match result {
            Ok(r) if r.directory => "迁移成功，旧目录未能安全移除，请检查旧位置。".into(),
            Ok(r) if r.count == 0 => "迁移完成，已确认写入并清理旧数据。".into(),
            Ok(r) => format!(
                "因源文件或目标文件已变更，已保留 {} 个旧文件，不会再自动删除。",
                r.count
            ),
            Err(message) => format!("新位置已启用，旧数据待清理。{message}"),
        };
        self.cleaning.store(false, SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_allows_business_reads_but_excludes_record_writers_and_migration() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home {
            fixed: dir.path().join("control"),
            legacy: Paths::unified(&dir.path().join("sandbox")),
        };
        let storage = Storage::open(home, false).unwrap();
        {
            let _gate = storage.gate.read().unwrap();
            let _checkpoint = storage.lock_record().unwrap();
            std::thread::scope(|scope| {
                let _reader = scope.spawn(|| {
                    let business = storage.enter().unwrap();
                    assert!(matches!(
                        storage.record_lock.try_lock(),
                        Err(std::sync::TryLockError::WouldBlock)
                    ));
                    drop(business);
                    assert!(storage.gate.try_write().is_err());
                });
            });
        }
        assert!(storage.record_lock.try_lock().is_ok());
        assert!(storage.gate.try_write().is_ok());
    }
}

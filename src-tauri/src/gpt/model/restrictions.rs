//! 只持有本进程已经核实的异常。没有本地异常时，分页不产生额外查询。
use super::{
    Account, AccountList, CommitError, Database, Kind, OfficialRejection, PendingTask, Row,
    SkipReason, Status, TokenCheck, R,
};
use crate::gpt::TaskResult;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{Mutex, MutexGuard},
};

enum Decision {
    Official(OfficialRejection, Option<TokenCheck>),
    Invalid,
}

impl Decision {
    fn status(&self) -> Status {
        match self {
            Self::Official(..) => Status::OfficialDisabled,
            Self::Invalid => Status::Retired,
        }
    }
}

struct Restriction {
    kind: Kind,
    key: [u8; 32],
    at: u64,
    decision: Decision,
}

impl Restriction {
    fn apply(&self, account: &mut Account) -> R<()> {
        match &self.decision {
            Decision::Official(reason, check) => {
                if let Some(check) = check {
                    account.record_precheck(check);
                }
                account.reject_official(*reason, self.at);
            }
            Decision::Invalid => account.invalidate(self.kind, self.at),
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Changes {
    pending: BTreeMap<String, Restriction>,
    pub(super) isolated: BTreeSet<String>,
}

impl Changes {
    // None 表示隔离，不属于任何可筛选的账号状态。
    pub(super) fn targets(&self) -> impl Iterator<Item = (&str, Option<Status>)> {
        self.pending
            .iter()
            .map(|(id, item)| (id.as_str(), Some(item.decision.status())))
            .chain(self.isolated.iter().map(|id| (id.as_str(), None)))
    }
}

#[derive(Default)]
pub(in crate::gpt) struct Restrictions {
    changes: Mutex<Changes>,
    search: super::storage::SearchCount,
}

impl Restrictions {
    fn changes(&self) -> MutexGuard<'_, Changes> {
        self.changes.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn save(
        &self,
        pending: PendingTask,
        reason: OfficialRejection,
        at: u64,
        check: Option<TokenCheck>,
        commit: impl FnOnce(PendingTask, &dyn Fn(&mut Account) -> R<()>) -> Result<(), CommitError>,
    ) -> R<TaskResult> {
        let saved = self.persist(pending, Decision::Official(reason, check), at, commit)?;
        Ok(TaskResult::official(reason, at, saved))
    }

    pub fn save_invalid(
        &self,
        pending: PendingTask,
        at: u64,
        commit: impl FnOnce(PendingTask, &dyn Fn(&mut Account) -> R<()>) -> Result<(), CommitError>,
    ) -> R<TaskResult> {
        let kind = pending.kind();
        let saved = self.persist(pending, Decision::Invalid, at, commit)?;
        Ok(TaskResult::invalid(kind, saved))
    }

    fn persist(
        &self,
        pending: PendingTask,
        decision: Decision,
        at: u64,
        commit: impl FnOnce(PendingTask, &dyn Fn(&mut Account) -> R<()>) -> Result<(), CommitError>,
    ) -> R<bool> {
        let (id, kind, key) = pending.restriction_key();
        let id = id.to_owned();
        let entry = Restriction {
            kind,
            key,
            at,
            decision,
        };
        match commit(pending, &|a| entry.apply(a)) {
            Ok(()) => Ok(true),
            Err(CommitError::Stale) => Err(CommitError::Stale.into()),
            Err(CommitError::Storage(_)) => {
                self.changes().pending.insert(id, entry);
                Ok(false)
            }
        }
    }

    pub fn isolate(&self, id: &str) {
        self.changes().isolated.insert(id.to_owned());
    }

    pub fn skip(&self, id: &str) -> Option<SkipReason> {
        let changes = self.changes();
        if changes.isolated.contains(id) {
            return Some(SkipReason::Damaged);
        }
        changes.pending.get(id).map(|r| match r.decision {
            Decision::Official(..) => SkipReason::OfficialDisabled,
            Decision::Invalid => SkipReason::Retired,
        })
    }

    pub fn ensure_editable(&self, id: &str) -> R<()> {
        match self.skip(id) {
            Some(SkipReason::OfficialDisabled) => Err("官方禁用状态未保存，仅可重新登录".into()),
            Some(SkipReason::Retired) => Err("停用状态未保存，仅可重新登录".into()),
            Some(_) => Err("账号资料异常，已隔离".into()),
            None => Ok(()),
        }
    }

    pub fn page(&self, path: &Path, query: super::PageQuery, read_only: bool) -> R<AccountList> {
        let mut changes = self.changes();
        if query.recheck && !changes.isolated.is_empty() {
            Database::recheck_isolated(path, &mut changes.isolated)?;
        }
        if changes.pending.is_empty() && changes.isolated.is_empty() {
            drop(changes);
            if read_only || query.recheck || query.query.trim().is_empty() {
                return Database::page(path, query, read_only);
            }
            return Database::page_in_scope(path, query, read_only, None, Some(&self.search));
        }
        let mut page = Database::page_in_scope(path, query, read_only, Some(&changes), None)?;
        for row in &mut page.accounts {
            let Row::Normal {
                info, has_session, ..
            } = row
            else {
                continue;
            };
            let Some(result) = changes.pending.get(&info.id) else {
                continue;
            };
            info.status = result.decision.status();
            match result.decision {
                Decision::Official(reason, _) => {
                    info.official_unsaved = true;
                    info.official_reason = Some(reason);
                    info.official_at = Some(result.at);
                }
                Decision::Invalid => {
                    info.retirement_unsaved = true;
                    *has_session = false;
                    info.renewable = false;
                    info.expires_at = 0;
                }
            }
            // 数据库里预写的中断标记已经过时，保留上次确认值和时间。
            match result.kind {
                Kind::Login => info.login_error.clear(),
                Kind::Token => info.token.error.clear(),
                Kind::Trial => info.trial.error.clear(),
            }
        }
        Ok(page)
    }

    // 只在用户重新登录或更正资料时补存。补存失败不能继续，版本不符时丢弃旧结论。
    pub fn retry(&self, path: &Path, id: &str) -> R<()> {
        let mut changes = self.changes();
        if changes.isolated.contains(id) {
            return Err("账号资料异常，已隔离".into());
        }
        let Some(result) = changes.pending.get(id) else {
            return Ok(());
        };
        let saved = PendingTask::for_restriction_retry(path, id, result.kind, result.key)
            .and_then(|task| task.finish(path, |a| result.apply(a)));
        if matches!(saved, Ok(()) | Err(CommitError::Stale)) {
            changes.pending.remove(id);
        }
        saved.map_err(String::from)
    }
}

//! 合并当前进程的限制和持久化的退出待办。无待办时分页不产生额外查询。
use super::storage::logout::{self, Receipt};
use super::{
    Account, AccountList, BatchScope, CommitError, Database, Kind, OfficialRejection, PendingTask,
    Row, ScopeSelection, SkipReason, Status, TokenCheck, R,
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
    logout: BTreeMap<String, Receipt>,
    restored: bool,
    pub(super) isolated: BTreeSet<String>,
}

impl Changes {
    pub(super) fn unavailable_for_selection(&self, id: &str) -> bool {
        self.pending.contains_key(id)
            || self.isolated.contains(id)
            || self.logout.get(id).is_some_and(|r| r.accepted)
    }

    pub(super) fn empty(&self) -> bool {
        self.logout.is_empty() && self.pending.is_empty() && self.isolated.is_empty()
    }

    pub(super) fn restore_on(&mut self, conn: &rusqlite::Connection) -> R<()> {
        if !self.restored {
            self.logout = Receipt::load_on(conn)?;
            self.restored = true;
        }
        Ok(())
    }

    // None 表示隔离，不属于任何可筛选的账号状态。
    pub(super) fn targets(&self) -> impl Iterator<Item = (&str, Option<Status>)> {
        self.pending
            .iter()
            .map(|(id, item)| (id.as_str(), Some(item.decision.status())))
            .chain(
                self.logout
                    .iter()
                    .filter(|(_, r)| r.accepted)
                    .map(|(id, _)| (id.as_str(), Some(Status::Pending))),
            )
            .chain(self.isolated.iter().map(|id| (id.as_str(), None)))
    }
}

#[derive(Default)]
pub(in crate::gpt) struct Restrictions {
    changes: Mutex<Changes>,
    search: super::storage::SearchCount,
    roster: super::storage::RosterCache,
}

impl Restrictions {
    fn changes(&self) -> MutexGuard<'_, Changes> {
        self.changes.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn preview_roster(&self, path: &Path, scope: BatchScope) -> R<serde_json::Value> {
        self.roster.preview(path, scope, &self.changes())
    }

    pub fn batch_selection(
        &self,
        path: &Path,
        scope: BatchScope,
        kind: Kind,
        collect: bool,
    ) -> R<ScopeSelection> {
        Database::batch_selection(
            path,
            scope,
            kind,
            &self.changes(),
            collect,
            Some(&self.roster),
        )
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
        Ok(TaskResult::invalid(kind, saved, at))
    }

    pub fn restored(&self) -> bool {
        self.changes().restored
    }

    // 待核对的退出请求也暂停订阅。仅传递有待办或隔离记录的少量编号。
    pub fn subscription_exclusions(&self) -> Vec<String> {
        let changes = self.changes();
        changes
            .pending
            .keys()
            .chain(changes.logout.keys())
            .chain(changes.isolated.iter())
            .cloned()
            .collect()
    }

    pub fn restore(&self, path: &Path) -> R<()> {
        let mut changes = self.changes();
        if !changes.restored {
            changes.logout = Receipt::load(path)?;
            changes.restored = true;
        }
        Ok(())
    }

    pub fn followups(&self, path: &Path, page: usize) -> R<serde_json::Value> {
        logout::page(path, &self.changes().logout, page)
    }

    pub fn remember_logout(&self, id: &str, receipt: Receipt) {
        self.changes().logout.insert(id.to_owned(), receipt);
    }

    pub fn logout_count(&self) -> usize {
        self.changes().logout.len()
    }

    pub fn forget_logout(&self, id: &str) {
        self.changes().logout.remove(id);
    }

    pub fn awaiting_review(&self, id: &str, operation: Option<&str>) -> bool {
        self.changes().logout.get(id).is_some_and(|receipt| {
            !receipt.accepted && operation.is_none_or(|op| op == receipt.operation)
        })
    }

    pub fn reviewed(&self, path: &Path, id: &str) -> R<()> {
        let mut changes = self.changes();
        let Some(receipt) = changes.logout.get(id) else {
            return Ok(());
        };
        if receipt.accepted {
            return Err("请先处理本机清理".into());
        }
        match receipt.record(path, id) {
            Ok(()) | Err(CommitError::Stale) => {}
            Err(e) => return Err(e.into()),
        }
        changes.logout.remove(id);
        Ok(())
    }

    pub fn retry_logout(&self, path: &Path, id: &str, operation: &str) -> Result<(), CommitError> {
        let mut changes = self.changes();
        let receipt = changes
            .logout
            .get(id)
            .filter(|item| item.accepted && item.operation == operation)
            .ok_or(CommitError::Stale)?;
        let saved = receipt.clean(path, id);
        if matches!(saved, Ok(()) | Err(CommitError::Stale)) {
            changes.logout.remove(id);
        }
        saved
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
            Ok(()) => {
                self.forget_logout(&id);
                Ok(true)
            }
            Err(CommitError::Stale) => Err(CommitError::Stale.into()),
            Err(CommitError::Storage(_)) => {
                let mut changes = self.changes();
                changes.logout.remove(&id);
                changes.pending.insert(id, entry);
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
        if changes.logout.get(id).is_some_and(|r| r.accepted) {
            return Some(SkipReason::LoginRequired);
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
            Some(SkipReason::LoginRequired) => Err("退出状态未保存，请先保存或重新登录".into()),
            Some(_) => Err("账号资料异常，已隔离".into()),
            None => Ok(()),
        }
    }

    pub fn page(&self, path: &Path, query: super::PageQuery, read_only: bool) -> R<AccountList> {
        let mut changes = self.changes();
        if query.recheck && !changes.isolated.is_empty() {
            Database::recheck_isolated(path, &mut changes.isolated)?;
        }
        let search = (!read_only && !query.recheck && !query.query.trim().is_empty())
            .then_some(&self.search);
        if changes.restored && changes.empty() {
            drop(changes);
            return if search.is_none() && query.review_scope.is_none() {
                Database::page(path, query, read_only)
            } else {
                Database::page_in_scope(path, query, read_only, None, search, Some(&self.roster))
            };
        }
        // 冷启动时让待办和第一页共用连接、事务与快照。
        let mut page = Database::page_in_scope(
            path,
            query,
            read_only,
            Some(&mut changes),
            search,
            Some(&self.roster),
        )?;
        if changes.empty() {
            return Ok(page);
        }
        page.logout_count = changes.logout.len();
        for row in &mut page.accounts {
            let Row::Normal {
                info, has_session, ..
            } = row
            else {
                continue;
            };
            if changes.logout.contains_key(&info.id) || changes.pending.contains_key(&info.id) {
                page.subscriptions
                    .get_or_insert_with(Default::default)
                    .suspend(&info.id);
            }
            if changes.logout.get(&info.id).is_some_and(|r| r.accepted) {
                info.status = Status::Pending;
                info.logout_unsaved = true;
                *has_session = false;
                info.renewable = false;
                info.expires_at = 0;
                continue;
            }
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
                    info.token = super::History {
                        value: Some(false),
                        checked_at: result.at,
                        attempted_at: result.at,
                        ..Default::default()
                    };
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

    // 补存只写本地。失败不能继续使用旧授权，版本不符时丢弃旧结论。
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

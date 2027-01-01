use crate::{icloud, id, import, jobs, receive, schedule, storage, Mailbox, Result, MAX_PACKAGE};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

/// 文件路径始终由原生选择器给出，前端不提供路径。
pub trait Files {
    fn pick(&self) -> std::result::Result<Option<Vec<u8>>, String>;
    fn save(&self, name: &str, contents: &[u8]) -> std::result::Result<bool, String>;
}
#[derive(Default)]
pub(crate) struct PreviewSlot {
    pub(crate) latest: String,
    pub(crate) pending: Option<icloud::Pending>,
    pub(crate) current: Option<Preview>,
    active_cloud: std::collections::HashSet<String>,
    pub(crate) renewing: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum CloudRequest {
    Login,
    Verify,
    Pull,
}

impl PreviewSlot {
    // 仅手动登录可替代旧会话。拉取与创建复用本轮正在更新的凭据。
    fn begin_cloud(&mut self, account: &str, login: bool) -> bool {
        if self.active_cloud.contains(account) {
            return false;
        }
        if login && self.renewing.as_deref() == Some(account) {
            self.renewing = None;
        }
        self.active_cloud.insert(account.to_owned())
    }

    pub(crate) fn can_renew(&self, account: &str) -> bool {
        !self.active_cloud.contains(account)
            && !self
                .pending
                .as_ref()
                .is_some_and(|p| p.for_account(account))
    }
}

// 拉取命令仅接受目标账户与请求号，拒绝旧登录参数和凭据。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PullRequest {
    account_id: String,
    request_id: String,
}

pub(crate) struct Preview {
    id: String,
    created: Instant,
    payload: PreviewData,
}
enum PreviewData {
    Import {
        data: Vec<u8>,
        summary: Value,
        rows: import::Rows,
    },
    Cloud(icloud::Plan),
}
const SYNC_EXPIRED: &str = "隐私邮箱预览已失效，请重新拉取";
const PREVIEW_EXPIRED: &str = "预览已失效，请重新选择资料包";

impl Preview {
    fn expired(&self) -> bool {
        self.created.elapsed() >= Duration::from_secs(600)
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum AddMode {
    Later,
    Verify,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum AuthOperation {
    Test,
    Update,
}

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Command {
    DashboardSummary(crate::dashboard::Summary),
    DashboardAddresses(crate::dashboard::Addresses),
    Snapshot {
        #[serde(default)]
        summary_only: bool,
        #[serde(default)]
        known_aliases: Option<storage::KnownAliases>,
    },
    PreviewReceiveRoute {
        source_id: String,
        target_id: String,
    },
    ApplyReceiveRoute {
        source_id: String,
        target_id: String,
        token: String,
        request_id: String,
    },
    ReceiveRouteStatus {
        request_id: Option<String>,
        route_id: Option<i64>,
    },
    ResumeRearchive {
        route_id: i64,
    },
    UnreadCounts {
        alias_ids: Vec<String>,
    },
    JobDetail {
        job_id: String,
        #[serde(default)]
        alias_id: Option<String>,
        #[serde(default)]
        offset: u32,
    },
    ReleaseJobDetail {
        job_id: String,
    },
    ReceiptAddresses {
        job_id: String,
        #[serde(default)]
        include_first_page: bool,
        #[serde(default)]
        query: String,
        #[serde(default)]
        offset: u32,
        limit: Option<u32>,
    },
    SaveAccount(storage::Account),
    AddAccount {
        mode: AddMode,
        request_id: Option<String>,
        secret: Option<String>,
        #[serde(flatten)]
        account: storage::Account,
    },
    Add163 {
        #[serde(default = "id")]
        request_id: String,
        email: String,
        #[serde(default)]
        label: String,
        secret: String,
    },
    SaveAlias(storage::Alias),
    AliasRemovalPreview {
        items: Vec<storage::Edit>,
    },
    RemoveAliases {
        items: Vec<receive::delete::Removal>,
    },
    Change {
        items: Vec<storage::Edit>,
        operation: String,
    },
    Authorize {
        account_id: String,
        revision: Option<i64>,
        operation: Option<AuthOperation>,
        channel: String,
        #[serde(default)]
        secret: String,
    },
    ResetCursor {
        account_id: String,
        revision: Option<i64>,
        uid_validity: u32,
        next_uid: u32,
    },
    Messages {
        alias_id: String,
        job_id: Option<String>,
        #[serde(default)]
        query: String,
        #[serde(default)]
        unread_only: bool,
        #[serde(default)]
        gpt_only: bool,
        #[serde(default)]
        offset: u32,
        limit: Option<u32>,
    },
    Detail {
        alias_id: String,
        message_id: String,
    },
    DeleteMessages {
        alias_id: String,
        message_ids: Vec<String>,
    },
    SavePart {
        alias_id: String,
        message_id: String,
        #[serde(default)]
        part_id: String,
    },
    Receive {
        alias_id: String,
        request_id: String,
        expected_receiver_id: Option<String>,
    },
    WaitForMail {
        alias_id: String,
        request_id: String,
        started_at: i64,
        expected_receiver_id: Option<String>,
    },
    Cancel {
        job_id: String,
    },
    Create {
        account_id: String,
        label: String,
        count: u32,
        request_id: String,
    },
    SchedulePreview {
        cron: String,
        zone: String,
    },
    SaveSchedule(schedule::Rule),
    DeleteSchedule {
        account_id: String,
        revision: i64,
    },
    ImportPreview,
    ImportPage {
        preview_id: String,
        filter: String,
        offset: u32,
    },
    ImportCancel {
        preview_id: String,
    },
    ImportApply {
        preview_id: String,
        request_id: String,
    },
    IcloudLogin {
        account_id: String,
        login: icloud::Login,
        request_id: String,
    },
    SyncPreview(PullRequest),
    CancelSync {
        request_id: String,
    },
    SyncApply {
        preview_id: String,
    },
}

impl Mailbox {
    pub fn handle(self: &Arc<Self>, request: Value, files: &dyn Files) -> Result<Value> {
        let _permit = self.enter_request()?;
        let cmd: Command =
            serde_json::from_value(request).map_err(|_| "邮箱操作参数不完整或格式错误")?;
        use Command::*;
        if self.read_only
            && !matches!(
                cmd,
                Snapshot { .. }
                    | DashboardSummary(_)
                    | DashboardAddresses(_)
                    | PreviewReceiveRoute { .. }
                    | ReceiveRouteStatus { .. }
                    | UnreadCounts { .. }
                    | JobDetail { .. }
                    | ReleaseJobDetail { .. }
                    | ReceiptAddresses { .. }
                    | Messages { .. }
                    | Detail { .. }
                    | SavePart { .. }
                    | SchedulePreview { .. }
            )
        {
            return Err("当前窗口只读，请在主窗口操作".into());
        }
        match cmd {
            DashboardSummary(request) => self.dashboard_summary(request),
            DashboardAddresses(request) => self.dashboard_addresses(request),
            PreviewReceiveRoute {
                source_id,
                target_id,
            } => self.read(|db| crate::routing::preview(db, &source_id, &target_id)),
            ApplyReceiveRoute {
                source_id,
                target_id,
                token,
                request_id,
            } => self.apply_receive_route(&source_id, &target_id, &token, &request_id),
            ReceiveRouteStatus {
                request_id,
                route_id,
            } => self.read(|db| crate::routing::status(db, request_id.as_deref(), route_id)),
            ResumeRearchive { route_id } => self.resume_rearchive(route_id),
            Snapshot {
                summary_only,
                known_aliases,
            } => {
                let mut snapshot = self.read(|db| {
                    storage::snapshot(db, self.read_only, summary_only, known_aliases)
                })?;
                if let Some(rows) = snapshot["jobs"].as_array_mut() {
                    self.attach_progress(rows);
                }
                Ok(snapshot)
            }
            UnreadCounts { alias_ids } => self.read(|db| storage::unread_counts(db, &alias_ids)),
            JobDetail {
                job_id,
                alias_id,
                offset,
            } => self.read(|db| jobs::detail(db, &job_id, alias_id.as_deref(), offset)),
            // 临时读连接随导入结束释放。主连接上的索引也必须清理。
            ReleaseJobDetail { job_id } => jobs::release_detail(&*self.db()?, &job_id),
            ReceiptAddresses {
                job_id,
                include_first_page,
                query,
                offset,
                limit,
            } => self.read(|db| {
                receive::receipt_addresses(
                    db,
                    &job_id,
                    &query,
                    offset,
                    limit.unwrap_or(50).clamp(1, 50),
                    include_first_page,
                )
            }),
            SaveAccount(a) => storage::save_account(&mut *self.db()?, a),
            AddAccount {
                account,
                mode,
                request_id,
                secret,
            } => {
                let secret = secret.map(Zeroizing::new);
                let verification = match (mode, request_id, secret) {
                    (AddMode::Later, None, None) => None,
                    (AddMode::Verify, Some(id), Some(secret)) => Some((id, secret)),
                    _ => return Err("请确认邮箱添加方式和验证参数".into()),
                };
                self.add_account(account, verification)
            }
            Add163 {
                request_id,
                email,
                label,
                secret,
            } => self.add_163(&request_id, &email, label, Zeroizing::new(secret)),
            SaveAlias(a) => storage::save_alias(&mut *self.db()?, a),
            AliasRemovalPreview { items } => self.read(|db| receive::delete::preview(db, &items)),
            RemoveAliases { items } => receive::delete::remove(self, &items),
            Change { items, operation } => storage::change(&mut *self.db()?, &items, &operation),
            Authorize {
                account_id,
                channel,
                secret,
                revision,
                operation,
            } => {
                let secret = Zeroizing::new(secret);
                if let Some(op) = operation {
                    if channel != "IMAP" || revision.is_none() {
                        return Err("请刷新后再操作收件授权".into());
                    }
                    match op {
                        AuthOperation::Update if secret.trim().is_empty() => {
                            return Err("请填写新的收件授权".into())
                        }
                        AuthOperation::Test if !secret.is_empty() => {
                            return Err("测试仅使用已保存的授权".into())
                        }
                        _ => (),
                    }
                }
                self.authorize(&account_id, &channel, secret, None, revision)
            }
            ResetCursor {
                account_id,
                revision,
                uid_validity,
                next_uid,
            } => self.authorize(
                &account_id,
                "IMAP",
                Zeroizing::new(String::new()),
                Some((uid_validity, next_uid)),
                revision,
            ),
            Messages {
                alias_id,
                job_id,
                query,
                unread_only,
                gpt_only,
                offset,
                limit,
            } => self.read(|db| {
                receive::messages(
                    db,
                    &alias_id,
                    job_id.as_deref(),
                    &query,
                    unread_only,
                    gpt_only,
                    (offset, limit.unwrap_or(30).clamp(1, 100)),
                )
            }),
            Detail {
                alias_id,
                message_id,
            } => self.detail(&alias_id, &message_id),
            DeleteMessages {
                alias_id,
                message_ids,
            } => receive::delete_messages(&mut *self.db()?, &alias_id, &message_ids),
            SavePart {
                alias_id,
                message_id,
                part_id,
            } => self.save_part(&alias_id, &message_id, &part_id, files),
            Receive {
                alias_id,
                request_id,
                expected_receiver_id,
            } => self.submit(
                jobs::Work::Receive { alias_id },
                request_id,
                expected_receiver_id.as_deref(),
            ),
            WaitForMail {
                alias_id,
                request_id,
                started_at,
                expected_receiver_id,
            } => self.submit(
                jobs::Work::Wait {
                    alias_id,
                    started_at,
                },
                request_id,
                expected_receiver_id.as_deref(),
            ),
            Create {
                account_id,
                label,
                count,
                request_id,
            } => self.submit(
                jobs::Work::Create {
                    account_id,
                    label,
                    count,
                },
                request_id,
                None,
            ),
            Cancel { job_id } => self.cancel(&job_id),
            SchedulePreview { cron, zone } => schedule::preview(&cron, &zone),
            SaveSchedule(rule) => schedule::save(&mut *self.db()?, rule),
            DeleteSchedule {
                account_id,
                revision,
            } => schedule::remove(&*self.db()?, &account_id, revision),
            ImportPreview => {
                // 先登记请求顺序。文件选择和解析期间不持锁，较早的请求不能覆盖新预览。
                let key = id();
                self.preview.lock().map_err(|_| "预览不可用")?.latest = key.clone();
                let Some(data) = files.pick()? else {
                    return Ok(json!({"cancelled":true}));
                };
                if self.preview.lock().map_err(|_| "预览不可用")?.latest != key {
                    return Err(PREVIEW_EXPIRED.into());
                }
                if data.len() as u64 > MAX_PACKAGE {
                    return Err("资料包超过 32 MiB，请按主邮箱分包".into());
                }
                let input = import::prepare(&data)?;
                let (mut summary, rows) = match self.import_reader(&input) {
                    Some(reader) => import::preview_prepared(&reader, &input)?,
                    None => import::preview_prepared(&*self.db()?, &input)?,
                };
                drop(input);
                if summary["alreadyImported"] == true {
                    return Ok(summary);
                }
                summary["rows"] = rows.page("", 0)?;
                let guard = json!({"digest":summary["digest"],"snapshot":summary["snapshot"]});
                self.set_preview(
                    key,
                    PreviewData::Import {
                        data,
                        summary: guard,
                        rows,
                    },
                    summary,
                )
            }
            ImportPage {
                preview_id,
                filter,
                offset,
            } => {
                let slot = self.preview.lock().map_err(|_| "预览不可用")?;
                let p = slot
                    .current
                    .as_ref()
                    .filter(|p| p.id == preview_id && !p.expired())
                    .ok_or(PREVIEW_EXPIRED)?;
                match &p.payload {
                    PreviewData::Import { rows, .. } => Ok(rows.page(&filter, offset as usize)?),
                    PreviewData::Cloud(plan) => plan.page(&filter, offset as usize),
                }
            }
            ImportCancel { preview_id } => {
                self.take_preview(&preview_id)?;
                Ok(Value::Null)
            }
            ImportApply {
                preview_id,
                request_id,
            } => {
                let p = self
                    .take_preview(&preview_id)?
                    .filter(|p| !p.expired())
                    .ok_or(PREVIEW_EXPIRED)?;
                let PreviewData::Import {
                    data,
                    summary,
                    rows,
                } = p.payload
                else {
                    return Err(PREVIEW_EXPIRED.into());
                };
                drop(rows);
                let input = import::prepare(&data)?;
                drop(data);
                let _lease = self.serve_import_reads(self.import_reader(&input))?;
                let mut db = self.db()?;
                if db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM mail_job WHERE state IN ('RUNNING','QUEUED'))",
                    [],
                    |r| r.get::<_, bool>(0),
                )? {
                    return Err("请等待邮箱任务完成后重新预览并导入".into());
                }
                Ok(import::apply_prepared(
                    &mut db,
                    &input,
                    &request_id,
                    &summary,
                )?)
            }
            IcloudLogin {
                account_id,
                request_id,
                login,
            } => {
                let kind = if matches!(&login, icloud::Login::Verify { .. }) {
                    CloudRequest::Verify
                } else {
                    CloudRequest::Login
                };
                self.with_cloud(&account_id, &request_id, kind, |target, key, stopped| {
                    self.cloud_login(&target, &key, login, stopped)
                })
            }
            SyncPreview(PullRequest {
                account_id,
                request_id,
            }) => self.with_cloud(
                &account_id,
                &request_id,
                CloudRequest::Pull,
                |target, key, stopped| match self.cloud_pull(&target, &request_id, stopped)? {
                    icloud::Outcome::Prompt(next) => Ok(next),
                    icloud::Outcome::List(data) => Ok(self
                        .cloud_preview(target, key, data)
                        .unwrap_or_else(icloud::list_error)),
                },
            ),
            CancelSync { request_id } => {
                let mut slot = self.preview.lock().map_err(|_| "预览不可用")?;
                if slot.latest == sync_key(&request_id)? {
                    slot.latest.clear();
                    slot.pending = None;
                }
                Ok(Value::Null)
            }
            SyncApply { preview_id } => {
                let p = self
                    .take_preview(&preview_id)?
                    .filter(|p| !p.expired())
                    .ok_or(SYNC_EXPIRED)?;
                let PreviewData::Cloud(plan) = p.payload else {
                    return Err(SYNC_EXPIRED.into());
                };
                plan.apply(&mut *self.db()?)
            }
        }
    }
    pub(crate) fn with_cloud_creation<T>(
        &self,
        account: &str,
        action: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        {
            let mut slot = self.preview.lock().map_err(|_| SYNC_EXPIRED)?;
            if !slot.begin_cloud(account, false) {
                return Err("此账户正在登录、拉取或创建隐私邮箱，请稍后再试".into());
            }
        }
        let result = action();
        self.preview
            .lock()
            .map_err(|_| SYNC_EXPIRED)?
            .active_cloud
            .remove(account);
        result
    }
    /// 每个主邮箱只允许一个登录、拉取或创建请求。网络期间不持有邮箱库或预览锁。
    pub(crate) fn with_cloud(
        &self,
        account: &str,
        request: &str,
        kind: CloudRequest,
        action: impl FnOnce(icloud::Owner, String, &dyn Fn() -> bool) -> Result<Value>,
    ) -> Result<Value> {
        let key = sync_key(request)?;
        let target = self.read(|db| icloud::owner(db, account))?;
        {
            let mut slot = self.preview.lock().map_err(|_| SYNC_EXPIRED)?;
            if !slot.begin_cloud(account, kind != CloudRequest::Pull) {
                return Err("此账户正在登录或拉取隐私邮箱，请等待当前操作结束".into());
            }
            if kind != CloudRequest::Verify {
                slot.latest = key.clone();
                slot.pending = None;
                if matches!(&slot.current,
                    Some(Preview { payload: PreviewData::Cloud(plan), .. })
                        if plan.account_id() == account
                ) {
                    slot.current = None;
                }
            }
        }
        let stopped = || {
            self.paused.load(std::sync::atomic::Ordering::SeqCst)
                || self.preview.lock().map_or(true, |slot| slot.latest != key)
        };
        let result = action(target, key.clone(), &stopped);
        let mut slot = self.preview.lock().map_err(|_| SYNC_EXPIRED)?;
        slot.active_cloud.remove(account);
        if slot.latest == key && slot.pending.is_none() {
            slot.latest.clear();
        }
        result
    }

    pub(crate) fn cloud_preview(
        &self,
        target: icloud::Owner,
        key: String,
        data: Vec<u8>,
    ) -> Result<Value> {
        let aliases = icloud::parse(&data)?;
        drop(data);
        let db = self.db()?;
        let plan = icloud::Plan::new(&db, target, aliases)?;
        let mut summary = plan.summary();
        summary["rows"] = plan.page("", 0)?;
        let mut slot = self.preview.lock().map_err(|_| SYNC_EXPIRED)?;
        if slot.latest != key || self.paused.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(SYNC_EXPIRED.into());
        }
        // 仅在有效清单可以交付时记录完成时间，预览取消不会写入任何地址。
        let pulled = crate::now();
        db.execute(
            "UPDATE mail_auth SET last_pull_at=? WHERE account_id=? AND channel='SERVICE'",
            rusqlite::params![pulled, plan.account_id()],
        )?;
        summary["lastPullAt"] = json!(pulled);
        Ok(Self::publish_preview(
            &mut slot,
            PreviewData::Cloud(plan),
            summary,
        ))
    }

    fn set_preview(&self, key: String, payload: PreviewData, summary: Value) -> Result<Value> {
        let mut slot = self.preview.lock().map_err(|_| "预览不可用")?;
        if slot.latest != key {
            return Err("已有新的预览请求，本次操作已取消".into());
        }
        Ok(Self::publish_preview(&mut slot, payload, summary))
    }
    fn publish_preview(slot: &mut PreviewSlot, payload: PreviewData, mut summary: Value) -> Value {
        // 请求号只用于终止正在等待的窗口，不能作为提交预览的凭据。
        slot.latest.clear();
        let preview_id = id();
        summary["previewId"] = json!(preview_id);
        slot.current = Some(Preview {
            id: preview_id,
            created: Instant::now(),
            payload,
        });
        summary
    }
    fn take_preview(&self, id: &str) -> Result<Option<Preview>> {
        let mut slot = self.preview.lock().map_err(|_| "预览不可用")?;
        Ok(if slot.current.as_ref().is_some_and(|p| p.id == id) {
            slot.current.take()
        } else {
            None
        })
    }
    pub(crate) fn expire_preview(&self) {
        if let Ok(mut slot) = self.preview.lock() {
            if slot.pending.as_ref().is_some_and(icloud::Pending::expired) {
                slot.pending = None;
            }
            if slot.current.as_ref().is_some_and(Preview::expired) {
                slot.current.take();
            }
        }
    }
}

fn sync_key(request: &str) -> Result<String> {
    let request = uuid::Uuid::try_parse(request).map_err(|_| "iCloud 请求编号无效")?;
    Ok(format!("icloud:{request}"))
}

#[cfg(test)]
#[test]
fn idle_ticks_expire_a_preview_even_without_active_schedules() {
    let (_dir, m, _, _) = crate::tests::setup();
    m.tick().unwrap();
    m.preview.lock().unwrap().current = Some(Preview {
        id: id(),
        created: Instant::now() - Duration::from_secs(600),
        payload: PreviewData::Import {
            data: Vec::new(),
            summary: Value::Null,
            rows: import::Rows::default(),
        },
    });
    m.tick().unwrap();
    assert!(m.preview.lock().unwrap().current.is_none());
}

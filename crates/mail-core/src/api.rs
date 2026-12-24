use crate::{id, import, jobs, receive, schedule, storage, Mailbox, Result, MAX_PACKAGE};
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
    latest: String,
    pub(crate) current: Option<Preview>,
}

pub(crate) struct Preview {
    id: String,
    created: Instant,
    data: Vec<u8>,
    summary: Value,
    rows: import::Rows,
}
const PREVIEW_EXPIRED: &str = "预览已失效，请重新选择资料包";

impl Preview {
    fn expired(&self) -> bool {
        self.created.elapsed() >= Duration::from_secs(600)
    }
}
#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Command {
    Snapshot {
        #[serde(default)]
        summary_only: bool,
        #[serde(default)]
        known_aliases: Option<storage::KnownAliases>,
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
    SaveAccount(storage::Account),
    Add163 {
        #[serde(default = "id")]
        request_id: String,
        email: String,
        #[serde(default)]
        label: String,
        secret: String,
    },
    SaveAlias(storage::Alias),
    Change {
        items: Vec<storage::Edit>,
        operation: String,
    },
    Authorize {
        account_id: String,
        channel: String,
        #[serde(default)]
        secret: String,
    },
    ResetCursor {
        account_id: String,
        uid_validity: u32,
        next_uid: u32,
    },
    Messages {
        alias_id: String,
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
    SavePart {
        alias_id: String,
        message_id: String,
        #[serde(default)]
        part_id: String,
    },
    Receive {
        alias_id: String,
        request_id: String,
    },
    WaitForMail {
        alias_id: String,
        request_id: String,
        started_at: i64,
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
    SyncPreview,
    SyncApply,
}

impl Mailbox {
    pub fn handle(self: &Arc<Self>, request: Value, files: &dyn Files) -> Result<Value> {
        let _permit = self.enter()?;
        let cmd: Command =
            serde_json::from_value(request).map_err(|_| "邮箱操作参数不完整或格式错误")?;
        use Command::*;
        if self.read_only
            && !matches!(
                cmd,
                Snapshot { .. }
                    | UnreadCounts { .. }
                    | JobDetail { .. }
                    | ReleaseJobDetail { .. }
                    | Messages { .. }
                    | Detail { .. }
                    | SavePart { .. }
                    | SchedulePreview { .. }
            )
        {
            return Err("当前窗口只读，请在主窗口操作".into());
        }
        match cmd {
            Snapshot {
                summary_only,
                known_aliases,
            } => self.read(|db| storage::snapshot(db, self.read_only, summary_only, known_aliases)),
            UnreadCounts { alias_ids } => self.read(|db| storage::unread_counts(db, &alias_ids)),
            JobDetail {
                job_id,
                alias_id,
                offset,
            } => self.read(|db| jobs::detail(db, &job_id, alias_id.as_deref(), offset)),
            // 临时读连接随导入结束释放。主连接上的索引也必须清理。
            ReleaseJobDetail { job_id } => jobs::release_detail(&*self.db()?, &job_id),
            SaveAccount(a) => storage::save_account(&mut *self.db()?, a),
            Add163 {
                request_id,
                email,
                label,
                secret,
            } => self.add_163(&request_id, &email, label, Zeroizing::new(secret)),
            SaveAlias(a) => storage::save_alias(&mut *self.db()?, a),
            Change { items, operation } => storage::change(&mut *self.db()?, &items, &operation),
            Authorize {
                account_id,
                channel,
                secret,
            } => self.authorize(&account_id, &channel, Zeroizing::new(secret), None),
            ResetCursor {
                account_id,
                uid_validity,
                next_uid,
            } => self.authorize(
                &account_id,
                "IMAP",
                Zeroizing::new(String::new()),
                Some((uid_validity, next_uid)),
            ),
            Messages {
                alias_id,
                query,
                unread_only,
                gpt_only,
                offset,
                limit,
            } => self.read(|db| {
                receive::messages(
                    db,
                    &alias_id,
                    &query,
                    unread_only,
                    gpt_only,
                    offset,
                    limit.unwrap_or(30).clamp(1, 100),
                )
            }),
            Detail {
                alias_id,
                message_id,
            } => self.detail(&alias_id, &message_id),
            SavePart {
                alias_id,
                message_id,
                part_id,
            } => self.save_part(&alias_id, &message_id, &part_id, files),
            Receive {
                alias_id,
                request_id,
            } => self.submit(jobs::Work::Receive { alias_id }, request_id),
            WaitForMail {
                alias_id,
                request_id,
                started_at,
            } => self.submit(
                jobs::Work::Wait {
                    alias_id,
                    started_at,
                },
                request_id,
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
                let mut slot = self.preview.lock().map_err(|_| "预览不可用")?;
                if slot.latest != key {
                    return Err(PREVIEW_EXPIRED.into());
                }
                slot.current = Some(Preview {
                    id: key.clone(),
                    created: Instant::now(),
                    data,
                    summary: guard,
                    rows,
                });
                summary["previewId"] = json!(key);
                Ok(summary)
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
                Ok(p.rows.page(&filter, offset as usize)?)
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
                drop(p.rows);
                let input = import::prepare(&p.data)?;
                drop(p.data);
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
                    &p.summary,
                )?)
            }
            SyncPreview | SyncApply => {
                Err("当前没有可验证的 iCloud 隐私地址同步授权，请手动添加已有地址".into())
            }
        }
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
            if slot.current.as_ref().is_some_and(Preview::expired) {
                slot.current.take();
            }
        }
    }
}

#[cfg(test)]
#[test]
fn idle_ticks_expire_a_preview_even_without_active_schedules() {
    let (_dir, m, _, _) = crate::tests::setup();
    m.tick().unwrap();
    m.preview.lock().unwrap().current = Some(Preview {
        id: id(),
        created: Instant::now() - Duration::from_secs(600),
        data: Vec::new(),
        summary: Value::Null,
        rows: import::Rows::default(),
    });
    m.tick().unwrap();
    assert!(m.preview.lock().unwrap().current.is_none());
}

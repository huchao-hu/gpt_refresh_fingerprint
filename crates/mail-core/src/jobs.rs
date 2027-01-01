use crate::{
    id, now, storage,
    wait::{Mode, Status, Window},
    Mailbox, Result,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

pub enum Work {
    Receive {
        alias_id: String,
    },
    Wait {
        alias_id: String,
        started_at: i64,
    },
    Create {
        account_id: String,
        label: String,
        count: u32,
    },
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Progress {
    pub checked: u32,
    pub added: u32,
    pub direct: u32,
    pub fallback_to_direct: u32,
    pub skipped_disabled: u32,
    pub skipped_removed: u32,
    pub duplicates: u32,
    pub unmatched: u32,
}

#[derive(Default)]
pub(crate) struct Control {
    progress: Mutex<Option<(Instant, Progress)>>,
    stopped: AtomicBool,
    window: Option<Window>,
    manual: Option<Window>,
}

impl Control {
    fn for_work(work: &Work) -> Arc<Self> {
        let window = match work {
            Work::Wait {
                alias_id,
                started_at,
            } => Some(Window::new(alias_id, *started_at)),
            _ => None,
        };
        Arc::new(Self {
            window,
            manual: matches!(work, Work::Receive { .. }).then(Window::manual),
            ..Self::default()
        })
    }
    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
    pub fn cancel(&self) {
        if self
            .window
            .as_ref()
            .is_some_and(|w| w.remaining().is_zero())
        {
            return;
        }
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(wait) = self.window.as_ref().or(self.manual.as_ref()) {
            wait.close();
        }
    }
}

pub(crate) struct Job {
    pub id: String,
    pub account: String,
    pub label: String,
    pub count: u32,
    kind: &'static str,
    due: i64,
    stop: Arc<Control>,
}
impl Job {
    pub fn manual_connection(&self) -> std::result::Result<&Window, String> {
        self.stop
            .manual
            .as_ref()
            .ok_or_else(|| "普通收件任务尚未初始化".to_owned())
    }
    pub fn wait(&self) -> Option<&Window> {
        self.stop.window.as_ref()
    }
    pub fn cancelled(&self) -> bool {
        self.stop.stopped() || self.wait().is_some_and(|w| w.remaining().is_zero())
    }
}
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub(crate) struct Report {
    pub counts: HashMap<String, u32>,
    pub gpt_counts: HashMap<String, u32>,
    pub added: u32,
    pub unmatched: u32,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<Progress>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait: Option<Status>,
}

pub fn ready(db: &Connection, account: &str, channel: &str) -> Result<()> {
    let service = storage::active(db, account)?;
    let status: Option<String> = db
        .query_row(
            "SELECT status FROM mail_auth WHERE account_id=?1 AND channel=?2",
            params![account, channel],
            |r| r.get(0),
        )
        .optional()?;
    if channel == "SERVICE" && service == "ICLOUD" && status.as_deref() == Some("REAUTH") {
        return Err(crate::icloud::LOGIN_EXPIRED.into());
    }
    if status.as_deref() != Some("READY") {
        return Err("请先在主邮箱管理中完成相应授权".into());
    }
    if channel=="IMAP"&&!db.query_row("SELECT EXISTS(SELECT 1 FROM mail_cursor c JOIN mail_account a ON c.account_id=a.id AND c.folder=a.folder WHERE a.id=?1 AND c.state='READY')",[account],|r|r.get::<_,bool>(0))?{
        return Err("请先验证收件配置并确认收件起点".into())
    }
    Ok(())
}

pub enum Reservation {
    Joined(String),
    Started(Job),
}
/// 必须在同一写事务中完成资格检查、去重与逐项登记。
pub fn reserve(db: &Connection, work: Work, request_id: &str, due: i64) -> Result<Reservation> {
    let control = Control::for_work(&work);
    reserve_with(db, work, request_id, due, control, None)
}

fn reserve_with(
    db: &Connection,
    work: Work,
    request_id: &str,
    due: i64,
    stop: Arc<Control>,
    expected_receiver: Option<&str>,
) -> Result<Reservation> {
    let (account, alias, kind, label, count) = match work {
        Work::Receive { alias_id } | Work::Wait { alias_id, .. } => {
            let account = crate::routing::receiver(db, &alias_id)?;
            // 总览读到的路由可能在提交前被整组转移，不能改为收取另一个主邮箱。
            if let Some(expected) = expected_receiver {
                if expected != account {
                    return Err("收件主邮箱已更改，请刷新后重试".into());
                }
                crate::receive::check_route_target(db, &account)?;
            }
            ready(db, &account, "IMAP")?;
            (account, alias_id, "RECEIVE", String::new(), 0)
        }
        Work::Create {
            account_id,
            label,
            count,
        } => {
            if !(1..=100).contains(&count) {
                return Err("每次可创建 1 至 100 个地址".into());
            }
            storage::label_ok(&label)?;
            ready(db, &account_id, "SERVICE")?;
            (
                account_id,
                String::new(),
                "CREATE_ALIAS",
                label.trim().to_owned(),
                count,
            )
        }
    };
    if let Some((key,other))=db.query_row("SELECT id,alias_id FROM mail_job WHERE account_id=?1 AND kind=?2 AND state IN ('RUNNING','QUEUED')",params![account,kind],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?{
        if kind!="RECEIVE"{return Err("该主邮箱正在创建地址，请等待完成".into())}
        let waiting=key.starts_with("wait-");
        // 不同地址的等待不能共享命中结果。手动操作保留原有合并回执，界面展示已运行的任务类型。
        if waiting && stop.window.is_some() && other!=alias {
            return Err("该主邮箱已有其他收件或等待任务，请先停止或等待完成".into())
        }
        return Ok(Reservation::Joined(key));
    }
    let key = if stop.window.is_some() {
        format!("wait-{request_id}")
    } else {
        id()
    };
    let t = now();
    let origin = if due == 0 { "MANUAL" } else { "SCHEDULE" };
    db.execute("INSERT INTO mail_job(id,account_id,alias_id,kind,origin,request_id,scheduled_at,label,total,state,started_at,created_at,updated_at,receipt_scope_version)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,'RUNNING',?10,?10,?10,?4='RECEIVE')",params![key,account,alias,kind,origin,request_id,due,label,count,t])?;
    for n in 1..=count {
        db.execute("INSERT INTO mail_job_item(job_id,ordinal,state,created_at,updated_at) VALUES(?1,?2,'PENDING',?3,?3)",params![key,n,t])?;
    }
    if let Some(w) = &stop.window {
        save_wait(db, &key, &w.status())?;
    }
    Ok(Reservation::Started(Job {
        id: key,
        account,
        kind,
        count,
        label,
        due,
        stop,
    }))
}

fn save_wait(db: &Connection, key: &str, status: &Status) -> Result<()> {
    db.execute(
        "UPDATE mail_job SET summary_json=?2,updated_at=?3 WHERE id=?1 AND state='RUNNING'",
        params![key, json!({"wait":status}).to_string(), now()],
    )?;
    Ok(())
}

fn close_items(db: &Connection, key: &str, t: i64) -> Result<bool> {
    db.execute("UPDATE mail_job_item SET state=CASE WHEN state='SENDING' THEN 'UNKNOWN' ELSE 'NOT_SENT' END,finished_at=?2,updated_at=?2
        WHERE job_id=?1 AND state IN ('PENDING','SENDING')",params![key,t])?;
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM mail_job_item WHERE job_id=? AND state='UNKNOWN')",
        [key],
        |r| r.get(0),
    )?)
}

fn close_job(db: &Connection, key: &str, state: &str, report: &Report, t: i64) -> Result<()> {
    let data = serde_json::to_string(report).map_err(|_| "无法记录任务结果")?;
    db.execute("UPDATE mail_job SET state=?2,summary_json=?3,finished_at=?4,updated_at=?4 WHERE id=?1 AND state IN ('RUNNING','QUEUED')",params![key,state,data,t])?;
    db.execute("UPDATE mail_schedule SET last_result=?2,updated_at=?3 WHERE (account_id,last_due_at) IN (SELECT account_id,scheduled_at FROM mail_job WHERE id=?1 AND origin='SCHEDULE')",params![key,state,t])?;
    Ok(())
}
pub fn recover(db: &mut Connection) -> Result<()> {
    let tx = db.transaction()?;
    let interrupted = tx
        .prepare(
            "SELECT j.id,j.summary_json,
            CASE WHEN j.receipt_scope_version=1 THEN
              (SELECT count(*) FROM mail_message WHERE receive_job_id=j.id AND merged_into IS NULL)
            ELSE 0 END
            FROM mail_job j WHERE j.state IN ('RUNNING','QUEUED')",
        )?
        .query_map([], |r| {
            let report: Report = serde_json::from_str(r.get_ref(1)?.as_str()?).unwrap_or_default();
            Ok((r.get::<_, String>(0)?, report.wait, r.get::<_, u32>(2)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (key, wait, added) in interrupted {
        let t = now();
        let unknown = close_items(&tx, &key, t)?;
        let (state, note) = if unknown {
            ("UNKNOWN", "程序中断，请到服务商核对发送结果。未自动重试。")
        } else {
            ("INTERRUPTED", "程序中断，已保留完成部分。未自动重试。")
        };
        close_job(
            &tx,
            &key,
            state,
            &Report {
                summary: note.into(),
                wait,
                added,
                ..Report::default()
            },
            t,
        )?;
    }
    tx.commit()?;
    Ok(())
}

impl Mailbox {
    pub(crate) fn submit(
        self: &Arc<Self>,
        work: Work,
        request_id: String,
        expected_receiver: Option<&str>,
    ) -> Result<Value> {
        if request_id.trim().is_empty()
            || request_id.len() > 128
            || request_id.starts_with("timer:")
            || (matches!(&work, Work::Wait { .. }) && request_id.contains(':'))
        {
            return Err("请使用有效的任务编号".into());
        }
        let stop = Control::for_work(&work);
        // Register before queuing for the writer. A stop during an import must
        // also cancel a wait that does not yet have a row in mail_job.
        let pending = stop.window.as_ref().map(|_| format!("wait-{request_id}"));
        if let Some(key) = &pending {
            let mut jobs = self.jobs.lock().map_err(|_| "无法启动任务")?;
            if jobs.contains_key(key) {
                return Ok(json!({"jobId":key,"joined":true}));
            }
            jobs.insert(key.clone(), Arc::clone(&stop));
        }
        let reserved = self.prepare_job(work, &request_id, stop, expected_receiver);
        if let Some(key) = pending {
            if !matches!(&reserved, Ok(Reservation::Started(_))) {
                self.jobs.lock().map_err(|_| "无法结束任务")?.remove(&key);
            }
        }
        let job = match reserved? {
            Reservation::Started(job) => job,
            Reservation::Joined(key) => return Ok(json!({"jobId":key,"joined":true})),
        };
        let reply = json!({"jobId":job.id,"joined":false});
        self.launch(job)?;
        Ok(reply)
    }
    fn prepare_job(
        &self,
        work: Work,
        request_id: &str,
        stop: Arc<Control>,
        expected_receiver: Option<&str>,
    ) -> Result<Reservation> {
        let mut db = self.db()?;
        let tx = db.transaction()?;
        if let Some(key) = tx
            .query_row(
                "SELECT id FROM mail_job WHERE request_id=?",
                [request_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            return Ok(Reservation::Joined(key));
        }
        let job = reserve_with(&tx, work, request_id, 0, stop, expected_receiver)?;
        tx.commit()?;
        Ok(job)
    }
    pub(crate) fn cancel(&self, key: &str) -> Result<Value> {
        let jobs = self.jobs.lock().map_err(|_| "无法停止任务")?;
        let flag = jobs.get(key).ok_or("任务已结束，请刷新任务记录")?;
        flag.cancel();
        Ok(json!({"stopping":true}))
    }
    // 只缓存已提交的累计值。事件和快照不携带原件、授权或逐地址计数表。
    pub(crate) fn publish_progress(&self, job: &Job, progress: Progress) {
        let Ok(mut cached) = job.stop.progress.lock() else {
            return;
        };
        if let Some((sent, latest)) = cached.as_mut() {
            *latest = progress;
            if sent.elapsed() < Duration::from_millis(250) {
                return;
            }
        }
        *cached = Some((Instant::now(), progress));
        drop(cached);
        (self.notify)(json!({"kind":"RECEIVE_PROGRESS", "accountId":job.account,
            "jobId":job.id, "sequence":progress.checked, "progress":progress}));
    }

    pub(crate) fn attach_progress<'a>(&self, rows: impl IntoIterator<Item = &'a mut Value>) {
        let Ok(jobs) = self.jobs.lock() else { return };
        for row in rows
            .into_iter()
            .filter(|r| r["state"] == "RUNNING" && r["kind"] == "RECEIVE")
        {
            let Some(control) = row["id"].as_str().and_then(|id| jobs.get(id)) else {
                continue;
            };
            if let Ok(cached) = control.progress.lock() {
                if let Some((_, progress)) = *cached {
                    row["progress"] = json!(progress);
                }
            }
        }
    }

    pub(crate) fn wait_mode(&self, job: &Job, mode: Mode) -> Result<()> {
        if !job.cancelled() {
            let mut status = job.wait().ok_or("等待任务未初始化")?.status();
            status.mode = mode;
            save_wait(&*self.db()?, &job.id, &status)?;
            self.emit(job, "RUNNING");
        }
        Ok(())
    }
    pub(crate) fn emit(&self, job: &Job, state: &str) {
        (self.notify)(
            json!({"jobId":job.id,"accountId":job.account,"state":state,"kind":job.kind,"scheduledAt":job.due,"waiting":job.wait().is_some()}),
        )
    }
    pub(crate) fn register(&self, job: &Job) -> Result<()> {
        self.jobs
            .lock()
            .map_err(|_| "无法启动任务")?
            .insert(job.id.clone(), Arc::clone(&job.stop));
        Ok(())
    }
    pub(crate) fn launch(self: &Arc<Self>, job: Job) -> Result<()> {
        self.register(&job)?;
        let job = Arc::new(job);
        let spawn = || -> Result<()> {
            let permit = self.enter()?;
            let task = Arc::clone(&job);
            let service = Arc::clone(self);
            std::thread::Builder::new()
                .name("mail-job".into())
                .spawn(move || {
                    let _permit = permit;
                    let mut report = Report::default();
                    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        if task.cancelled() {
                            Ok(())
                        } else if task.kind == "RECEIVE" {
                            service.receive(&task, &mut report)
                        } else {
                            service.create_batch(&task, &mut report)
                        }
                    }))
                    .unwrap_or_else(|_| Err("任务中断".into()));
                    if service.finish(&task, report, outcome).is_err() {
                        service.emit(&task, "INTERRUPTED");
                    }
                })
                .map_err(|_| "无法启动邮箱工作线程")?;
            Ok(())
        };
        if let Err(e) = spawn() {
            self.finish(&job, Report::default(), Err("任务未启动".into()))?;
            return Err(e);
        }
        Ok(())
    }
    pub(crate) fn finish(&self, job: &Job, mut report: Report, outcome: Result<()>) -> Result<()> {
        if let Some(w) = job.wait() {
            w.close();
            report.wait.get_or_insert_with(|| w.status());
        }
        self.jobs
            .lock()
            .map_err(|_| "无法结束任务")?
            .remove(&job.id);
        let wait_done = if let Some(status) = &report.wait {
            if status.matched > 0 {
                Some((
                    "SUCCEEDED",
                    format!(
                        "当前地址收到 {} 封新邮件，共归档 {} 封",
                        status.matched, report.added
                    ),
                ))
            } else if job.stop.stopped() {
                Some((
                    "CANCELLED",
                    format!("已停止等待，保留已归档的 {} 封邮件", report.added),
                ))
            } else if job.cancelled() {
                Some((
                    "TIMED_OUT",
                    format!("60 秒内未收到当前地址的新邮件，共归档 {} 封", report.added),
                ))
            } else {
                None
            }
        } else {
            None
        };
        let mut db = self.db()?;
        let tx = db.transaction()?;
        let t = now();
        let unknown = close_items(&tx, &job.id, t)?;
        let (state, summary) = if unknown {
            ("UNKNOWN", "有创建结果待核对，未自动重试".to_owned())
        } else if let Some(done) = wait_done {
            done
        } else if job.due > 0
            && job.kind == "CREATE_ALIAS"
            && report.added == 0
            && outcome
                .as_ref()
                .is_err_and(|e| e.0 == crate::icloud::LOGIN_EXPIRED)
            && !tx
                .prepare_cached(
                    "SELECT 1 FROM mail_job_item WHERE job_id=? AND state!='NOT_SENT' LIMIT 1",
                )?
                .exists([&job.id])?
        {
            // 领取后在首次申请前过期，与领取时已过期一致。已发送的请求保留实际结果。
            ("SKIPPED", crate::icloud::SKIP_EXPIRED.to_owned())
        } else if job.kind == "RECEIVE" && job.stop.stopped() {
            (
                "CANCELLED",
                format!("已停止收件，保留已归档的 {} 封邮件", report.added),
            )
        } else if let Err(e) = outcome {
            (
                if report.added > 0 {
                    "PARTIAL"
                } else {
                    "FAILED"
                },
                e.to_string(),
            )
        } else if job.cancelled() {
            (
                "CANCELLED",
                format!("任务已停止，保留已完成的 {} 项", report.added),
            )
        } else if job.kind == "RECEIVE" {
            (
                "SUCCEEDED",
                match report.progress {
                    Some(p) => format!(
                        "已检查 {} 封，新增 {} 封，跳过 {} 封",
                        p.checked,
                        p.added,
                        p.checked.saturating_sub(p.added)
                    ),
                    None => format!("新增 {} 封，未匹配 {} 封", report.added, report.unmatched),
                },
            )
        } else {
            ("SUCCEEDED", format!("已创建 {} 个隐私邮箱", report.added))
        };
        report.summary = summary;
        let saved = close_job(&tx, &job.id, state, &report, t)
            .and_then(|()| tx.commit().map_err(Into::into));
        if let Err(err) = saved {
            if job.kind != "RECEIVE" {
                return Err(err);
            }
            // 完整统计写入失败时单独结束该任务，已逐封提交的收件进度不受影响。
            // 不重放收件，不把缺失的统计记为成功或空收件。
            let fallback = Report {
                summary: "收件统计保存失败，已保留完成部分。请继续收件。".to_owned(),
                wait: report.wait,
                added: report.added,
                ..Report::default()
            };
            close_job(&db, &job.id, "INTERRUPTED", &fallback, now())?;
            drop(db);
            self.emit(job, "INTERRUPTED");
            return Ok(());
        }
        drop(db);
        self.emit(job, state);
        Ok(())
    }
}

pub(crate) fn job_header(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    // Skip the per-address maps when listing recent jobs. Older summaries may lack fields.
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Header {
        summary: String,
        unmatched: u32,
        added: u32,
        progress: Option<Progress>,
        wait: Option<Status>,
    }
    let key: String = r.get(0)?;
    let state: String = r.get(5)?;
    let report: Header = serde_json::from_str(r.get_ref(7)?.as_str()?).unwrap_or_default();
    let summary = if state == "RUNNING" {
        "处理中".to_owned()
    } else {
        report.summary
    };
    let mut row = json!({
        "id":key, "accountId":r.get::<_,String>(1)?, "aliasId":r.get::<_,String>(2)?,
        "kind":r.get::<_,String>(3)?, "origin":r.get::<_,String>(4)?,
        "summary":summary, "state":state, "createdAt":r.get::<_,i64>(6)?,
        "unmatched":report.unmatched, "added":report.added
    });
    if let Some(progress) = report.progress {
        row["progress"] = json!(progress);
    }
    if let Some(wait) = report.wait {
        row["wait"] = json!(wait);
    }
    Ok(row)
}

pub fn history(db: &Connection) -> Result<Vec<Value>> {
    let mut list = db.prepare_cached(
        "SELECT id,account_id,alias_id,kind,origin,state,created_at,summary_json FROM mail_job
         WHERE id IN (SELECT id FROM mail_job ORDER BY created_at DESC,id LIMIT 100)
            OR id IN (SELECT id FROM mail_job WHERE state IN ('RUNNING','QUEUED'))
         ORDER BY created_at DESC,id",
    )?;
    let rows = list
        .query_map([], job_header)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

const PAGE_SIZE: u32 = 50;

// 只缓存一个多页任务。索引在当前连接的临时库中，不改写历史任务和主库结构。
fn cached_count(db: &Connection, job: &str) -> Result<Option<u32>> {
    if !db
        .prepare_cached("SELECT 1 FROM sqlite_temp_schema WHERE name='receipt_key'")?
        .exists([])?
    {
        return Ok(None);
    }
    Ok(db
        .query_row(
            "SELECT k.n FROM temp.receipt_key k JOIN main.mail_job j ON j.id=k.job
         WHERE k.job=? AND k.stamp=j.updated_at AND k.state=j.state",
            [job],
            |r| r.get(0),
        )
        .optional()?)
}

const DROP_RECEIPT: &str = "DROP TABLE IF EXISTS temp.receipt_key;
     DROP TABLE IF EXISTS temp.receipt_counts;
     DROP TABLE IF EXISTS temp.receipt_gpt;";

pub fn release_detail(db: &Connection, job: &str) -> Result<Value> {
    crate::receive::release_receipt(db, job)?;
    if cached_count(db, job)?.is_some() {
        db.execute_batch(DROP_RECEIPT)?;
    }
    Ok(Value::Null)
}

fn receipt_size(db: &Connection, job: &str) -> Result<u32> {
    if let Some(n) = cached_count(db, job)? {
        return Ok(n);
    }
    let total = db
        .prepare_cached(
            "SELECT CASE WHEN json_valid(summary_json) THEN
           (SELECT count(*) FROM json_each(summary_json,'$.counts')) ELSE 0 END
         FROM mail_job WHERE id=?",
        )?
        .query_row([job], |r| r.get::<_, u32>(0))?;
    if total > PAGE_SIZE {
        db.execute_batch(DROP_RECEIPT)?;
        db.execute_batch(
            "CREATE TEMP TABLE receipt_key(job TEXT, stamp INTEGER, state TEXT, n INTEGER);
             CREATE TEMP TABLE receipt_counts(alias TEXT, n INTEGER);
             CREATE TEMP TABLE receipt_gpt(alias TEXT PRIMARY KEY, n INTEGER) WITHOUT ROWID;",
        )?;
        // 两份统计的 JSON 键序可能不同。按地址编号排序一次，以连续 rowid 定位页首。
        db.execute(
            "INSERT INTO temp.receipt_counts SELECT c.key,c.value FROM mail_job j,
             json_each(j.summary_json,'$.counts') c WHERE j.id=? ORDER BY c.key",
            [job],
        )?;
        db.execute(
            "INSERT INTO temp.receipt_gpt SELECT c.key,c.value FROM mail_job j,
             json_each(j.summary_json,'$.gpt_counts') c WHERE j.id=? ORDER BY c.key",
            [job],
        )?;
        db.execute(
            "INSERT INTO temp.receipt_key SELECT id,updated_at,state,?2 FROM mail_job WHERE id=?1",
            params![job, total],
        )?;
    }
    Ok(total)
}

fn receipt_page(db: &Connection, job: &str, offset: u32) -> Result<Value> {
    let total = receipt_size(db, job)?;
    let mut result = json!({"totalAddresses":total,"counts":{},"gptCounts":{}});
    if offset >= total {
        return Ok(result);
    }
    if total <= PAGE_SIZE {
        let report: Report =
            db.query_row("SELECT summary_json FROM mail_job WHERE id=?", [job], |r| {
                Ok(serde_json::from_str(r.get_ref(0)?.as_str()?).unwrap_or_default())
            })?;
        let mut keys: Vec<_> = report.counts.keys().collect();
        keys.sort_unstable();
        for id in keys.into_iter().skip(offset as usize) {
            result["counts"][id] = Value::from(report.counts[id]);
            if let Some(&n) = report.gpt_counts.get(id) {
                result["gptCounts"][id] = Value::from(n);
            }
        }
    } else {
        let mut page = db.prepare_cached(
            "SELECT p.alias,p.n,g.n FROM temp.receipt_counts p
             LEFT JOIN temp.receipt_gpt g ON g.alias=p.alias
             WHERE p.rowid>?1 ORDER BY p.rowid LIMIT ?2",
        )?;
        let mut rows = page.query(params![offset, PAGE_SIZE])?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            result["counts"][&key] = Value::from(row.get::<_, u32>(1)?);
            if let Some(n) = row.get::<_, Option<u32>>(2)? {
                result["gptCounts"][&key] = Value::from(n);
            }
        }
    }
    Ok(result)
}

pub fn detail(db: &Connection, job: &str, alias: Option<&str>, offset: u32) -> Result<Value> {
    if let Some(id) = alias {
        // 单地址收件提示直接投影三个标量，不创建详情索引。
        let key = Value::String(id.to_owned()).to_string();
        let receipt = db.prepare_cached(
            "SELECT CASE WHEN json_valid(summary_json) THEN json_extract(summary_json,?2,?3,'$.added')
                    ELSE '[]' END FROM mail_job WHERE id=?1",
        )?.query_row(params![job,format!("$.counts.{key}"),format!("$.gpt_counts.{key}")], |r| {
            let values: [Option<u32>;3] = serde_json::from_str(r.get_ref(0)?.as_str()?).unwrap_or_default();
            Ok(json!({"count":values[0].unwrap_or_default(),"gpt":values[1],"added":values[2].unwrap_or_default()}))
        })?;
        return Ok(receipt);
    }
    let view = db.unchecked_transaction()?;
    let mut result = receipt_page(&view, job, offset)?;
    let mut stmt = view.prepare_cached(
        "SELECT ordinal,state,result_key,error_code FROM mail_job_item WHERE job_id=? ORDER BY ordinal"
    )?;
    let items = stmt
        .query_map([job], |i| {
            Ok(json!({
                "ordinal":i.get::<_,u32>(0)?, "state":i.get::<_,String>(1)?,
                "email":i.get::<_,String>(2)?, "error":i.get::<_,String>(3)?
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    view.commit()?;
    result["items"] = Value::Array(items);
    Ok(result)
}

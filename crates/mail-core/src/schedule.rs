//! 定时器只构造创建任务。下次触发始终从当前时间往未来计算。
use crate::{
    id,
    jobs::{self, Job, Reservation, Work},
    now, Mailbox, Result,
};
use chrono::{TimeZone, Utc};
use chrono_tz::Tz;
use croner::{
    parser::{CronParser, Seconds, Year},
    Cron,
};
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    account_id: String,
    cron: String,
    zone: String,
    count: u32,
    enabled: bool,
    revision: i64,
}
struct Timing {
    cron: Cron,
    zone: Tz,
}
impl Timing {
    fn parse(expr: &str, zone: &str) -> Result<Self> {
        if expr.len() > 120 || !expr.is_ascii() {
            return Err("请输入六段 Cron 表达式".into());
        }
        let mut parts = expr.split_whitespace().collect::<Vec<_>>();
        if parts.len() != 6 {
            return Err("需要依次填写秒、分、时、日、月、星期".into());
        }
        for (i, field) in parts.iter_mut().enumerate() {
            if matches!(i, 3 | 5) && *field == "?" {
                *field = "*"
            }
            if !field
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "*/,-".contains(c))
                || field.split(',').any(|p| {
                    p.is_empty()
                        || p.split_once('/')
                            .is_some_and(|(_, step)| step.parse::<u32>().unwrap_or(0) == 0)
                })
            {
                return Err("请检查 Cron 表达式的范围和间隔".into());
            }
        }
        let parser = CronParser::builder()
            .seconds(Seconds::Required)
            .year(Year::Disallowed)
            .dom_and_dow(true)
            .build();
        let cron = parser
            .parse(&parts.join(" "))
            .map_err(|_| "Cron 表达式无效，请检查六段取值")?;
        let zone = zone.parse().map_err(|_| "请选择有效的时区")?;
        Ok(Self { cron, zone })
    }
    fn next(&self, after: i64) -> Result<i64> {
        let time = Utc
            .timestamp_opt(after.div_euclid(1000), 0)
            .single()
            .ok_or("时间超出范围")?
            .with_timezone(&self.zone);
        let next = self
            .cron
            .find_next_occurrence(&time, false)
            .map_err(|_| "找不到下一次有效的计划时间")?
            .timestamp_millis();
        if next <= after {
            return Err("计划未指向未来时间".into());
        }
        Ok(next)
    }
}
pub fn preview(expr: &str, zone: &str) -> Result<Value> {
    let rule = Timing::parse(expr, zone)?;
    let mut t = now();
    let mut times = Vec::new();
    for _ in 0..3 {
        t = rule.next(t)?;
        times.push(t)
    }
    Ok(json!({"times":times}))
}
pub fn save(db: &mut Connection, rule: Rule) -> Result<Value> {
    let timing = Timing::parse(&rule.cron, &rule.zone)?;
    if !(1..=100).contains(&rule.count) {
        return Err("每次可创建 1 至 100 个地址".into());
    }
    let tx = db.transaction()?;
    let t = now();
    let next = if rule.enabled {
        jobs::ready(&tx, &rule.account_id, "SERVICE")?;
        timing.next(t)?
    } else {
        0
    };
    let changed = if rule.revision == 0 {
        tx.execute("INSERT OR IGNORE INTO mail_schedule(account_id,cron_expr,zone_id,create_count,enabled,next_due_at,updated_at,created_at)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?7)",params![rule.account_id,rule.cron.trim(),rule.zone,rule.count,rule.enabled,next,t])?
    } else {
        tx.execute("UPDATE mail_schedule SET cron_expr=?2,zone_id=?3,create_count=?4,enabled=?5,next_due_at=?6,updated_at=?7,revision=revision+1
            WHERE account_id=?1 AND revision=?8",params![rule.account_id,rule.cron.trim(),rule.zone,rule.count,rule.enabled,next,t,rule.revision])?
    };
    if changed != 1 {
        return Err("计划已变化，请刷新后重试".into());
    }
    tx.commit()?;
    Ok(json!({"nextDueAt":next}))
}
pub fn remove(db: &Connection, account: &str, revision: i64) -> Result<Value> {
    if db.execute(
        "DELETE FROM mail_schedule WHERE account_id=?1 AND revision=?2",
        params![account, revision],
    )? != 1
    {
        return Err("计划已变化，请刷新后重试".into());
    }
    Ok(json!({"removed":true}))
}

#[derive(Default)]
pub(crate) struct Clock {
    previous: Option<(i64, i64)>,
    next: Option<(u64, Option<i64>)>,
    skip_through: i64,
    recheck: bool,
}
impl Clock {
    fn sample(&mut self, wall: i64, awake: i64) -> bool {
        let continuous = self
            .previous
            .replace((wall, awake))
            .is_some_and(|(previous, start)| {
                let elapsed = wall - previous;
                (0..=2000).contains(&elapsed)
                    && awake >= start
                    && (elapsed - (awake - start)).abs() < 200
            });
        if !continuous {
            // 一轮最多领 32 个计划。后续批次仍需跳过启动、休眠或跳时前错过的时点。
            self.skip_through = wall;
        }
        continuous
    }

    fn due(&mut self, db: &Connection, time: i64, continuous: bool) -> Result<bool> {
        // Mailbox holds the exclusive writer lock. Changes and this cache are
        // checked under the same DB mutex, including edits that move a job earlier.
        let changes = db.total_changes();
        if let Some((seen, at)) = self.next {
            if continuous && seen == changes {
                return Ok(at.is_some_and(|at| at <= time));
            }
        }
        let at: Option<i64> = db
            .prepare_cached("SELECT min(next_due_at) FROM mail_schedule WHERE enabled=1")?
            .query_row([], |r| r.get(0))?;
        self.next = Some((changes, at));
        Ok(at.is_some_and(|at| at <= time))
    }

    fn claim_due(
        &mut self,
        db: &mut Connection,
        t: i64,
        awake: i64,
    ) -> Result<Vec<(String, Option<Job>)>> {
        let continuous = self.sample(t, awake);
        if !self.due(db, t, continuous)? {
            return Ok(Vec::new());
        }
        claim(db, t, self.skip_through)
    }
}
#[cfg(windows)]
fn uptime() -> i64 {
    let mut ticks = 0;
    // SAFETY: 指针指向可写的本地 u64。单位为 100 ns，不计休眠。
    if unsafe {
        windows_sys::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime(&mut ticks)
    } == 0
    {
        return 0;
    }
    (ticks / 10000) as i64
}
#[cfg(not(windows))]
fn uptime() -> i64 {
    use std::{sync::OnceLock, time::Instant};
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as i64
}

struct Due {
    account: String,
    expr: String,
    zone: String,
    count: u32,
    at: i64,
}
fn claim(db: &mut Connection, t: i64, skip_through: i64) -> Result<Vec<(String, Option<Job>)>> {
    let mut q=db.prepare("SELECT account_id,cron_expr,zone_id,create_count,next_due_at FROM mail_schedule WHERE enabled=1 AND next_due_at<=?1 ORDER BY next_due_at LIMIT 32")?;
    let due = q
        .query_map([t], |r| {
            Ok(Due {
                account: r.get(0)?,
                expr: r.get(1)?,
                zone: r.get(2)?,
                count: r.get(3)?,
                at: r.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(q);
    if due.is_empty() {
        return Ok(Vec::new());
    }
    let mut tx = db.transaction()?;
    let mut claimed = Vec::new();
    for row in due {
        let next = Timing::parse(&row.expr, &row.zone)
            .and_then(|timing| timing.next(t))
            .unwrap_or(0);
        let request = format!("timer:{}:{}", row.account, row.at);
        let seen = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM mail_job WHERE request_id=?)",
            [&request],
            |r| r.get::<_, bool>(0),
        )?;
        let mut note = "已错过执行时间，本次跳过";
        let mut running = None;
        if !seen && row.at > skip_through && t - row.at < 1500 && next > 0 {
            let point = tx.savepoint()?;
            let work = Work::Create {
                account_id: row.account.clone(),
                label: "定时创建".into(),
                count: row.count,
            };
            match jobs::reserve(&point, work, &request, row.at) {
                Ok(Reservation::Started(job)) => {
                    point.commit()?;
                    running = Some(job);
                }
                Err(e) if e.0 == crate::icloud::LOGIN_EXPIRED => {
                    note = crate::icloud::SKIP_EXPIRED;
                }
                _ => {
                    note = "授权不可用或有其他创建任务，本次跳过";
                }
            }
        }
        if running.is_none() && !seen {
            tx.execute("INSERT INTO mail_job(id,account_id,kind,origin,request_id,scheduled_at,total,state,summary_json,finished_at,created_at,updated_at)
                VALUES(?1,?2,'CREATE_ALIAS','SCHEDULE',?3,?4,?5,'SKIPPED',?6,?7,?7,?7)",params![id(),row.account,request,row.at,row.count,json!({"summary":note}).to_string(),t])?;
        }
        let state = if running.is_some() {
            "RUNNING"
        } else {
            "SKIPPED"
        };
        tx.execute("UPDATE mail_schedule SET last_due_at=?2,last_result=?3,next_due_at=?4,enabled=(?4>0),updated_at=?5 WHERE account_id=?1",
            params![row.account,row.at,state,next,t])?;
        claimed.push((row.account, running));
    }
    tx.commit()?;
    Ok(claimed)
}

impl Mailbox {
    pub(crate) fn wake_scheduler(&self) {
        if let Ok(mut clock) = self.clock.lock() {
            clock.recheck = true;
            self.scheduler_wake.notify_one();
        }
    }

    /// 即使写锁在进入等待前已经释放，也保留一次唤醒。多个通知合并为一次。
    pub fn wait_for_tick(&self, timeout: std::time::Duration) -> bool {
        let clock = self.clock.lock().unwrap_or_else(|e| e.into_inner());
        let (mut clock, _) = self
            .scheduler_wake
            .wait_timeout_while(clock, timeout, |c| !c.recheck)
            .unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut clock.recheck)
    }

    pub fn tick(self: &Arc<Self>) -> Result<()> {
        if self.read_only {
            return Ok(());
        }
        let _permit = self.enter_request()?;
        self.expire_preview();
        let tasks = {
            // 大批量提交时不将调度线程挂在写锁上。下次仍按实际经过的时间
            // 检查到期任务，超过执行窗口时保留原有的跳过规则。
            let mut db = match self.db.try_lock() {
                Ok(db) => db,
                Err(std::sync::TryLockError::WouldBlock) => {
                    match self.import_reads.try_lock() {
                        Ok(reader) if reader.is_none() => (),
                        _ => {
                            self.clock
                                .lock()
                                .map_err(|_| "时钟不可用")?
                                .sample(now(), uptime());
                            return Ok(());
                        }
                    }
                    self.db()?
                }
                Err(_) => return Err("邮箱库暂不可用，请重新打开程序".into()),
            };
            self.clock
                .lock()
                .map_err(|_| "时钟不可用")?
                .claim_due(&mut db, now(), uptime())?
        };
        for (account, job) in tasks {
            if let Some(job) = job {
                self.emit(&job, "RUNNING");
                let _ = self.launch(job);
            } else {
                (self.notify)(json!({"accountId":account,"state":"SKIPPED"}))
            }
        }
        self.schedule_cloud_check()?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{call, ready, setup, NoFiles};
    #[test]
    fn only_future_slots_in_rule_zone() {
        let next = Timing::parse("0 30 9 ? * MON", "Asia/Shanghai").unwrap();
        let monday = Utc
            .with_ymd_and_hms(2026, 2, 2, 1, 30, 0)
            .unwrap()
            .timestamp_millis();
        assert_eq!(next.next(monday - 1).unwrap(), monday);
        assert_eq!(next.next(monday).unwrap(), monday + 7 * 86400000);
        let times = preview("0 */10 * * * *", "UTC").unwrap();
        assert_eq!(times["times"].as_array().unwrap().len(), 3);
        for bad in ["0 0 9 * *", "*/0 * * * * *", "0 0 99 * * *", "0 0 9 ? ? ?"] {
            assert!(preview(bad, "UTC").is_err());
        }
        assert!(preview("0 0 9 * * *", "Here/Now").is_err());
    }
    #[test]
    fn clock_detects_pause_and_wall_clock_jumps() {
        let mut clock = Clock::default();
        assert!(!clock.sample(1000, 100));
        assert!(clock.sample(1750, 850));
        assert!(!clock.sample(2900, 1000));
        assert!(!clock.sample(12000, 10100));
        assert!(!clock.sample(2000, 10850));
        assert!(clock.sample(2750, 11600));
    }
    #[test]
    fn import_polls_keep_the_clock_live_but_do_not_cover_up_sleep() {
        let mut clock = Clock::default();
        assert!(!clock.sample(1000, 1000));
        for time in [1750, 2500, 3250, 4000, 4750] {
            clock.sample(time, time);
        }
        assert!(clock.sample(5500, 5500));
        assert!(!clock.sample(15000, 6250));
        clock.sample(15750, 7000);
        assert!(clock.sample(16500, 7750));
        assert_eq!(clock.skip_through, 15000);
        assert!(clock.sample(17250, 8500));
    }

    #[test]
    fn rejected_icloud_schedule_skips_once_without_replaying_after_login() {
        let (_d, m, _, _) = setup();
        let a = call(
            &m,
            json!({"action":"saveAccount","service":"ICLOUD","email":"schedule@icloud.com"}),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        ready(&m, &a, "SERVICE");
        let t = now();
        call(
            &m,
            json!({"action":"saveSchedule","accountId":a,"cron":"0 */5 * * * *","zone":"UTC","enabled":true,"count":1,"revision":0}),
        );
        let mut db = m.db().unwrap();
        db.execute("UPDATE mail_schedule SET next_due_at=?", [t])
            .unwrap();
        db.execute(
            "UPDATE mail_auth SET status='REAUTH' WHERE account_id=? AND channel='SERVICE'",
            [&a],
        )
        .unwrap();
        let tasks = claim(&mut db, t, 0).unwrap();
        assert!(matches!(&tasks[..], [(_, None)]));
        let item = &jobs::history(&db).unwrap()[0];
        assert_eq!(item["state"], "SKIPPED");
        assert!(item.to_string().contains("登录已过期"));
        db.execute(
            "UPDATE mail_auth SET status='READY',icloud_login_at=? WHERE account_id=? AND channel='SERVICE'",
            params![t-7*86_400_000, a],
        )
        .unwrap();
        assert!(claim(&mut db, t, 0).unwrap().is_empty());
        let next: i64 = db
            .query_row(
                "SELECT next_due_at FROM mail_schedule WHERE account_id=?",
                [a],
                |r| r.get(0),
            )
            .unwrap();
        assert!(matches!(
            &claim(&mut db, next, 0).unwrap()[..],
            [(_, Some(_))]
        ));
    }

    #[test]
    fn import_unlock_rechecks_in_window_without_replaying_late_slots() {
        let (_d, m, owner, _) = setup();
        ready(&m, &owner, "SERVICE");
        call(
            &m,
            json!({"action":"saveSchedule","accountId":owner,"cron":"0 */5 * * * *",
            "zone":"UTC","enabled":true,"count":1,"revision":0}),
        );
        let input = crate::import::prepare(&crate::perf_tests::import_fixture(1024)).unwrap();
        let at = (now() / 300_000 + 1) * 300_000;
        let mut clock = Clock::default();
        for (i, delay) in [1040, 1500, 4100].into_iter().enumerate() {
            let due = at + (i as i64) * 300_000;
            let lease = m
                .serve_import_reads(m.import_reader(&input))
                .unwrap()
                .unwrap();
            let db = m.db().unwrap();
            db.execute("UPDATE mail_schedule SET next_due_at=?", [due])
                .unwrap();
            clock.sample(due - 500, due - 500);
            clock.sample(due + 250, due + 250);
            clock.sample(due + 1000, due + 1000);
            drop(db);
            drop(lease);
            // 释放锁后若仍等下一次常规检查，会在 +1750 ms 错过第一条。
            let check = if m.wait_for_tick(std::time::Duration::ZERO) {
                due + delay
            } else {
                due + delay + 750
            };
            assert!(!m.wait_for_tick(std::time::Duration::ZERO));
            let mut db = m.db().unwrap();
            let tasks = clock.claim_due(&mut db, check, check).unwrap();
            assert_eq!(tasks.len(), 1);
            assert_eq!(tasks[0].1.is_some(), i == 0);
            assert!(clock
                .claim_due(&mut db, check + 1, check + 1)
                .unwrap()
                .is_empty());
            db.execute(
                "UPDATE mail_job SET state='SUCCEEDED' WHERE state='RUNNING'",
                [],
            )
            .unwrap();
        }
        assert_eq!(jobs::history(&m.db().unwrap()).unwrap().len(), 3);
    }

    #[test]
    fn waking_after_an_import_must_skip_all_missed_batches() {
        let (_d, m, _, _) = setup();
        let at = (now() / 300_000 + 1) * 300_000;
        for i in 0..33 {
            let a = call(
                &m,
                json!({"action":"saveAccount","service":"DUCK","email":format!("sleep{i}@qq.com"),"label":""}),
            );
            let key = a["id"].as_str().unwrap();
            ready(&m, key, "SERVICE");
            call(
                &m,
                json!({"action":"saveSchedule","accountId":key,"cron":"0 */5 * * * *",
                "zone":"UTC","enabled":true,"count":1,"revision":0}),
            );
        }
        let mut db = m.db().unwrap();
        db.execute("UPDATE mail_schedule SET next_due_at=?", [at])
            .unwrap();
        let mut clock = Clock::default();
        clock.sample(at - 5000, 1000);
        clock.sample(at + 50, 1750);
        let first = clock.claim_due(&mut db, at + 100, 1800).unwrap();
        let second = clock.claim_due(&mut db, at + 850, 2550).unwrap();
        assert_eq!((first.len(), second.len()), (32, 1));
        assert!(first.iter().chain(&second).all(|(_, job)| job.is_none()));
        assert_eq!(
            jobs::history(&db)
                .unwrap()
                .iter()
                .filter(|j| j["state"] == "SKIPPED")
                .count(),
            33
        );
    }

    #[test]
    fn next_due_tracks_writes_and_rechecks_the_33rd_slot_after_a_batch() {
        let (_d, m, _, _) = setup();
        let mut clock = Clock::default();
        let at = (now() / 300_000 + 1) * 300_000;
        assert!(!clock.due(&m.db().unwrap(), at, false).unwrap());
        assert!(!clock.due(&m.db().unwrap(), at, true).unwrap());
        for i in 0..33 {
            let account = call(
                &m,
                json!({"action":"saveAccount","service":"DUCK","email":format!("timer{i}@qq.com"),"label":""}),
            );
            let a = account["id"].as_str().unwrap();
            ready(&m, a, "SERVICE");
            call(
                &m,
                json!({"action":"saveSchedule","accountId":a,"cron":"0 */5 * * * *",
                "zone":"Asia/Shanghai","enabled":true,"count":1,"revision":0}),
            );
        }
        let mut db = m.db().unwrap();
        db.execute("UPDATE mail_schedule SET next_due_at=?", [at + 5000])
            .unwrap();
        assert!(!clock.due(&db, at, true).unwrap());
        db.execute("UPDATE mail_schedule SET next_due_at=?", [at])
            .unwrap();
        assert!(clock.due(&db, at, true).unwrap());
        let batch = claim(&mut db, at, 0).unwrap();
        assert_eq!(batch.len(), 32);
        assert!(batch.iter().all(|(_, job)| job.is_some()));
        assert!(clock.due(&db, at + 750, true).unwrap());
        let last = claim(&mut db, at + 750, 0).unwrap();
        assert_eq!(last.len(), 1);
        assert!(last[0].1.is_some());
        assert!(!clock.due(&db, at + 750, true).unwrap());
        db.execute("UPDATE mail_schedule SET enabled=0,next_due_at=0", [])
            .unwrap();
        assert!(!clock.due(&db, at + 3_600_000, false).unwrap());
        assert_eq!(clock.next, Some((db.total_changes(), None)));
    }
    #[test]
    fn missed_skips_once_and_later_slots_only_create() {
        let (_d, m, a, _) = setup();
        ready(&m, &a, "SERVICE");
        let request = json!({"action":"saveSchedule","accountId":a,"cron":"0 */5 * * * *","zone":"Asia/Shanghai","enabled":true,"count":2,"revision":0});
        let due = call(&m, request.clone())["nextDueAt"].as_i64().unwrap();
        assert!(m.handle(request, &NoFiles).is_err());
        let mut db = m.db().unwrap();
        let late = due + 600_010;
        let skipped = claim(&mut db, late, late).unwrap();
        assert_eq!(skipped.len(), 1);
        assert!(skipped[0].1.is_none());
        assert_eq!(jobs::history(&db).unwrap()[0]["state"], "SKIPPED");
        assert!(claim(&mut db, late + 500, late).unwrap().is_empty());
        let on_time = due + 900_000;
        let run = claim(&mut db, on_time + 410, late).unwrap();
        assert_eq!(run[0].1.as_ref().unwrap().count, 2);
        assert!(claim(&mut db, on_time + 410, late).unwrap().is_empty());
        // 时钟回拨也不能重复触发同一时间点。
        db.execute("UPDATE mail_schedule SET next_due_at=?", [on_time])
            .unwrap();
        assert!(claim(&mut db, on_time, late).unwrap()[0].1.is_none());
        let history = jobs::history(&db).unwrap();
        assert_eq!(history.len(), 2);
        assert!(history
            .iter()
            .all(|i| i["kind"] == "CREATE_ALIAS" && i["origin"] == "SCHEDULE"));
        assert!(claim(&mut db, on_time + 300_000, late).unwrap()[0]
            .1
            .is_none());
        assert_eq!(jobs::history(&db).unwrap().len(), 3);
    }
    #[test]
    fn disable_and_restore_do_not_resume_a_plan() {
        let (_d, m, a, _) = setup();
        ready(&m, &a, "SERVICE");
        call(
            &m,
            json!({"action":"saveSchedule","accountId":a,"cron":"0 0 9 * * *","zone":"UTC","enabled":true,"count":1,"revision":0}),
        );
        for (revision, op) in [(1, "disable"), (2, "enable")] {
            call(
                &m,
                json!({"action":"change","operation":op,"items":[{"id":a,"revision":revision}]}),
            );
        }
        let data = call(&m, json!({"action":"snapshot"}));
        let plan = &data["accounts"][0]["schedule"];
        assert_eq!(plan["enabled"], false);
        assert_eq!(plan["nextDueAt"], 0);
        call(
            &m,
            json!({"action":"deleteSchedule","accountId":a,"revision":plan["revision"]}),
        );
        assert!(call(&m, json!({"action":"snapshot"}))["accounts"][0]["schedule"].is_null());
    }
}

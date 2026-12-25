//! 只维护 Apple 登录。使用现有调度时钟，网络请求既不占用调度线程，也不持有数据库锁。
use super::{
    account_owner,
    protocol::{self, Flow, Transport},
};
use crate::{now, Mailbox, Permit, Result};
use rusqlite::{params, Connection};
use serde_json::json;
use std::sync::{atomic::Ordering, Arc};

const SCAN_MS: i64 = 3 * 60 * 1000;

// 仅在确有工作时启动一个短时任务，退出、启动失败或异常时都归还标记。
struct Scan {
    permit: Permit,
}
impl Drop for Scan {
    fn drop(&mut self) {
        let mail = &self.permit.0;
        if let Ok(mut slot) = mail.preview.lock() {
            slot.renewing = None;
        }
        mail.cloud_worker.store(false, Ordering::Release);
    }
}

struct Due {
    renew: Vec<String>,
    expired: Vec<String>,
    next_scan: i64,
}

fn due_accounts(db: &Connection, at: i64) -> Result<Due> {
    let mut due = Due {
        renew: Vec::new(),
        expired: Vec::new(),
        next_scan: at + SCAN_MS,
    };
    let mut q = db.prepare_cached(
        "SELECT a.id, s.icloud_login_at, s.icloud_renew_at, d.state='ACTIVE' AND d.deleted_at=0
         FROM mail_account a
         JOIN mail_address d ON d.id=a.id
         JOIN mail_auth s ON s.account_id=a.id AND s.channel='SERVICE'
         WHERE a.service='ICLOUD' AND s.status='READY'
         AND (s.icloud_renew_at<=?1 OR s.icloud_login_at<=?2 OR s.icloud_login_at>?1)
         ORDER BY s.icloud_renew_at",
    )?;
    // 最后一次扫描提前约定本地清理时刻。停用的账户也会清理到期凭据，但不会发起请求。
    let mut rows = q.query([at, due.next_scan - super::LIFETIME])?;
    while let Some(row) = rows.next()? {
        if let Some(end) = super::deadline(row.get(1)?, at) {
            due.next_scan = due.next_scan.min(end);
            if row.get::<_, i64>(2)? <= at && row.get::<_, bool>(3)? {
                due.renew.push(row.get(0)?);
            }
        } else {
            due.expired.push(row.get(0)?);
        }
    }
    Ok(due)
}

impl Mailbox {
    pub(crate) fn schedule_cloud_check(self: &Arc<Self>) -> Result<()> {
        let t = now();
        let next = self.cloud_scan_at.load(Ordering::Acquire);
        if t < next && next - t <= SCAN_MS {
            return Ok(());
        }
        let due = {
            let Ok(mut db) = self.db.try_lock() else {
                return Ok(());
            };
            if self.cloud_scan_at.load(Ordering::Acquire) != next {
                return Ok(());
            }
            // 在同一写锁内判断并清理，不能误删刚登录的新会话。高频计划和在途网络请求不阻塞到期。
            let t = now();
            let due = due_accounts(&db, t)?;
            if !due.expired.is_empty() {
                let tx = db.transaction()?;
                for account in &due.expired {
                    super::expire(&tx, account, t)?;
                }
                tx.commit()?;
            }
            self.cloud_scan_at.store(due.next_scan, Ordering::Release);
            due
        };
        for account in due.expired {
            self.notify_expired(&account);
        }
        if due.renew.is_empty() {
            return Ok(());
        }
        let permit = self.enter()?;
        if self.cloud_worker.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let scan = Scan { permit };
        std::thread::Builder::new()
            .name("icloud-renew".into())
            .spawn(move || {
                let mail = &scan.permit.0;
                let Ok(client) = protocol::client() else {
                    return;
                };
                for account in due.renew {
                    if mail.paused.load(Ordering::SeqCst) {
                        break;
                    }
                    // 临时故障保留当前凭据，下轮扫描可重试。
                    let _ = mail.renew_cloud_with(&account, &client);
                }
            })
            .map_err(|_| "无法启动 iCloud 登录状态检查")?;
        Ok(())
    }

    fn notify_expired(&self, account: &str) {
        (self.notify)(json!({"kind":"ICLOUD_SESSION","accountId":account,"state":"REAUTH"}));
    }

    pub(super) fn renew_cloud_with(&self, account: &str, transport: &dyn Transport) -> Result<()> {
        let target = self.read(|db| {
            // 避开即将执行的创建任务。等待收件使用独立的 IMAP 授权。
            let busy: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM mail_job WHERE account_id=?1 AND kind='CREATE_ALIAS'
                 AND state IN ('RUNNING','QUEUED')) OR EXISTS(SELECT 1 FROM mail_schedule
                 WHERE account_id=?1 AND enabled=1 AND next_due_at BETWEEN ?2 AND ?2+30000)",
                params![account, now()],
                |r| r.get(0),
            )?;
            if busy {
                return Ok(None);
            }
            account_owner(db, account).map(Some)
        })?;
        let Some(target) = target else { return Ok(()) };
        {
            let mut slot = self.preview.lock().map_err(|_| super::CHANGED)?;
            if !slot.can_renew(account) || slot.renewing.is_some() {
                return Ok(());
            }
            slot.renewing = Some(account.to_owned());
        }
        let stopped = || {
            self.paused.load(Ordering::SeqCst)
                || self
                    .preview
                    .lock()
                    .map_or(true, |s| s.renewing.as_deref() != Some(account))
        };
        let result = (|| {
            if let Some(session) = self.restore_cloud_session(&target)? {
                if session.renew_at > now() {
                    return Ok(());
                }
                let mut flow = Flow {
                    transport,
                    session,
                    stopped: &stopped,
                };
                if flow.session_valid()? && !flow.session.expired() {
                    return self.save_cloud_session(&target, Some(&flow.session), &stopped);
                }
            }
            self.save_cloud_session(&target, None, &stopped)?;
            self.notify_expired(account);
            Ok(())
        })();
        self.preview.lock().map_err(|_| super::CHANGED)?.renewing = None;
        result
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::super::{
        deadline,
        protocol::{Reply, Session},
        LIFETIME,
    };
    use super::*;
    use crate::tests::{call, ready, setup};
    use reqwest::{blocking::Request, header::HeaderMap};

    struct Token<F>(F);
    impl<F: Fn() -> u16> Transport for Token<F> {
        fn send(&self, req: Request) -> Result<Reply> {
            assert_eq!(req.url().path(), "/account/manage/gs/ws/token");
            assert_eq!(req.method(), reqwest::Method::GET);
            Ok(Reply {
                status: (self.0)(),
                headers: HeaderMap::new(),
                data: br#"{"timeOutInterval":"600000"}"#.to_vec(),
            })
        }
    }

    fn setup_cloud(m: &Arc<Mailbox>) -> super::super::Owner {
        let data = call(
            m,
            json!({"action":"saveAccount","service":"ICLOUD","email":"test@icloud.com"}),
        );
        let target = account_owner(&m.db().unwrap(), data["id"].as_str().unwrap()).unwrap();
        let mut session = Session::default();
        session.login_at = now() - 100_000;
        m.save_cloud_session(&target, Some(&session), &|| false)
            .unwrap();
        target
    }

    #[test]
    fn icloud_at_deadline_blocks_access_and_expires_without_network() {
        let (dir, m, _, _) = setup();
        let target = setup_cloud(&m);
        let a = &target.id;
        ready(&m, a, "IMAP");
        let start = now() - LIFETIME;
        assert!(deadline(start, start + LIFETIME - 1).is_some());
        assert!(deadline(start, start + LIFETIME).is_none());
        assert!(deadline(start, start - 1).is_none());
        m.db().unwrap().execute("UPDATE mail_auth SET icloud_login_at=?1,icloud_renew_at=?2 WHERE account_id=?3 AND channel='SERVICE'",rusqlite::params![start,now()+50000,a]).unwrap();
        drop(m);
        let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
        let snapshot = call(&m, json!({"action":"snapshot","summaryOnly":true}));
        let card = snapshot["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == *a)
            .unwrap();
        assert_eq!(card["serviceStatus"], "REAUTH");
        assert_eq!(card["imapStatus"], "READY");
        assert!(m.restore_cloud_session(&target).unwrap().is_none());
        assert!(crate::jobs::ready(&m.db().unwrap(), a, "SERVICE").is_err());
        let due = due_accounts(&m.db().unwrap(), now()).unwrap();
        assert!(due.renew.is_empty());
        assert_eq!(due.expired, std::slice::from_ref(a));
        m.renew_cloud_with(a, &Token(|| panic!("禁止刷新已过期的会话")))
            .unwrap();
        let db = m.db().unwrap();
        assert!(due_accounts(&db, now()).unwrap().expired.is_empty());
        assert!(db.prepare("SELECT 1 FROM mail_auth WHERE account_id=? AND channel='SERVICE' AND status='REAUTH' AND length(protected_value)=0").unwrap().exists([a]).unwrap());
    }

    #[test]
    fn scheduled_login_expiry_after_claim_never_attempts_creation() {
        use crate::jobs::{reserve, Report, Reservation, Work};
        for (late, scheduled, expected) in [
            (true, true, "SKIPPED"),
            (false, true, "SKIPPED"),
            (false, false, "FAILED"),
        ] {
            let (_dir, m, _, _) = setup();
            let account_id = setup_cloud(&m).id;
            let work = Work::Create {
                account_id: account_id.clone(),
                label: "测试".into(),
                count: 1,
            };
            let due = if scheduled { now() } else { 0 };
            let Reservation::Started(job) =
                reserve(&m.db().unwrap(), work, "expired", due).unwrap()
            else {
                panic!("未成功领取任务")
            };
            if late {
                m.db().unwrap().execute(
                    "UPDATE mail_auth SET icloud_login_at=? WHERE account_id=? AND channel='SERVICE'",
                    rusqlite::params![now() - LIFETIME, account_id],
                ).unwrap();
            }
            let mut report = Report::default();
            let result = m.cloud_batch_with(
                &job,
                &mut report,
                &Token(|| {
                    assert!(!late, "到期后不可请求 Apple");
                    401
                }),
            );
            m.finish(&job, report, result).unwrap();
            let summary = &call(&m, json!({"action":"snapshot"}))["jobs"][0];
            assert_eq!(summary["state"], expected);
            let detail = call(&m, json!({"action":"jobDetail","jobId":job.id}));
            assert_eq!(detail["items"][0]["state"], "NOT_SENT");
        }
    }

    #[test]
    fn icloud_scheduler_expires_locally_despite_frequent_plan_and_busy_worker() {
        use std::{sync::mpsc, time::Duration};
        let (dir, m, _, _) = setup();
        let account = setup_cloud(&m).id;
        call(
            &m,
            json!({"action":"saveSchedule","accountId":account,"cron":"*/30 * * * * *","zone":"UTC","enabled":true,"count":1,"revision":0}),
        );
        let end = now() + 90_000;
        m.db().unwrap().execute(
            "UPDATE mail_auth SET icloud_login_at=?,icloud_renew_at=? WHERE account_id=? AND channel='SERVICE'",
            params![end - LIFETIME, end, account],
        ).unwrap();
        let due = due_accounts(&m.db().unwrap(), now()).unwrap();
        assert_eq!(due.next_scan, end);
        assert!(due.expired.is_empty() && due.renew.is_empty());
        m.db().unwrap().execute(
            "UPDATE mail_auth SET icloud_login_at=?,protected_value=X'00' WHERE account_id=? AND channel='SERVICE'",
            rusqlite::params![now() - LIFETIME, account],
        ).unwrap();
        drop(m);
        let (sender, receiver) = mpsc::channel();
        let m = Mailbox::open(dir.path(), true, move |event| sender.send(event).unwrap()).unwrap();
        m.db()
            .unwrap()
            .execute("UPDATE mail_schedule SET next_due_at=?", [now() + 20000])
            .unwrap();
        m.cloud_worker.store(true, Ordering::Release);
        m.cloud_scan_at.store(0, Ordering::Release);
        m.tick().unwrap();
        let event = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            event,
            json!({"accountId":account,"kind":"ICLOUD_SESSION","state":"REAUTH"})
        );
        m.cloud_worker.store(false, Ordering::Release);
        m.cloud_scan_at.store(0, Ordering::Release);
        m.tick().unwrap();
        let next = m.cloud_scan_at.load(Ordering::Acquire);
        assert!((now()..=now() + SCAN_MS).contains(&next));
        assert!(due_accounts(&m.db().unwrap(), now())
            .unwrap()
            .expired
            .is_empty());
        assert!(m.db().unwrap().prepare("SELECT 1 FROM mail_auth WHERE account_id=? AND channel='SERVICE' AND status='REAUTH' AND length(protected_value)=0").unwrap().exists([&account]).unwrap());
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn icloud_scheduler_skips_active_creation_and_releases_worker() {
        let (_dir, m, _, _) = setup();
        let account = setup_cloud(&m).id;
        m.with_cloud_creation(&account, || {
            m.cloud_scan_at.store(0, Ordering::Release);
            m.tick()?;
            let started = std::time::Instant::now();
            while m.cloud_worker.load(Ordering::Acquire) {
                assert!(started.elapsed().as_secs() < 5);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(
            due_accounts(&m.db().unwrap(), now()).unwrap().renew,
            [account]
        );
    }

    #[test]
    fn icloud_idle_timeout_and_foreground_preemption() {
        let (_dir, m, _, _) = setup();
        let target = setup_cloud(&m);
        let a = &target.id;
        let started = now();
        m.renew_cloud_with(a, &Token(|| 200)).unwrap();
        let s = m.restore_cloud_session(&target).unwrap().unwrap();
        assert!((started + 400000..=now() + 400000).contains(&s.renew_at));
        assert!(due_accounts(&m.db().unwrap(), now())
            .unwrap()
            .renew
            .is_empty());
        assert_eq!(
            due_accounts(&m.db().unwrap(), s.renew_at).unwrap().renew,
            std::slice::from_ref(a)
        );
        m.db()
            .unwrap()
            .execute(
                "UPDATE mail_auth SET icloud_renew_at=0 WHERE account_id=? AND channel='SERVICE'",
                [a],
            )
            .unwrap();
        // 续期尚在等待响应时，用户重新登录。旧的 401 不能清除新会话。
        let replacement = now();
        let late = Token(|| {
            m.with_cloud(a, &crate::id(), false, |target, _, stopped| {
                let mut new_session = Session::default();
                new_session.login_at = replacement;
                m.save_cloud_session(&target, Some(&new_session), stopped)?;
                Ok(json!({}))
            })
            .unwrap();
            401
        });
        assert!(m.renew_cloud_with(a, &late).is_err());
        assert_eq!(
            m.restore_cloud_session(&target).unwrap().unwrap().login_at,
            replacement
        );
        m.with_cloud_creation(a, || {
            m.renew_cloud_with(a, &Token(|| panic!("不得与创建争用")))
        })
        .unwrap();
        assert!(m.preview.lock().unwrap().renewing.is_none());
    }
}

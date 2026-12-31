//! 只维护 Apple 登录。使用现有调度时钟，网络请求既不占用调度线程，也不持有数据库锁。
use super::{
    account_owner,
    login::{CheckSource, SessionUpdate},
    protocol::{self, Flow, Transport},
};
use crate::{now, Mailbox, Permit, Result};
use rusqlite::{params, Connection};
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
        mail.cloud_renewed.notify_all();
        mail.cloud_worker.store(false, Ordering::Release);
    }
}

struct Due {
    renew: Vec<String>,
    next_scan: i64,
}

fn due_accounts(db: &Connection, at: i64) -> Result<Due> {
    let mut due = Due {
        renew: Vec::new(),
        next_scan: at + SCAN_MS,
    };
    let mut q = db.prepare_cached(
        "SELECT a.id, s.icloud_renew_at, s.updated_at
         FROM mail_account a
         JOIN mail_address d ON d.id=a.id
         JOIN mail_auth s ON s.account_id=a.id AND s.channel='SERVICE'
         WHERE a.service='ICLOUD' AND s.status='READY' AND d.state='ACTIVE' AND d.deleted_at=0
         AND (s.icloud_renew_at<=?1 OR s.updated_at>?2)
         ORDER BY s.icloud_renew_at",
    )?;
    // 在下次扫描之前有短间隔会话时提前唤醒。时钟回拨只提前复核，不使凭据失效。
    let mut rows = q.query([due.next_scan, at])?;
    while let Some(row) = rows.next()? {
        let next: i64 = row.get(1)?;
        if next <= at || row.get::<_, i64>(2)? > at {
            due.renew.push(row.get(0)?);
        } else {
            due.next_scan = due.next_scan.min(next);
        }
    }
    Ok(due)
}

impl Mailbox {
    pub(crate) fn schedule_cloud_check(self: &Arc<Self>) -> Result<()> {
        let t = now();
        let next = self.cloud_scan_at.load(Ordering::Acquire);
        if !cfg!(windows)
            || self.cloud_worker.load(Ordering::Acquire)
            || t < next && next - t <= SCAN_MS
        {
            return Ok(());
        }
        let due = {
            let Ok(db) = self.db.try_lock() else {
                return Ok(());
            };
            if self.cloud_scan_at.load(Ordering::Acquire) != next {
                return Ok(());
            }
            let due = due_accounts(&db, now())?;
            self.cloud_scan_at.store(due.next_scan, Ordering::Release);
            due
        };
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
            if let Some(session) = self.load_cloud_session(&target, &stopped)? {
                if session.renew_at > now() {
                    return Ok(());
                }
                let mut flow = Flow {
                    transport,
                    session,
                    stopped: &stopped,
                };
                self.check_cloud_session(&target, &mut flow, CheckSource::Renewal)?;
                return Ok(());
            }
            self.save_cloud_session(
                &target,
                SessionUpdate::Reauth(CheckSource::Renewal, "MISSING"),
                &stopped,
            )
        })();
        self.preview.lock().map_err(|_| super::CHANGED)?.renewing = None;
        self.cloud_renewed.notify_all();
        result
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::super::protocol::{Reply, Session};
    use super::*;
    use crate::tests::{call, ready, setup};
    use reqwest::{blocking::Request, header::HeaderMap};
    use serde_json::json;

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
        m.save_cloud_session(&target, SessionUpdate::Verified(&session), &|| false)
            .unwrap();
        target
    }

    #[test]
    fn local_session_unavailable_keeps_protected_data_for_retry() {
        let (_dir, m, _, _) = setup();
        let target = setup_cloud(&m);
        let a = &target.id;
        let sealed = crate::vault::seal(b"fixture", "different-user-context").unwrap();
        m.db()
            .unwrap()
            .execute(
                "UPDATE mail_auth SET protected_value=? WHERE account_id=? AND channel='SERVICE'",
                params![sealed, a],
            )
            .unwrap();
        assert!(m
            .renew_cloud_with(a, &Token(|| panic!("解密失败时不得访问服务端")))
            .is_err());
        let state = card(&m, a);
        assert_eq!(state["serviceStatus"], "READY");
        assert_eq!(state["cloudPending"], true);
        let kept: Vec<u8> = m
            .db()
            .unwrap()
            .query_row(
                "SELECT protected_value FROM mail_auth WHERE account_id=? AND channel='SERVICE'",
                [a],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(kept, sealed);
    }

    #[test]
    fn unresolved_precondition_does_not_prompt_for_login() {
        let (_dir, m, _, _) = setup();
        let target = setup_cloud(&m);
        let err = m.renew_cloud_with(&target.id, &Token(|| 412)).unwrap_err();
        assert!(!err.to_string().contains("重新登录"));
        assert_eq!(card(&m, &target.id)["cloudPending"], true);
    }

    #[test]
    fn icloud_ready_survives_restart_days_and_local_clock_skew() {
        let (dir, m, _, _) = setup();
        let target = setup_cloud(&m);
        let a = &target.id;
        ready(&m, a, "IMAP");
        drop(m);
        for login in [now() - 30 * 86_400_000, 0, now() + 86_400_000] {
            let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
            m.db().unwrap().execute(
                "UPDATE mail_auth SET icloud_login_at=?,icloud_renew_at=0 WHERE account_id=? AND channel='SERVICE'",
                params![login,a],
            ).unwrap();
            drop(m);
            let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
            let card = card(&m, a);
            assert_eq!(card["serviceStatus"], "READY");
            assert!(card.get("cloudExpiresAt").is_none());
            assert_eq!(card["imapStatus"], "READY");
            crate::jobs::ready(&m.db().unwrap(), a, "SERVICE").unwrap();
            assert_eq!(
                due_accounts(&m.db().unwrap(), now()).unwrap().renew,
                std::slice::from_ref(a)
            );
            m.renew_cloud_with(a, &Token(|| 200)).unwrap();
            assert_eq!(
                m.restore_cloud_session(&target).unwrap().unwrap().login_at,
                login
            );
        }
    }

    fn card(m: &Arc<Mailbox>, a: &str) -> serde_json::Value {
        call(m, json!({"action":"snapshot","summaryOnly":true}))["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == a)
            .unwrap()
            .clone()
    }

    #[test]
    fn icloud_scheduled_rejection_after_claim_never_attempts_creation() {
        use crate::jobs::{reserve, Report, Reservation, Work};
        for (scheduled, expected) in [(true, "SKIPPED"), (false, "FAILED")] {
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
            let mut report = Report::default();
            let result = m.cloud_batch_with(&job, &mut report, &Token(|| 401));
            m.finish(&job, report, result).unwrap();
            let summary = &call(&m, json!({"action":"snapshot"}))["jobs"][0];
            assert_eq!(summary["state"], expected);
            let detail = call(&m, json!({"action":"jobDetail","jobId":job.id}));
            assert_eq!(detail["items"][0]["state"], "NOT_SENT");
            assert_eq!(card(&m, &account_id)["serviceStatus"], "REAUTH");
        }
    }

    #[test]
    fn icloud_scheduler_tracks_short_intervals_time_jumps_and_busy_worker() {
        let (_dir, m, _, _) = setup();
        let account = setup_cloud(&m).id;
        let t = now();
        let end = t + 30_000;
        m.db().unwrap().execute(
            "UPDATE mail_auth SET icloud_renew_at=?,updated_at=? WHERE account_id=? AND channel='SERVICE'",
            params![end, t, account],
        ).unwrap();
        let due = due_accounts(&m.db().unwrap(), t).unwrap();
        assert!(due.renew.is_empty());
        assert_eq!(due.next_scan, end);
        for at in [t - 3_600_000, end, end + 3_600_000] {
            assert_eq!(
                due_accounts(&m.db().unwrap(), at).unwrap().renew,
                std::slice::from_ref(&account)
            );
        }
        m.cloud_worker.store(true, Ordering::Release);
        m.cloud_scan_at.store(0, Ordering::Release);
        m.tick().unwrap();
        assert_eq!(m.cloud_scan_at.load(Ordering::Acquire), 0);
        m.cloud_worker.store(false, Ordering::Release);
        m.tick().unwrap();
        assert_eq!(m.cloud_scan_at.load(Ordering::Acquire), end);
        m.db()
            .unwrap()
            .execute(
                "UPDATE mail_address SET state='DISABLED' WHERE id=?",
                [&account],
            )
            .unwrap();
        assert!(due_accounts(&m.db().unwrap(), end)
            .unwrap()
            .renew
            .is_empty());
    }

    #[test]
    fn icloud_temporary_failures_keep_credentials_back_off_and_notify_only_changes() {
        use std::sync::mpsc;
        let (dir, m, _, _) = setup();
        let target = setup_cloud(&m);
        let a = &target.id;
        ready(&m, a, "IMAP");
        drop(m);
        let (send, events) = mpsc::channel();
        let m = Mailbox::open(dir.path(), true, move |event| send.send(event).unwrap()).unwrap();
        let blob = || {
            m.db().unwrap().query_row(
            "SELECT protected_value FROM mail_auth WHERE account_id=? AND channel='SERVICE'",
            [a], |r|r.get::<_,Vec<u8>>(0)).unwrap()
        };
        let before = blob();
        let due = || {
            m.db().unwrap().execute(
            "UPDATE mail_auth SET updated_at=updated_at-3600000,icloud_renew_at=icloud_renew_at-3600000 WHERE account_id=? AND channel='SERVICE'",
            [a]).unwrap()
        };
        let mut previous = 0;
        for (n, status) in [403, 429, 503, 500, 408, 502, 409, 412, 302, 204]
            .into_iter()
            .enumerate()
        {
            assert!(m.renew_cloud_with(a, &Token(|| status)).is_err());
            assert_eq!(blob(), before);
            assert_eq!(card(&m, a)["cloudPending"], true);
            assert_eq!(card(&m, a)["serviceStatus"], "READY");
            let delay: i64 = m.db().unwrap().query_row(
                "SELECT icloud_renew_at-updated_at FROM mail_auth WHERE account_id=? AND channel='SERVICE'",
                [a], |r|r.get(0)).unwrap();
            assert!((1..=1_200_000).contains(&delay));
            assert!(delay >= previous && (n != 1 || delay > previous));
            previous = delay;
            if n == 0 {
                assert_eq!(
                    events.try_recv().unwrap(),
                    json!({"accountId":a,"kind":"ICLOUD_SESSION","state":"READY","cloudPending":true})
                );
            }
            assert!(events.try_recv().is_err());
            m.renew_cloud_with(a, &Token(|| panic!("退避期间不得请求")))
                .unwrap();
            due();
        }
        m.renew_cloud_with(a, &Token(|| 200)).unwrap();
        assert_ne!(card(&m, a)["cloudPending"], true);
        assert_eq!(events.try_recv().unwrap()["state"], "READY");
        due();
        m.renew_cloud_with(a, &Token(|| 401)).unwrap();
        assert_eq!(events.try_recv().unwrap()["state"], "REAUTH");
        assert!(blob().is_empty());
        assert_eq!(card(&m, a)["imapStatus"], "READY");
        assert!(due_accounts(&m.db().unwrap(), now())
            .unwrap()
            .renew
            .is_empty());
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn icloud_unexpected_token_or_timeout_keeps_ready_and_recovers_on_retry() {
        struct TokenBody(Option<&'static str>);
        impl Transport for TokenBody {
            fn send(&self, req: Request) -> Result<Reply> {
                assert_eq!(req.url().path(), "/account/manage/gs/ws/token");
                Ok(Reply {
                    status: 200,
                    headers: HeaderMap::new(),
                    data: self.0.ok_or("模拟超时")?.as_bytes().to_vec(),
                })
            }
        }
        let (_dir, m, _, _) = setup();
        let target = setup_cloud(&m);
        let a = &target.id;
        for data in [
            Some("<html>no session</html>"),
            Some("[]"),
            Some("null"),
            Some(""),
            Some(r#"{"success":false}"#),
            Some(r#"{"errors":["unexpected"]}"#),
            Some(r#"{"timeOutInterval":"bad"}"#),
            None,
        ] {
            m.db().unwrap().execute("UPDATE mail_auth SET icloud_renew_at=0 WHERE account_id=? AND channel='SERVICE'", [a]).unwrap();
            assert!(m.renew_cloud_with(a, &TokenBody(data)).is_err());
            assert_eq!(card(&m, a)["cloudPending"], true);
            assert!(m.restore_cloud_session(&target).unwrap().is_some());
        }
        for body in [r#"{"timeOutInterval":1}"#, r#"{"hsa2Required":true}"#] {
            m.db().unwrap().execute("UPDATE mail_auth SET icloud_renew_at=0 WHERE account_id=? AND channel='SERVICE'", [a]).unwrap();
            let start = now();
            m.renew_cloud_with(a, &TokenBody(Some(body))).unwrap();
            assert_eq!(card(&m, a)["cloudPending"], false);
            if body.contains("timeOutInterval") {
                assert!(
                    m.restore_cloud_session(&target).unwrap().unwrap().renew_at >= start + 30_000
                );
            } else {
                assert_eq!(card(&m, a)["serviceStatus"], "REAUTH");
                assert!(m.restore_cloud_session(&target).unwrap().is_none());
            }
        }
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
    fn reuse_waits_for_inflight_renewal_before_opening_saved_session() {
        use std::{sync::mpsc, time::Duration};
        let (_dir, m, _, _) = setup();
        let target = setup_cloud(&m);
        let a = &target.id;
        let (started, ready) = mpsc::channel();
        let (release, go) = mpsc::channel();
        let (read, reading) = mpsc::channel();
        std::thread::scope(|s| {
            let mailbox = &m;
            let renew = s.spawn(move || {
                mailbox.renew_cloud_with(
                    a,
                    &Token(|| {
                        started.send(()).unwrap();
                        go.recv_timeout(Duration::from_secs(4)).unwrap();
                        200
                    }),
                )
            });
            ready.recv_timeout(Duration::from_secs(4)).unwrap();
            let foreground = s.spawn(|| {
                m.with_cloud_creation(a, || {
                    m.verified_cloud_flow(
                        &target,
                        &|| false,
                        &Token(|| {
                            read.send(()).unwrap();
                            200
                        }),
                        CheckSource::Creation,
                    )?;
                    Ok(())
                })
            });
            let early = reading.recv_timeout(Duration::from_millis(100)).is_ok();
            release.send(()).unwrap();
            let renewed = renew.join().unwrap();
            foreground.join().unwrap().unwrap();
            assert!(!early);
            renewed.unwrap();
            reading.recv_timeout(Duration::from_secs(1)).unwrap();
        });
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
            m.with_cloud(
                a,
                &crate::id(),
                crate::api::CloudRequest::Login,
                |target, _, stopped| {
                    let mut new_session = Session::default();
                    new_session.login_at = replacement;
                    m.save_cloud_session(&target, SessionUpdate::Verified(&new_session), stopped)?;
                    Ok(json!({}))
                },
            )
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

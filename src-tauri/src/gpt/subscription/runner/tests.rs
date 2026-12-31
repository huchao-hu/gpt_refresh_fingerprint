use super::*;
use crate::{
    data_location::with_sandbox_runtime,
    gpt::{test_request, tests::login_fixture},
};
use serde_json::json;
use std::sync::mpsc;

// 单元测试中直接领取编号时指定的窗口，用于覆盖原先的 32 个边界。
const BATCH: usize = 32;

#[path = "dispatch_tests.rs"]
mod dispatch;
#[path = "writes_tests.rs"]
mod writes;

#[path = "independent.rs"]
mod independent;
pub(super) use dispatch::SelectionGate;

#[cfg(windows)]
#[test]
fn large_settings_defer_only_the_first_count_and_invalidate_on_change() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|path| Ok(path.to_owned())).unwrap();
        let req = |value| test_request(app, value).unwrap();
        let id = login_fixture(&path, "counts@example.test");
        req(json!({"action":"setSubscriptionSchedule","id":id,"schedule":{"mode":"follow"}}));
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "WITH RECURSIVE s(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM s WHERE i<1000)
             INSERT INTO subscriptions(account_id,period,tier,authorized_until)
             SELECT 'row-'||i,30,4,253402300799 FROM s;",
        )
        .unwrap();
        let settings = || req(json!({"action":"subscriptionSettings"}));
        let counts = || req(json!({"action":"subscriptionCounts","version":0}));
        let initial = settings();
        assert_eq!(initial["minutes"], 60);
        assert!(initial["counts"].is_null());
        let first = counts();
        assert_eq!(
            first
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["total"].as_u64().unwrap())
                .sum::<u64>(),
            1001
        );
        assert_eq!(settings()["counts"], first);
        db.execute(
            "UPDATE subscriptions SET failure='authorization' WHERE account_id='row-9'",
            [],
        )
        .unwrap();
        assert!(settings()["counts"].is_null());
        let changed = counts();
        assert!(changed
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["custom"] == true && r["invalid"] == 1));
        assert_eq!(settings()["counts"], changed);
        assert!(test_request(app, json!({"action":"subscriptionCounts","version":1})).is_err());
    });
}

// 每次假查询由测试单独放行。使用真实的任务入口、SQLite、并发控制和结果提交。
struct Gate(tokio::sync::oneshot::Sender<Lookup>);

impl Gate {
    fn send(self, result: impl Into<Lookup>) -> Result<(), Lookup> {
        self.0.send(result.into())
    }

    fn is_closed(&self) -> bool {
        self.0.is_closed()
    }
}

#[derive(Clone)]
struct Probe {
    started: mpsc::Sender<(String, Gate)>,
    completed: mpsc::Sender<Value>,
}
impl Driver for Probe {
    async fn lookup(&self, job: &Job) -> Lookup {
        assert_eq!(job.session.as_ref().unwrap().workspace, "home");
        assert!(job.proxy.is_none());
        let (gate, wait) = tokio::sync::oneshot::channel();
        self.started
            .send((job.email().to_string(), Gate(gate)))
            .unwrap();
        tokio::time::timeout(Duration::from_secs(12), wait)
            .await
            .unwrap()
            .unwrap()
    }
    fn emit(&self, event: Value) {
        if event["running"] == false {
            let _ = self.completed.send(event);
        }
    }
}

struct Harness {
    state: Arc<AppRuntimeState>,
    started: mpsc::Receiver<(String, Gate)>,
    completed: mpsc::Receiver<Value>,
    task: Option<std::thread::JoinHandle<()>>,
}

impl Harness {
    fn start(state: &Arc<AppRuntimeState>) -> Self {
        let (start, started) = mpsc::channel();
        let (finish, completed) = mpsc::channel();
        let task = launch(
            state.clone(),
            Probe {
                started: start,
                completed: finish,
            },
        )
        .unwrap();
        state.gpt.subscriptions.notify_both();
        Self {
            state: state.clone(),
            started,
            completed,
            task: Some(task),
        }
    }
    fn next(&self) -> (String, Gate) {
        self.started
            .recv_timeout(Duration::from_secs(6))
            .expect("没有启动查询")
    }
    fn done(&self) -> Value {
        self.completed
            .recv_timeout(Duration::from_secs(6))
            .expect("没有提交结果")
    }
    fn refresh(&self, id: &str) -> Value {
        test_request(&self.state, json!({"action":"refreshSubscription","id":id})).unwrap()
    }
    fn activity(&self, ids: &[String]) -> Value {
        test_request(
            &self.state,
            json!({"action":"subscriptionActivity","ids":ids}),
        )
        .unwrap()
    }
    fn shutdown(&mut self) {
        if let Some(task) = self.task.take() {
            self.state.shutdown_flag.store(true, Ordering::Release);
            self.state.gpt.stop_subscriptions();
            task.join().unwrap();
        }
    }
}
impl Drop for Harness {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn save(app: &AppRuntimeState, automatic: usize, manual: usize, version: u64) {
    test_request(
        app,
        json!({"action":"saveSubscriptionSettings","settings":{
            "enabled":true,"minutes":60,"plans":["PLUS"],"version":version,
            "concurrency":automatic,"manualConcurrency":manual,"proxy":{"mode":"default"}
        }}),
    )
    .unwrap();
}

fn follow(app: &AppRuntimeState, id: &str) {
    test_request(
        app,
        json!({"action":"setSubscriptionSchedule","id":id,"schedule":{"mode":"follow"}}),
    )
    .unwrap();
}

fn activity(queue: &Queue) -> Value {
    json!(queue.activity(&[]).unwrap())
}

#[test]
fn increment_automatic_first_shares_one_commit_with_manual() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let id = login_fixture(&path, "overlap@example.test");
        follow(app, &id);
        let runner = Harness::start(app);
        let (_, gate) = runner.next();
        runner.refresh(&id);
        runner.refresh(&id);
        let progress =
            || test_request(app, json!({"action":"subscriptionProgress","version":0})).unwrap();
        let active = progress();
        assert_eq!(active["activity"]["automatic"]["running"], 1);
        assert_eq!(
            active["activity"]["manual"],
            json!({"queued":0,"running":0})
        );
        assert_eq!(active["groups"][0]["queued"], 0);
        gate.send(Ok(None)).unwrap();
        let event = runner.done();
        assert_eq!(event["manual"], true);
        assert_eq!(event["result"]["operation"], 1);
        let saved = progress();
        assert_eq!(saved["activity"]["automatic"]["running"], 0);
        assert_eq!(saved["groups"][0]["automatic"], 1);
        assert_eq!(saved["groups"][0]["noPaid"], 1);
        assert_eq!(saved["capacity"]["pendingWrites"], 0);
        assert!(runner.started.try_recv().is_err());
    });
}

#[test]
fn plan_sync_shares_one_lookup_and_publishes_only_visible_plan_fields() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let id = login_fixture(&path, "subscription-plan@example.test");
        save(app, 1, 1, 0);
        follow(app, &id);
        let runner = Harness::start(app);
        let panel = || test_request(app, json!({"action":"subscriptionRows","ids":[id]})).unwrap();
        let (_, gate) = runner.next();
        runner.refresh(&id);
        gate.send(Lookup {
            plan: Some("PRO"),
            expiry: Err(Failure::Connection),
        })
        .unwrap();
        let event = runner.done();
        assert_eq!(event["manual"], true);
        assert_eq!(event["result"]["change"], "plan");
        let partial = panel();
        let plan = &partial["plans"][&id];
        assert_eq!(plan.as_object().unwrap().len(), 4);
        assert_eq!(plan["plan"], "PRO");
        assert_eq!(plan["planSource"], "subscription");
        assert!(plan["planAt"].as_u64().unwrap() > 0);
        assert_eq!(plan["planError"], "");
        assert_eq!(partial["items"][&id]["failure"], "network");
        assert_eq!(partial["items"][&id]["pause"], "plan");
        assert_eq!(partial["items"][&id]["confirmedAt"], 0);
        assert!(worker::prepare(app, &id, true).unwrap().is_none());
        assert!(runner.started.try_recv().is_err());

        // 手动刷新仍可用。局部补读和整页读取应得到相同的套餐，不重复传递整页套餐。
        let until = now() + 7200;
        runner.refresh(&id);
        let (_, gate) = runner.next();
        gate.send(Lookup {
            plan: Some("TEAM"),
            expiry: Ok(Some(until)),
        })
        .unwrap();
        assert_eq!(runner.done()["result"]["change"], "plan");
        let complete = panel();
        assert_eq!(complete["items"][&id]["until"], until);
        assert_eq!(complete["plans"][&id]["plan"], "TEAM");
        let list = test_request(app, json!({"action":"list"})).unwrap();
        assert!(list["subscriptions"].get("plans").is_none());
        for key in ["plan", "planAt", "planSource", "planError"] {
            assert_eq!(list["accounts"][0][key], complete["plans"][&id][key]);
        }
        assert!(runner.started.try_recv().is_err());
    });
}

#[test]
fn plan_sync_manual_reentry_wakes_only_due_followers_without_waiting_for_idle_poll() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let id = login_fixture(&path, "returning@example.test");
        let later = login_fixture(&path, "later@example.test");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute("UPDATE accounts SET plan='PRO'", []).unwrap();
        let other = login_fixture(&path, "other@example.test");
        save(app, 2, 1, 0);
        follow(app, &id);
        follow(app, &later);
        follow(app, &other);
        let base = now() - 1800;
        db.execute(
            "UPDATE subscriptions SET plan_at=?1 WHERE account_id=?2",
            rusqlite::params![base, later],
        )
        .unwrap();
        let runner = Harness::start(app);
        // 首批只有另一个账号符合条件，调度器已进入空闲轮询。
        let (name, first) = runner.next();
        assert_eq!(name, "other@example.test");
        let result = Lookup {
            plan: Some("PLUS"),
            expiry: Ok(Some(base + 3600)),
        };
        runner.refresh(&later);
        let (name, early) = runner.next();
        assert_eq!(name, "later@example.test");
        early.send(result).unwrap();
        assert_eq!(runner.done()["result"]["change"], "plan");
        let page = test_request(app, json!({"action":"subscriptionRows","ids":[later]})).unwrap();
        assert_eq!(page["items"][&later]["nextAt"], base + 3600);
        runner.refresh(&id);
        let (name, manual) = runner.next();
        assert_eq!(name, "returning@example.test");
        manual.send(result).unwrap();
        assert_eq!(runner.done()["result"]["change"], "plan");
        // 原自动计划已经到期。套餐重回选中范围时应直接按原计划执行。
        let (name, automatic) = runner
            .started
            .recv_timeout(Duration::from_secs(2))
            .expect("套餐重新符合条件后仍在等待空闲轮询");
        assert_eq!(name, "returning@example.test");
        automatic.send(result).unwrap();
        assert_eq!(runner.done()["manual"], false);
        first.send(result).unwrap();
        assert_eq!(runner.done()["result"]["change"], "account");
        assert!(runner.started.try_recv().is_err());
    });
}

#[test]
fn increment_capacity_and_sealed_manual_requests_do_not_overstate_progress() {
    let mut q = Queue::default();
    q.limits = Some(subscriptions::Limits {
        automatic: 4,
        manual: 2,
    });
    q.enqueue("manual".into()).unwrap();
    assert_eq!(q.take(Lane::Manual, BATCH), ["manual"]);
    assert_eq!(activity(&q)["preparing"], 1);
    assert_eq!(activity(&q)["manual"]["running"], 0);
    assert!(q.begin("manual"));
    assert_eq!(activity(&q)["manual"]["running"], 1);
    assert_eq!(q.seal("manual", 0), None);
    q.admit("manual".into(), now()).unwrap();
    assert!(q.scheduled().is_empty());
    assert_eq!(activity(&q)["saving"], 1);
    assert_eq!(activity(&q)["manual"]["running"], 0);
    assert!(q.finish("manual"));
}

#[test]
fn increment_coincident_manual_and_scheduled_work_shares_one_query() {
    let mut q = Queue::default();
    q.limits = Some(subscriptions::Limits {
        automatic: 1,
        manual: 1,
    });
    q.enqueue("same".into()).unwrap();
    q.enqueue("next".into()).unwrap();
    assert_eq!(q.take(Lane::Manual, BATCH), ["same"]);
    assert!(q.begin("same"));
    q.admit("same".into(), 17).unwrap();
    q.admit("next".into(), 17).unwrap();
    assert_eq!(activity(&q)["manual"]["queued"], 1);
    assert_eq!(q.take(Lane::Automatic, BATCH), ["next"]);
    assert_eq!(activity(&q)["manual"]["queued"], 0);
    assert!(!q.cancel("next").unwrap());
    assert!(q.begin("next"));
    assert_eq!(q.seal("same", 0), Some(17));
    assert_eq!(q.seal("next", 0), Some(17));
    assert!(q.finish("same"));
    assert!(q.finish("next"));
    assert!(q.idle());
}

fn candidate(app: &AppRuntimeState) -> R<Option<String>> {
    let jobs = &app.gpt.subscriptions;
    jobs.wake();
    jobs.configure(app)?;
    jobs.fill(app)?;
    let id = jobs.queue().scheduled().into_iter().next();
    jobs.wake();
    Ok(id)
}

#[cfg(windows)]
#[test]
fn pending_logout_pauses_refresh_in_both_page_and_row_results() {
    use crate::gpt::{model::Receipt, Database};
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|path| Ok(path.to_owned())).unwrap();
        let id = login_fixture(&path, "pending@example.test");
        let req = |value| test_request(app, value).unwrap();
        req(json!({"action":"setSubscriptionSchedule","id":id,"schedule":{"mode":"follow"}}));
        let (task, _) = Database::activity_authorization(&path, &id)
            .unwrap()
            .unwrap();
        let receipt = Receipt::prepare(&path, &task).unwrap();
        app.gpt.restrictions.remember_logout(&id, receipt);
        assert_eq!(candidate(app).unwrap(), None);
        let list = req(json!({"action":"list"}));
        let panel = req(json!({"action":"subscriptionRows","ids":[id]}));
        assert_eq!(panel["items"][&id], list["subscriptions"]["items"][&id]);
        assert_eq!(panel["items"][&id]["pause"], "authorization");
        assert!(panel["items"][&id]["nextAt"].is_null());
        assert!(worker::prepare(app, &id, false).is_err());
        app.gpt.restrictions.reviewed(&path, &id).unwrap();
        assert_eq!(candidate(app).unwrap(), Some(id));
    });
}

#[cfg(windows)]
#[test]
fn primary_only_rechecks_policy_and_does_not_hold_directory_lock_during_lookup() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|path| Ok(path.to_owned())).unwrap();
        let id = login_fixture(&path, "selected@example.test");
        let ignored = login_fixture(&path, "ignored@example.test");
        let req = |value| test_request(app, value);
        assert!(candidate(app).unwrap().is_none());
        let settings = req(json!({"action":"subscriptionSettings"})).unwrap();
        assert_eq!(settings["minutes"], 60);
        req(json!({"action":"setSubscriptionSchedule","id":id,"schedule":{"mode":"follow"}}))
            .unwrap();
        assert_eq!(candidate(app).unwrap().as_ref(), Some(&id));
        app.singleton_conflict.store(true, Ordering::SeqCst);
        assert!(candidate(app).is_err());
        assert!(req(json!({"action":"refreshSubscription","id":id})).is_err());
        app.singleton_conflict.store(false, Ordering::SeqCst);
        {
            let _running = app.gpt.tasks.start(9).unwrap();
            assert!(candidate(app).unwrap().is_none());
        }
        assert!(worker::prepare(app, &ignored, true).unwrap().is_none());
        let runner = Harness::start(app);
        let (email, gate) = runner.next();
        assert_eq!(email, "selected@example.test");
        assert_eq!(req(json!({"action":"list"})).unwrap()["total"], 2);
        let until = now() + 86400;
        gate.send(Ok(Some(until))).unwrap();
        runner.done();
        assert!(worker::prepare(app, &id, true).unwrap().is_none());
        runner.refresh(&id);
        let (_, gate) = runner.next();
        req(json!({"action":"saveSubscriptionSettings","settings":{
            "enabled":false,"minutes":60,"plans":[],"version":0,"concurrency":1,
            "manualConcurrency":3,"proxy":{"mode":"default"}
        }}))
        .unwrap();
        let until = until + 3600;
        gate.send(Ok(Some(until))).unwrap();
        runner.done();
        let panel = req(json!({"action":"subscriptionRows","ids":[id,ignored]})).unwrap();
        assert_eq!(panel["items"][&id]["until"], until);
        assert_eq!(panel["items"][&id]["pause"], "global");
        assert!(panel["items"].get(&ignored).is_none());
        runner.refresh(&id);
        runner.next().1.send(Err(Failure::Restricted)).unwrap();
        runner.done();
        let list = req(json!({"action":"list"})).unwrap();
        assert_eq!(list["subscriptions"]["items"][&id]["until"], until);
        assert_eq!(list["subscriptions"]["items"][&id]["failure"], "restricted");
        assert!(list["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["status"] == "available" && a["plan"] == "PLUS"));
        app.shutdown_flag.store(true, Ordering::SeqCst);
        assert!(req(json!({"action":"refreshSubscription","id":id})).is_err());
    });
}

#[test]
fn increment_saved_capacity_bounds_admission_and_wake_invalidates_queued_only() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        save(app, 4, 2, 0);
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute(
            "WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<8)
            INSERT INTO subscriptions(account_id,period,tier,authorized_until,plan_at)
            SELECT n,-1,4,?1+40000,?1-3601 FROM ids",
            [now()],
        )
        .unwrap();
        let jobs = &app.gpt.subscriptions;
        jobs.configure(app).unwrap();
        jobs.fill(app).unwrap();
        assert_eq!(
            jobs.queue().take(Lane::Automatic, BATCH),
            ["1", "2", "3", "4"]
        );
        assert_eq!(activity(&jobs.queue())["automatic"]["queued"], 4);
        for id in ["1", "2", "3", "4"] {
            assert!(jobs.queue().begin(id));
        }
        save(app, 2, 2, 1);
        assert_eq!(
            activity(&jobs.queue())["automatic"],
            json!({"running":4,"queued":0})
        );
        jobs.configure(app).unwrap();
        jobs.fill(app).unwrap();
        for id in ["1", "2"] {
            jobs.queue().finish(id);
            assert!(jobs.queue().take(Lane::Automatic, BATCH).is_empty());
        }
        jobs.queue().finish("3");
        assert_eq!(jobs.queue().take(Lane::Automatic, BATCH), ["5"]);
    });
}

#[test]
fn increment_result_write_preempts_summary_and_failure_blocks_new_work() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let id = login_fixture(&path, "write-pause@example.test");
        let jobs = &app.gpt.subscriptions;
        follow(app, &id);
        {
            let _pending = jobs.pending_write();
            let progress = jobs.progress(app, 0).unwrap();
            assert_eq!(progress["deferred"], true);
            assert_eq!(progress["pendingWrites"], 1);
            assert_eq!(progress["activity"]["automatic"]["queued"], 0);
        }
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TRIGGER fail_sub BEFORE UPDATE OF automatic_at ON subscriptions
             BEGIN SELECT RAISE(ABORT,'simulated'); END;",
        )
        .unwrap();
        let job = worker::prepare(app, &id, true).unwrap().unwrap();
        assert!(writer::commit_one(app, job, Ok(None).into()).is_err());
        let paused = jobs.progress(app, 0).unwrap();
        assert_eq!(paused["capacity"]["reason"], "storage");
        assert_eq!(paused["capacity"]["pendingWrites"], 0);
        assert_eq!(paused["groups"][0]["confirmed"], 0);
        assert_eq!(paused["groups"][0]["queued"], 1);
        assert!(jobs.fill(app).unwrap().is_none());
        db.execute("DROP TRIGGER fail_sub", []).unwrap();
        assert_eq!(candidate(app).unwrap().as_ref(), Some(&id));
        let job = worker::prepare(app, &id, true).unwrap().unwrap();
        writer::commit_one(app, job, Ok(None).into()).unwrap();
        let done = jobs.progress(app, 0).unwrap();
        assert_eq!(done["groups"][0]["automatic"], 1);
        assert_eq!(done["groups"][0]["queued"], 0);
        assert_eq!(done["capacity"]["saved"], 1);
    });
}

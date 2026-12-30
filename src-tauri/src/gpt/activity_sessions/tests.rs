use super::*;

#[test]
fn device_response_preserves_current_marker_and_masks_private_fields() {
    // 保留抓包的字段结构，会话编号、设备名和地区使用测试数据。
    let body = br#"{"show_session_manager":true,"devices":[
      {"session_id":"fixture-current","is_current_device":true,"display_name":"private-name",
       "platform":"windows","last_signed_in_timestamp_second":1735900000,
       "last_signed_in_city":"Test City","last_signed_in_country":"ZZ",
       "app_sessions":[{"client_name":"ChatGPT Web"}]},
      {"session_id":"fixture-other","is_current_device":false,"display_name":"other"}
    ]}"#;
    let rows = read_list(&body[..]).unwrap();
    assert!(known_current(&rows));
    assert!(complete_ids(&rows));
    let current = json!(rows[0].view(None, true));
    assert_eq!(current["name"], "ChatGPT Web");
    assert_eq!(current["current"], true);
    assert_eq!(current["lastLoginAt"], 1735900000);
    assert_eq!(current["platform"], "Windows");
    assert!(current["location"].is_null());
    assert!(current.get("sessionId").is_none());
    assert!(current.get("session_id").is_none());
    assert_eq!(
        json!(rows[0].view(None, false))["location"].as_str(),
        Some("Test City，ZZ")
    );
    assert_eq!(json!(rows[1].view(None, true))["name"], "登录设备");
    assert!(read_list(&br#"{"show_session_manager":false}"#[..]).is_err());
    assert!(!known_current(&rows[1..]));
}

#[test]
fn exit_tickets_are_bound_to_account_target_and_original_read() {
    let runtime = ActivitySessions::default();
    let snapshot = || Snapshot {
        account: "owner".into(),
        version: [1; 32],
        created: Instant::now(),
        all: Some("all".into()),
        tickets: vec![("one".into(), "fixture-other".into())],
    };
    runtime.slot().snapshot = Some(snapshot());
    assert!(runtime.consume("other", Action::Revoke("one")).is_err());
    assert!(runtime
        .consume("owner", Action::Revoke("fixture-current"))
        .is_err());
    assert!(runtime.consume("owner", Action::Revoke("all")).is_err());
    assert!(runtime.consume("owner", Action::LogoutAll("one")).is_err());
    let (version, target) = runtime
        .consume("owner", Action::Revoke("one"))
        .unwrap()
        .unwrap();
    assert_eq!(version, [1; 32]);
    assert!(matches!(target, Target::One(id) if id == "fixture-other"));
    assert!(runtime.consume("owner", Action::Revoke("one")).is_err());
    assert!(runtime.consume("owner", Action::LogoutAll("all")).is_err());
    let mut expired = snapshot();
    expired.created -= SNAPSHOT_TTL + Duration::from_secs(1);
    runtime.slot().snapshot = Some(expired);
    assert!(runtime.consume("owner", Action::LogoutAll("all")).is_err());
    runtime.slot().snapshot = Some(snapshot());
    runtime.consume("owner", Action::List).unwrap();
    assert!(runtime.consume("owner", Action::LogoutAll("all")).is_err());
}

#[test]
fn recognizes_acknowledgments_without_guessing_uncertain_exits() {
    let target = Target::One("fixture-other".into());
    assert!(matches!(
        exit_response(&target, 401, &b""[..]),
        Err(ExitError::Rejected(TaskFailure::InvalidSession))
    ));
    assert!(matches!(endpoint_error(403), TaskFailure::Other(_)));
    assert!(matches!(
        exit_response(&target, 429, &b""[..]),
        Err(ExitError::Limited)
    ));
    assert!(matches!(
        exit_response(&target, 504, &b""[..]),
        Err(ExitError::Timeout)
    ));
    assert!(exit_response(
        &target,
        200,
        &br#"{"revoked_unified_sessions":[],"revoked_app_sessions":[]}"#[..]
    )
    .is_ok());
    assert!(exit_response(&Target::All, 200, &b"null"[..]).is_ok());
    assert!(matches!(
        exit_response(&Target::All, 200, &b"{}"[..]),
        Err(ExitError::Unknown)
    ));
    assert!(matches!(
        exit_response(&target, 500, &b"null"[..]),
        Err(ExitError::Unknown)
    ));
    assert!(matches!(
        exit_response(
            &target,
            403,
            &br#"{"error":{"code":"account_deactivated"}}"#[..]
        ),
        Err(ExitError::Rejected(TaskFailure::Official(_)))
    ));
}

#[test]
fn list_limit_includes_two_hundred_devices() {
    for n in [0, 1, 200, 201] {
        let raw = json!({"show_session_manager":true,"devices":vec![json!({});n]}).to_string();
        assert_eq!(read_list(raw.as_bytes()).is_ok(), n <= 200);
    }
}

#[cfg(windows)]
mod offline {
    use super::*;
    use crate::{
        data_location::with_sandbox_runtime,
        gpt::{model::Kind, test_request, tests::login_fixture, OfficialRejection, Task},
    };
    use rusqlite::Connection;
    use std::{
        cell::{Cell, RefCell},
        collections::VecDeque,
    };

    // 同名设备故意换序。只接受原会话编号，额外的读取或提交直接让测试失败。
    struct Fake {
        lists: RefCell<VecDeque<Result<Vec<Device>, TaskFailure>>>,
        submission: RefCell<Option<Result<(), ExitError>>>,
        posts: Cell<usize>,
    }

    fn devices(ids: &[&str]) -> Vec<Device> {
        ids.iter()
            .map(|id| {
                serde_json::from_value(json!({
                    "session_id":id,"is_current_device":*id=="here","display_name":"Codex",
                    "platform":if *id=="mac" {"macos"}else{"windows"}
                }))
                .unwrap()
            })
            .collect()
    }

    impl Fake {
        fn new(rows: Vec<Device>, post: Result<(), ExitError>) -> Self {
            Self {
                lists: RefCell::new(VecDeque::from([Ok(rows)])),
                submission: RefCell::new(Some(post)),
                posts: Cell::new(0),
            }
        }
        fn then(self, result: Result<Vec<Device>, TaskFailure>) -> Self {
            self.lists.borrow_mut().push_back(result);
            self
        }
        fn check(&self, posts: usize) {
            assert_eq!(self.posts.get(), posts);
            assert!(self.lists.borrow().is_empty());
        }
    }
    impl SessionApi for Fake {
        fn list(&self) -> Result<Vec<Device>, TaskFailure> {
            self.lists.borrow_mut().pop_front().expect("额外读取列表")
        }
        fn exit(&self, target: &Target) -> Result<(), ExitError> {
            if let Target::One(id) = target {
                assert_eq!(id, "mac")
            }
            self.posts.set(self.posts.get() + 1);
            self.submission.borrow_mut().take().expect("重复退出")
        }
    }

    fn simulate(test: impl FnOnce(&mut Operation<'_>, &std::path::Path)) {
        with_sandbox_runtime(|app| {
            let path = app.storage.with_gpt(|path| Ok(path.to_owned())).unwrap();
            let id = login_fixture(&path, "sandbox@example.test");
            app.gpt.restrictions.restore(&path).unwrap();
            let mut op = Operation {
                app,
                id: &id,
                privacy: false,
                authorization: None,
            };
            test(&mut op, &path)
        });
    }
    fn request(op: &mut Operation<'_>, api: &Fake, all: bool, timeout: bool) -> R<Value> {
        let meter = crate::gpt::metrics::TaskMeter::begin().unwrap();
        let (pending, _) = op
            .app
            .storage
            .with_gpt(|path| Ok(Database::activity_authorization(path, op.id)?.unwrap()))
            .unwrap();
        let checking = Cell::new(false);
        let reads = api.lists.borrow().len();
        let reply = op.execute(
            pending,
            api,
            Some(if all {
                Target::All
            } else {
                Target::One("mac".into())
            }),
            || checking.set(true),
        );
        assert_eq!(checking.get(), timeout);
        let totals = meter.totals();
        assert_eq!((totals.reads, totals.decrypts, totals.lists), (1, 1, 1));
        assert_eq!(totals.exits, api.posts.get());
        assert_eq!(totals.rechecks, reads - 1);
        reply.map(|result| json!(result))
    }

    #[test]
    fn single_exit_confirms_target_once_and_only_retries_the_right_row() {
        simulate(|op, _| {
            for timeout in [false, true] {
                let api = if timeout {
                    Fake::new(devices(&["mac", "pc", "here"]), Err(ExitError::Timeout))
                        .then(Ok(devices(&["pc", "here", "mac"])))
                } else {
                    Fake::new(
                        devices(&["pc", "here", "mac"]),
                        Err(ExitError::Rejected(endpoint_error(403))),
                    )
                };
                let data = request(op, &api, false, timeout).unwrap();
                api.check(1);
                assert_eq!(
                    data["retry"],
                    json!({"kind":"one","index":2,"timeout":timeout})
                );
                assert_eq!(data["devices"][0]["current"], true);
                let ticket = data["devices"][2]["ticket"].as_str().unwrap();
                let sessions = &op.app.gpt.activity_sessions;
                assert!(
                    matches!(sessions.consume(op.id,Action::Revoke(ticket)), Ok(Some((_,Target::One(id)))) if id=="mac")
                );
                assert!(sessions.consume(op.id, Action::Revoke(ticket)).is_err());
            }
            for ids in [
                &["pc", "here"][..],
                &["mac", "here", "mac"],
                &["here", ""],
                &["mac", "pc"],
            ] {
                let api = Fake::new(devices(ids), Ok(()));
                assert_eq!(
                    request(op, &api, false, false).is_ok(),
                    ids == ["pc", "here"]
                );
                api.check(0);
            }
            let mut rows = devices(&["here", "mac"]);
            rows[0].is_current_device = Some(false);
            rows[1].is_current_device = Some(true);
            let api = Fake::new(rows, Ok(()));
            assert!(request(op, &api, false, false).is_err());
            api.check(0);
            for timeout in [false, true] {
                let api = Fake::new(
                    devices(&["here", "mac"]),
                    if timeout {
                        Err(ExitError::Timeout)
                    } else {
                        Ok(())
                    },
                )
                .then(Ok(devices(&["here"])));
                let data = request(op, &api, false, timeout).unwrap();
                api.check(1);
                assert!(data.get("retry").is_none());
                assert_eq!(data["devices"].as_array().unwrap().len(), 1);
            }
        })
    }

    #[test]
    fn inconclusive_exit_never_resubmits_and_invalid_session_locks_three_actions() {
        simulate(|op, path| {
            for follow in [
                Ok(devices(&["here", "mac"])),
                Err(endpoint_error(403)),
                Err(endpoint_error(429)),
            ] {
                let api = Fake::new(devices(&["here", "mac"]), Ok(())).then(follow);
                let data = request(op, &api, false, false).unwrap();
                assert_eq!(data["result"], "uncertain");
                api.check(1);
            }
            let api = Fake::new(devices(&["mac", "here"]), Err(ExitError::Timeout))
                .then(Err(endpoint_error(401)));
            let data = request(op, &api, false, true).unwrap();
            api.check(1);
            assert_eq!(data["exitUnconfirmed"], true);
            assert_eq!(data["restriction"]["reason"], "invalidSession");
            let view = Database::one(path, op.id).unwrap().view();
            assert_eq!(view["status"], "retired");
            assert_eq!(view["token"]["value"], false);
            assert_eq!(view["token"]["checkedAt"], data["restriction"]["invalidAt"]);
            assert_eq!(view["hasSession"], false);
            let meter = crate::gpt::metrics::TaskMeter::begin().unwrap();
            for kind in [Kind::Token, Kind::Trial] {
                assert!(Database::begin_task(path, op.id, kind, |_| Ok(()))
                    .unwrap()
                    .is_err());
            }
            let denied = test_request(
                op.app,
                json!({"action":"listSessions","id":op.id,"privacy":true}),
            )
            .unwrap();
            assert_eq!(denied["result"], "blocked");
            assert_eq!(meter.totals().decrypts, 0);
        })
    }

    #[test]
    fn only_confirmed_authorization_errors_disable_the_account() {
        simulate(|op, path| {
            for code in [403, 429, 503, 401] {
                let api = Fake::new(Vec::new(), Ok(()));
                api.lists.borrow_mut()[0] = Err(endpoint_error(code));
                let result = request(op, &api, false, false);
                api.check(0);
                let view = Database::one(path, op.id).unwrap().view();
                if code == 401 {
                    assert_eq!(result.unwrap()["restriction"]["reason"], "invalidSession");
                    assert_eq!(view["status"], "retired");
                    assert_eq!(view["hasSession"], false);
                } else {
                    assert!(result.is_err());
                    assert_eq!(view["hasSession"], true);
                    assert_eq!(view["status"], "available");
                }
            }
        });
        for (all, reason, code) in [
            (true, OfficialRejection::Deleted, "account_deleted"),
            (false, OfficialRejection::Deactivated, "account_deactivated"),
        ] {
            simulate(|op, path| {
                let api = Fake::new(
                    devices(&["here", "mac"]),
                    Err(ExitError::Rejected(TaskFailure::Official(reason))),
                );
                let reply = request(op, &api, all, false).unwrap();
                api.check(1);
                assert_eq!(reply["restriction"]["officialReason"], code);
                let view = Database::one(path, op.id).unwrap().view();
                assert_eq!(view["status"], "officialDisabled");
                assert_eq!(view["officialReason"], code);
                assert_eq!(op.app.gpt.restrictions.logout_count(), 0);
            });
        }
    }

    #[test]
    fn cancellation_stops_new_calls_without_hiding_a_confirmed_restriction() {
        with_sandbox_runtime(|app| {
            for reason in [
                TaskFailure::InvalidSession,
                TaskFailure::Official(OfficialRejection::Deleted),
                TaskFailure::Restricted,
            ] {
                let _running = app.gpt.tasks.start(42).unwrap();
                let task = Task {
                    app,
                    kind: Kind::Token,
                    proxy: "",
                    task_id: 42,
                    emit: &|_| {},
                };
                let confirmed = restriction(&reason);
                let result = task.unless_stopped::<()>(|| {
                    app.gpt.tasks.cancel(42);
                    Err(reason)
                });
                assert_eq!(matches!(result, Err(TaskFailure::Cancelled)), !confirmed);
                assert!(matches!(
                    task.unless_stopped::<()>(|| panic!("不应发出新请求")),
                    Err(TaskFailure::Cancelled)
                ));
            }
        });
    }

    #[test]
    fn logout_journal_prevents_blind_replay_and_recovers_without_a_network_call() {
        simulate(|op, path| {
            let conn = Connection::open(path).unwrap();
            let api = Fake::new(
                devices(&["here"]),
                Err(ExitError::Rejected(endpoint_error(403))),
            );
            let data = request(op, &api, true, false).unwrap();
            api.check(1);
            assert_eq!(data["retry"]["kind"], "all");
            assert_eq!(op.app.gpt.restrictions.logout_count(), 0);
            conn.execute_batch("CREATE TRIGGER deny_prepare BEFORE INSERT ON session_logout BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
            let api = Fake::new(devices(&["here"]), Ok(()));
            assert!(request(op, &api, true, false)
                .unwrap_err()
                .contains("尚未提交"));
            api.check(0);
            conn.execute_batch("DROP TRIGGER deny_prepare").unwrap();
            let api = Fake::new(devices(&["here"]), Err(ExitError::Timeout));
            assert_eq!(
                request(op, &api, true, false).unwrap()["result"],
                "uncertain"
            );
            api.check(1);
            let pending = &op.app.gpt.restrictions;
            let items = pending.followups(path, 1).unwrap();
            assert_eq!(items["items"][0]["accepted"], false);
            let operation = items["items"][0]["operation"].as_str().unwrap();
            assert!(pending.retry_logout(path, op.id, operation).is_err());
            let stale = test_request(
                op.app,
                json!({"action":"listSessions","privacy":true,"id":op.id,"operation":"expired-review"}),
            )
            .unwrap();
            assert_eq!(stale["result"], "replaced");
            assert_eq!(pending.logout_count(), 1);
            let (task, _) = Database::activity_authorization(path, op.id)
                .unwrap()
                .unwrap();
            let list = Fake::new(devices(&["here"]), Ok(()));
            op.execute(task, &list, None, || panic!()).unwrap();
            list.check(0);
            assert_eq!(pending.logout_count(), 0);
            let api = Fake::new(devices(&["here"]), Ok(()));
            assert_eq!(request(op, &api, true, false).unwrap()["local"], "saved");
            api.check(1);
            assert_eq!(pending.logout_count(), 0);
            assert_eq!(
                Database::one(path, op.id).unwrap().view()["status"],
                "pending"
            );
        })
    }
}

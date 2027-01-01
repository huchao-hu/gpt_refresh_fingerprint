use super::*;
use model::{Account, Status, TokenCheck};
use serde_json::json;

#[test]
fn only_explicit_revocation_codes_override_an_ambiguous_denial() {
    for code in [
        "account_deleted",
        "account_deactivated",
        "account_disabled",
        "session_revoked",
        "token_revoked",
        "token_expired",
        "invalid_token",
    ] {
        for data in [
            json!({"error":{"code":code}}),
            json!({"detail":{"code":code}}),
            json!({"code":code}),
        ] {
            assert!(rejection(403, data.to_string().as_bytes()).is_some());
        }
    }
    for raw in [
        r#"{"error":{"message":"token_revoked"}}"#,
        r#"{"code":"permission_denied"}"#,
        r#"{"detail":"试用权限不足"}"#,
        "403",
        "<html>账号已停用</html>",
        "",
    ] {
        assert!(rejection(403, raw.as_bytes()).is_none());
    }
}

#[test]
fn official_report_is_distinct_from_retired_and_unsaved_results() {
    let skipped = json!(TaskResult::skipped(model::SkipReason::OfficialDisabled));
    assert_eq!(skipped["reason"], "officialDisabled");
    assert_eq!(skipped["outcome"], "skip");
    for reason in [
        model::OfficialRejection::Deleted,
        model::OfficialRejection::Deactivated,
    ] {
        let mut a = Account::default();
        a.reject_official(reason, 57);
        let report = json!(TaskResult::official(reason, 57, true));
        assert_eq!(report["reason"], "officialDisabled");
        assert_eq!(report["officialReason"], a.view()["officialReason"]);
        assert_eq!(report["officialAt"], 57);
        let failed = json!(TaskResult::official(reason, 57, false));
        assert_eq!(failed["reason"], "officialUnsaved");
        assert_eq!(failed["officialReason"], report["officialReason"]);
        assert!(failed["text"].as_str().unwrap().contains("保存失败"));
        assert!(json!(TaskResult::error(reason.message().into()))["reason"].is_null());
    }
}

#[test]
fn local_diagnostics_use_only_stage_and_numeric_samples() {
    use metrics::{sample, Stage};
    let row = sample(Stage::OpenStore, 42, Some(4096), Some(1024));
    assert_eq!(
        row,
        "gpt_local stage=OpenStore elapsed_us=42 rss_before=4096 rss_after=1024 rss_delta=-3072"
    );
    assert_eq!(
        sample(Stage::Write, 7, None, None),
        "gpt_local stage=Write elapsed_us=7 rss=unavailable"
    );
    #[cfg(windows)]
    assert!(metrics::working_set().is_some_and(|n| n > 0));
}

#[test]
fn report_failure_keeps_its_original_timestamp_for_card_history() {
    let before = now();
    let result = TaskResult::error(TaskFailure::Restricted).with_reason(Reason::TrialRestricted);
    let row = json!(result);
    assert_eq!(row["reason"], "trialRestricted");
    assert!((before..=now()).contains(&row["recordedAt"].as_u64().unwrap()));
    assert_eq!(json!(result), row);
    for other in [
        TaskResult::trial(false),
        TaskResult::skipped(model::SkipReason::LoginRequired),
        TaskResult::error(TaskFailure::Cancelled),
    ] {
        assert!(json!(other).get("recordedAt").is_none());
    }
}

#[test]
fn report_finalizes_by_actual_outcomes_and_progress_matches_final_row() {
    let row = ReportRow {
        id: "a".into(),
        result: TaskResult::skipped(model::SkipReason::LoginRequired),
    };
    assert_eq!(
        json!(row),
        json!({"id":"a","outcome":"skip","text":"需登录，已跳过"})
    );
    let event = Progress {
        task_id: 7,
        id: "a",
        stage: "done",
        result: Some(&row),
    };
    assert_eq!(
        json!(event),
        json!({"taskId":7,"id":"a","stage":"done","result":row})
    );
    let event = Progress {
        task_id: 7,
        id: "a",
        stage: "trial",
        result: None,
    };
    assert_eq!(json!(event), json!({"taskId":7,"id":"a","stage":"trial"}));
    let finished = Reply::report(vec![row.clone()], 1, true);
    assert_eq!(json!(finished), json!({"rows":[row],"cancelled":false}));
    assert_eq!(json!(Reply::report(vec![row], 2, true))["cancelled"], true);
    let cancelled = ReportRow {
        id: "a".into(),
        result: TaskResult::error(TaskFailure::Cancelled),
    };
    assert_eq!(
        json!(cancelled),
        json!({"id":"a","outcome":"cancelled","text":CANCELED})
    );
    assert_eq!(
        json!(Reply::report(vec![cancelled], 1, false))["cancelled"],
        true
    );
}

#[test]
fn ordinary_error_text_cannot_mark_a_task_cancelled() {
    let mut account = Account::default();
    account.checked(Kind::Token, Err(CANCELED.into()), 0);
    assert!(!account.info.token.cancelled);
    assert_eq!(account.info.token.error, CANCELED);
    let row = TaskResult::error(CANCELED.into());
    assert_eq!(json!(row)["outcome"], "failed");
}

#[test]
fn unchanged_edit_keeps_original_bytes_and_file_time() {
    use std::{fs, time::Duration};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let created = Database::change(&path, None, |db| {
        db.save(
            serde_json::from_value(json!({"email":"same@example.test","note":"保留备注"})).unwrap(),
        )
    })
    .unwrap();
    let id = created["id"].as_str().unwrap();
    let original = fs::read(&path).unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(1_600_000_000))
        .unwrap();
    let modified = || fs::metadata(&path).unwrap().modified().unwrap();
    let before = modified();
    let result = Database::change(&path, Some(id), |db| {
        db.save(
            serde_json::from_value(
                json!({"email":"same@example.test","id":id,"note":" 保留备注 "}),
            )
            .unwrap(),
        )
    })
    .unwrap();
    assert_eq!(result, created);
    assert_eq!(modified(), before);
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn cancellation_flags_survive_reopen_and_clear_on_next_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let created = Database::change(&path, None, |db| {
        db.save(serde_json::from_value(json!({"email":"events@example.test"})).unwrap())
    })
    .unwrap();
    let id = created["id"].as_str().unwrap();
    let view = || Database::one(&path, id).unwrap().view();
    Database::change(&path, Some(id), |db| {
        let a = db.get(id)?;
        a.checked(Kind::Token, Err(TaskFailure::Cancelled), 0);
        a.checked(Kind::Trial, Err("timeout".into()), 0);
        Ok(())
    })
    .unwrap();
    assert_eq!(view()["token"]["cancelled"], true);
    assert_eq!(view()["trial"]["cancelled"], false);
    Database::change(&path, Some(id), |db| {
        let a = db.get(id)?;
        a.begin(Kind::Login);
        a.begin(Kind::Token);
        a.checked(Kind::Trial, Ok(true), 0);
        Ok(())
    })
    .unwrap();
    let row = view();
    assert_eq!(row["token"]["cancelled"], false);
    assert_eq!(row["trial"]["cancelled"], false);
    assert_eq!(row["loginCancelled"], false);
}

#[test]
fn list_response_matches_single_views_without_protected_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let created = Database::change(&path, None, |db| {
        db.save(
            serde_json::from_value(json!({"email":"visible@example.test","note":"中文备注"}))
                .unwrap(),
        )
    })
    .unwrap();
    let list = Database::page(&path, Default::default(), true).unwrap();
    let actual = serde_json::to_value(Reply::List(list)).unwrap();
    assert_eq!(actual["readOnly"], true);
    assert_eq!(actual["accounts"], json!([created]));
    for key in ["password", "mfa", "session", "revision", "info"] {
        assert!(actual["accounts"][0].get(key).is_none());
    }
}

pub(super) fn chat_session() -> Session {
    Session {
        subject: "user".into(),
        workspace: "home".into(),
        access: "previous".into(),
        expires: now() + 3600,
        chat_cookie: "__Secure-next-auth.session-token.0=test".into(),
        chat_device_id: "device".into(),
        chat_fingerprint: Default::default(),
    }
}

#[test]
fn stored_session_requires_the_current_complete_format() {
    let complete = json!(chat_session());
    assert!(serde_json::from_value::<Session>(complete.clone()).is_ok());
    for field in ["chat_cookie", "chat_device_id", "chat_fingerprint"] {
        let mut incomplete = complete.clone();
        incomplete.as_object_mut().unwrap().remove(field);
        assert!(
            serde_json::from_value::<Session>(incomplete).is_err(),
            "{field}"
        );
    }
    let mut unknown = complete;
    unknown["unrecognized"] = json!(true);
    assert!(serde_json::from_value::<Session>(unknown).is_err());
    let mut account = Account::default();
    assert!(account.should_skip(Kind::Token));
    account.info.id = "local".into();
    assert!(account.authorize(&Session::default()).is_err());
    assert_eq!(account.view()["hasSession"], false);
}

#[test]
fn confirmed_plans_survive_missing_or_failed_session_read() {
    let mut account = Account::default();
    account.record_plan(Ok(("PLUS", "token")));
    account.info.plan_at = 42;
    account.record_plan(Err("本次未获取套餐"));
    assert_eq!(account.info.plan_source, "token");
    assert_eq!(account.info.plan, "PLUS");
    assert_eq!(account.info.plan_at, 42);
    assert_eq!(account.info.plan_error, "本次未获取套餐");
    account.record_plan(Ok(("TEAM", "token")));
    assert!(account.info.plan_error.is_empty());
    assert_eq!(account.info.plan, "TEAM");
}

#[test]
fn trial_confirmation_keeps_token_time_separate_from_the_trial_verdict() {
    for eligible in [true, false] {
        let mut a = Account::default();
        a.info.token.error = "之前失败".into();
        a.info.token.cancelled = true;
        a.info.plan_error = "旧套餐错误".into();
        a.info.login_at = 9;
        let check = TokenCheck {
            valid: Ok(true),
            plan: Some("PLUS"),
            renewed: true,
            at: 100,
        };
        a.record_trial_result(&check, Ok(eligible), 0);
        let view = a.view();
        assert_eq!(view["status"], "available");
        assert_eq!(view["token"]["value"], true);
        assert_eq!(view["token"]["error"], "");
        assert_eq!(view["token"]["cancelled"], false);
        assert_eq!(view["token"]["checkedAt"], 100);
        assert_eq!(view["token"]["attemptedAt"], 100);
        assert_eq!(view["plan"], "PLUS");
        assert_eq!(view["planAt"], 100);
        assert_eq!(view["planSource"], "token");
        assert_eq!(view["planError"], "");
        assert_eq!(view["refreshedAt"], 100);
        assert_eq!(view["loginAt"], 9);
        assert_eq!(view["trial"]["value"], eligible);
        assert!(a.info.trial.checked_at > 100);
    }
}

#[test]
fn failed_or_cancelled_trial_keeps_verified_metadata_and_previous_trial() {
    for error in [TaskFailure::from("试用查询失败"), TaskFailure::Cancelled] {
        let mut a = Account::default();
        a.checked(Kind::Trial, Ok(false), 0);
        a.info.trial.checked_at = 50;
        a.info.refreshed_at = 40;
        a.info.token.error = "旧记录".into();
        let check = TokenCheck {
            valid: Ok(true),
            plan: Some("PRO"),
            renewed: false,
            at: 100,
        };
        a.record_trial_result(&check, Err(error.clone()), a.revision);
        assert!(a.info.status == Status::Available);
        assert_eq!(a.info.token.value, Some(true));
        assert!(a.info.token.error.is_empty());
        assert_eq!(a.info.token.checked_at, 100);
        assert_eq!(a.info.plan, "PRO");
        assert_eq!(a.info.plan_at, 100);
        assert_eq!(a.info.refreshed_at, 40);
        assert_eq!(a.info.trial.value, Some(false));
        assert_eq!(a.info.trial.checked_at, 50);
        assert_eq!(a.info.trial.error, error.message());
        assert_eq!(
            a.info.trial.cancelled,
            matches!(error, TaskFailure::Cancelled)
        );
    }
}

#[test]
fn missing_trial_plan_preserves_last_confirmation_and_obeys_revision() {
    let mut a = Account::default();
    a.record_plan(Ok(("TEAM", "token")));
    a.info.plan_at = 10;
    let check = TokenCheck {
        valid: Ok(true),
        plan: None,
        renewed: false,
        at: 100,
    };
    a.record_trial_result(&check, Ok(false), 0);
    assert!(a.info.status == Status::Available);
    assert_eq!(a.info.plan, "TEAM");
    assert_eq!(a.info.plan_at, 10);
    assert_eq!(a.info.plan_source, "token");
    assert!(!a.info.plan_error.is_empty());
    assert_eq!(a.info.refreshed_at, 0);
    assert_eq!(a.info.token.checked_at, 100);
    a.set_retired(true).unwrap();
    let before = a.view();
    a.record_trial_result(&check, Ok(true), 0);
    assert_eq!(a.view(), before);
}

#[test]
fn unsuccessful_precheck_never_confirms_a_plan_or_renewal() {
    for valid in [Err("未完成".into()), Err(TaskFailure::Cancelled), Ok(false)] {
        let mut a = Account::default();
        a.checked(Kind::Token, Ok(true), 0);
        a.info.token.checked_at = 25;
        a.record_plan(Ok(("PLUS", "token")));
        a.info.plan_at = 20;
        a.info.refreshed_at = 15;
        let check = TokenCheck {
            valid,
            plan: Some("FREE"),
            renewed: true,
            at: 100,
        };
        a.record_trial_result(&check, Err("未查询".into()), 0);
        assert_eq!(a.info.plan, "PLUS");
        assert_eq!(a.info.plan_at, 20);
        assert_eq!(a.info.refreshed_at, 15);
        assert_eq!(a.info.trial.value, None);
        if check.valid == Ok(false) {
            assert!(a.info.status == Status::Retired);
            assert_eq!(a.info.token.value, Some(false));
            assert_eq!(a.info.token.checked_at, 100);
        } else {
            assert!(a.info.status == Status::Available);
            assert_eq!(a.info.token.value, Some(true));
            assert_eq!(a.info.token.checked_at, 25);
        }
    }
}

#[cfg(windows)]
#[test]
fn trial_check_reopens_with_consistent_token_plan_and_renewal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let created = Database::change(&path, None, |db| {
        db.save(serde_json::from_value(json!({"email":"trial@example.test"})).unwrap())
    })
    .unwrap();
    let id = created["id"].as_str().unwrap();
    Database::change(&path, Some(id), |db| {
        let a = db.get(id)?;
        a.begin(Kind::Trial);
        a.save_session(&chat_session())?;
        let check = TokenCheck {
            valid: Ok(true),
            plan: Some("PLUS"),
            renewed: true,
            at: 123,
        };
        a.record_trial_result(&check, Ok(false), a.revision);
        Ok(())
    })
    .unwrap();
    let list = json!(Database::page(&path, Default::default(), false).unwrap());
    let view = &list["accounts"][0];
    assert_eq!(view["status"], "available");
    assert_eq!(view["token"]["value"], true);
    assert_eq!(view["trial"]["value"], false);
    assert_eq!(view["plan"], "PLUS");
    assert_eq!(view["token"]["checkedAt"], 123);
    assert_eq!(view["planAt"], 123);
    assert_eq!(view["refreshedAt"], 123);
    assert_eq!(view["loginAt"], 0);
    assert!(!list.to_string().contains("session-token"));
}

#[test]
#[cfg(windows)]
fn only_chat_session_can_be_checked_and_invalidation_clears_it() {
    let mut account = Account::default();
    account.info.id = "test".into();
    let session = chat_session();
    account.authorize(&session).unwrap();
    let value = account.view();
    assert_eq!(value["hasSession"], true);
    assert_eq!(value["expiresAt"], session.expires);
    assert!(!value.to_string().contains("session-token"));
    assert!(!account.should_skip(Kind::Trial));
    assert!(!account.should_skip(Kind::Token));
    account.invalidate(Kind::Token, now());
    assert!(account.should_skip(Kind::Token));
}

#[test]
#[cfg(windows)]
fn terminal_rejection_keeps_registration_but_clears_session() {
    let s = chat_session();
    let mut a = Account::default();
    a.info.id = "test".into();
    a.authorize(&s).unwrap();
    a.checked(Kind::Login, Ok(true), 0);
    a.invalidate(Kind::Token, now());
    assert_eq!(a.view()["status"], "retired");
    assert_eq!(a.view()["hasSession"], false);
    assert!(a.should_skip(Kind::Token));
    assert!(!a.should_skip(Kind::Login));
    assert!(a.session().unwrap().is_none());
    assert!(!a.info.renewable);
}

#[test]
fn nested_subscriptions_require_a_matching_account_and_unambiguous_workspace() {
    let rows = json!([
        {"account":{"email":"owner@example.test","workspace_id":"w1","planType":"team"},
            "entitlement":{"subscription_plan":"self_serve_business_prolite"}},
        {"email":"owner@example.test","chatgpt_account_id":"w2","is_default":true,"plan_type":"free"}
    ]);
    let choose = |value: &Value, w: &str| subscription::plan(value, "owner@example.test", w);
    assert_eq!(choose(&rows, "w1"), Some("BUSINESS"));
    assert_eq!(choose(&json!({"accounts":rows}), ""), Some("FREE"));
    assert_eq!(choose(&rows, "w2"), Some("FREE"));
    assert_eq!(choose(&rows, "w3"), None);
    assert_eq!(subscription::plan(&rows, "other@example.test", "w1"), None);
    assert_eq!(
        choose(
            &json!({"accounts":{"a":{"plan_type":"free"},"b":{"plan_type":"team"}}}),
            ""
        ),
        None
    );
    assert_eq!(
        choose(&json!({"account":{"planType":"pro"}}), ""),
        Some("PRO")
    );
    assert_eq!(
        choose(
            &json!({"account":{"plan_type":"free"},"entitlement":{"subscription_plan":"plus","expires_at":"2020-01-01T00:00:00Z"}}),
            ""
        ),
        Some("FREE")
    );
    assert_eq!(
        choose(
            &json!({"entitlement":{"subscription_plan":"plus","expires_at":1}}),
            ""
        ),
        None
    );
    assert_eq!(
        choose(&json!({"account":{"plan_type":"unknown"}}), ""),
        None
    );
}

#[test]
#[cfg(windows)]
fn protected_fields_are_independent_from_views_and_checks() {
    let mut db = Database::default();
    let view = db
        .save(
            serde_json::from_value(json!({
                "email":"user@example.org","password":"demo-pass-value","mfa":"demo-key-value"
            }))
            .unwrap(),
        )
        .unwrap();
    let id = view["id"].as_str().unwrap();
    let account = db.get(id).unwrap();
    let s = Session {
        subject: "id".into(),
        workspace: "workspace".into(),
        access: "demo-access-value".into(),
        expires: now() + 1000,
        chat_cookie: "__Secure-next-auth.session-token.0=demo-cookie-value".into(),
        chat_device_id: String::new(),
        chat_fingerprint: Default::default(),
    };
    account.authorize(&s).unwrap();
    assert!(account.info.status == Status::Pending);
    account.checked(Kind::Login, Ok(true), 0);
    assert!(account.info.status == Status::Available);
    assert_eq!(account.info.token.value, Some(true));
    account.record_plan(Ok(("PLUS", "token")));
    account.checked(Kind::Trial, Ok(false), 0);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts");
    Database::change(&path, None, |current| {
        *current = db;
        Ok(())
    })
    .unwrap();
    verify_store(&path).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let raw = String::from_utf8_lossy(&bytes);
    for v in [
        "demo-pass-value",
        "demo-key-value",
        "demo-access-value",
        "demo-cookie-value",
    ] {
        assert!(!raw.contains(v));
        assert!(!view.to_string().contains(v));
    }
    let changed = Database::change(&path, Some(id), |db| {
        db.save(
            serde_json::from_value(json!({"id":id,"email":"user@example.org","note":"new"}))
                .unwrap(),
        )
    })
    .unwrap();
    assert_eq!(changed["status"], "available");
    assert_eq!(changed["trial"]["value"], false);
    assert_eq!(changed["plan"], "PLUS");
    let a = Database::one(&path, id).unwrap();
    assert!(a.info.renewable);
    assert!(!a.view().to_string().contains("demo-cookie-value"));
    assert_eq!(a.session().unwrap().unwrap().chat_cookie, s.chat_cookie);
    assert_eq!(a.reveal("password").unwrap(), "demo-pass-value");
    assert_eq!(a.reveal("mfa").unwrap(), "demo-key-value");
    assert!(a.reveal("session").is_err());
    assert_eq!(a.session().unwrap().unwrap().access, "demo-access-value");
    assert!(a.view().get("session").is_none());
}

#[test]
fn creation_cannot_set_status_or_plan() {
    for prop in ["status", "plan", "token", "session"] {
        let mut form = json!({"email":"owner@example.org"});
        form[prop] = json!("available");
        assert!(serde_json::from_value::<Form>(form).is_err());
    }
    let mut db = Database::default();
    let data = json!({"email":" User@Example.org "});
    let view = db
        .save(serde_json::from_value(data.clone()).unwrap())
        .unwrap();
    assert_eq!(view["status"], "pending");
    assert_eq!(view["email"], "user@example.org");
    assert!(db.save(serde_json::from_value(data).unwrap()).is_err());
    assert_eq!(db.accounts.len(), 1);
}

#[test]
fn pending_until_verified_and_disabled_never_reenabled_by_old_response() {
    let mut a = Account::default();
    a.checked(Kind::Trial, Ok(true), 0);
    a.checked(Kind::Login, Err("timeout".into()), 0);
    assert!(a.info.status == Status::Pending);
    assert_eq!(a.info.token.value, None);
    a.checked(Kind::Login, Ok(true), 0);
    assert!(a.info.status == Status::Available);
    a.record_plan(Ok(("PLUS", "token")));
    let stamp = a.info.plan_at;
    a.record_plan(Err("未收到套餐"));
    a.set_retired(true).unwrap();
    assert!(a.set_retired(false).is_err());
    let before = a.view();
    for (kind, result, revision) in [
        (Kind::Login, Ok(true), 0),
        (Kind::Token, Ok(true), 1),
        (Kind::Trial, Ok(true), 1),
        (Kind::Login, Ok(false), 1),
        (Kind::Login, Err(TaskFailure::Cancelled), 1),
    ] {
        a.checked(kind, result, revision);
        assert_eq!(a.view(), before);
    }
    a.checked(Kind::Login, Ok(true), a.revision);
    assert!(a.info.status == Status::Available);
    let success = a.info.token.checked_at;
    a.checked(Kind::Token, Err("timeout".into()), a.revision);
    assert_eq!(a.info.token.checked_at, success);
    assert_eq!(a.info.token.value, Some(true));
    assert_eq!(a.info.token.error, "timeout");
    assert_eq!(a.info.plan, "PLUS");
    assert_eq!(a.info.plan_at, stamp);
    assert_eq!(a.info.trial.value, Some(true));
}

#[test]
fn verified_login_replaces_pending_and_previous_token_error_without_a_second_check() {
    let mut a = Account::default();
    a.info.token.value = Some(false);
    a.info.token.error = "上一次检查失败".into();
    a.info.token.checked_at = 42;
    a.checked(Kind::Trial, Ok(false), 0);
    let trial_at = a.info.trial.checked_at;
    a.record_plan(Ok(("PLUS", "token")));
    a.info.plan_at = 17;
    a.checked(Kind::Login, Ok(true), 0);
    a.record_plan(Err("登录会话未返回套餐"));

    let view = a.view();
    assert_eq!(view["status"], "available");
    assert_eq!(view["token"]["value"], true);
    assert_eq!(view["token"]["error"], "");
    assert!(a.info.token.checked_at > 42);
    assert_eq!(a.info.token.checked_at, a.info.token.attempted_at);
    assert_eq!(a.info.plan, "PLUS");
    assert_eq!(a.info.plan_at, 17);
    assert!(!a.info.plan_error.is_empty());
    assert_eq!(a.info.trial.value, Some(false));
    assert_eq!(a.info.trial.checked_at, trial_at);
}

#[test]
#[cfg(windows)]
fn verified_login_survives_sqlite_update_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let created = Database::change(&path, None, |db| {
        db.save(serde_json::from_value(json!({"email":"reopen@example.test"})).unwrap())
    })
    .unwrap();
    let id = created["id"].as_str().unwrap();
    Database::change(&path, Some(id), |db| {
        let a = db.get(id)?;
        a.info.login_error = "上次未完成".into();
        a.info.token.error = "旧记录".into();
        a.checked(Kind::Trial, Ok(false), 0);
        Ok(())
    })
    .unwrap();
    Database::change(&path, Some(id), |db| {
        let a = db.get(id)?;
        a.authorize(&chat_session())?;
        a.checked(Kind::Login, Ok(true), a.revision);
        a.record_plan(Ok(("PLUS", "token")));
        Ok(())
    })
    .unwrap();
    let list =
        serde_json::to_value(Database::page(&path, Default::default(), false).unwrap()).unwrap();
    let row = &list["accounts"][0];
    assert_eq!(row["id"], id);
    assert_eq!(row["status"], "available");
    assert_eq!(row["loginError"], "");
    assert_eq!(row["token"]["value"], true);
    assert_eq!(row["token"]["error"], "");
    assert_eq!(row["plan"], "PLUS");
    assert_eq!(row["planSource"], "token");
    assert_eq!(row["trial"]["value"], false);
    for time in [&row["loginAt"], &row["token"]["checkedAt"], &row["planAt"]] {
        assert!(time.as_u64().unwrap() > 0);
    }
    assert!(!list.to_string().contains("session-token"));
}

#[test]
fn failed_or_cancelled_login_preserves_the_previous_confirmation() {
    let mut a = Account::default();
    a.checked(Kind::Token, Ok(true), 0);
    a.record_plan(Ok(("PLUS", "token")));
    let previous = a.view();
    for result in [
        Err(TaskFailure::Cancelled),
        Err("未确认身份".into()),
        Ok(false),
    ] {
        a.checked(Kind::Login, result, 0);
        let current = a.view();
        for key in ["status", "token", "plan", "planAt", "planSource"] {
            assert_eq!(current[key], previous[key]);
        }
    }
}

#[test]
fn verified_report_distinguishes_login_and_renewal_even_without_a_plan() {
    let confirmed = Ok(("PLUS", "token"));
    let row = json!(ReportRow {
        id: "a".into(),
        result: TaskResult::verified(Kind::Login, false, confirmed)
    });
    assert_eq!(row["id"], "a");
    assert_eq!(row["outcome"], "yes");
    assert_eq!(row["planSource"], "token");
    assert_eq!(row["text"], "登录成功，Token 有效 · PLUS");
    let missing = json!(TaskResult::verified(
        Kind::Login,
        false,
        Err("登录会话未返回套餐")
    ));
    assert_eq!(missing["outcome"], "yes");
    assert_eq!(missing["planSource"], "missing");
    assert_eq!(missing["text"], "登录成功，Token 有效 · 登录会话未返回套餐");
    let renewed = json!(TaskResult::verified(Kind::Token, true, confirmed));
    assert_eq!(renewed["text"], "Token 已续期并校验通过 · PLUS");
    assert_eq!(renewed["renewed"], true);
    let checked = json!(TaskResult::verified(Kind::Token, false, confirmed));
    assert_eq!(checked["text"], "Token 有效 · PLUS");
}

#[cfg(windows)]
pub(super) fn login_fixture(path: &Path, email: &str) -> String {
    let saved = Database::save_form(
        path,
        serde_json::from_value(json!({
            "email":email,"note":"原备注","password":"fixture","mfa":"fixture"
        }))
        .unwrap(),
    )
    .unwrap();
    let id = saved["id"].as_str().unwrap().to_owned();
    let task = Database::begin_task(path, &id, Kind::Login, |_| Ok(()))
        .unwrap()
        .unwrap();
    assert!(task.old.is_none());
    task.pending
        .finish(path, |a| {
            a.authorize(&chat_session())?;
            a.checked(Kind::Login, Ok(true), a.revision);
            a.record_plan(Ok(("PLUS", "token")));
            Ok(())
        })
        .unwrap();
    id
}

#[cfg(windows)]
mod task_storage {
    use super::*;
    use rusqlite::Connection;

    fn fixture() -> (tempfile::TempDir, std::path::PathBuf, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.sqlite3");
        let id = login_fixture(&path, "local@example.test");
        (dir, path, id)
    }

    #[test]
    fn confirmed_invalid_session_is_rejected_before_secret_access() {
        let (_dir, path, id) = fixture();
        Connection::open(&path)
            .unwrap()
            .execute("UPDATE accounts SET status='pending',token_value=0", [])
            .unwrap();
        let meter = metrics::TaskMeter::begin().unwrap();
        for kind in [Kind::Token, Kind::Trial] {
            assert_eq!(
                Database::selection(&path, std::slice::from_ref(&id), kind).unwrap(),
                [Some(model::SkipReason::LoginRequired)]
            );
            assert!(matches!(
                Database::begin_task(&path, &id, kind, |_| Ok(())),
                Ok(Err(model::SkipReason::LoginRequired))
            ));
        }
        assert!(matches!(
            Database::activity_authorization(&path, &id),
            Ok(Err(model::SkipReason::LoginRequired))
        ));
        assert_eq!(meter.totals().decrypts, 0);
        assert_eq!(meter.totals().commits, 0);
    }

    #[test]
    fn logout_records_are_versioned_across_restarts_and_a_new_login() {
        let (_dir, path, id) = fixture();
        let (task, _) = Database::activity_authorization(&path, &id)
            .unwrap()
            .unwrap();
        let mut receipt = model::Receipt::prepare(&path, &task).unwrap();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TRIGGER deny_ack BEFORE UPDATE ON session_logout BEGIN SELECT RAISE(ABORT,'fixture');END;").unwrap();
        receipt.accepted = true;
        assert!(receipt.clean(&path, &id).is_err());
        let pending = model::Restrictions::default();
        pending.restore(&path).unwrap();
        assert_eq!(pending.logout_count(), 1);
        assert!(pending.skip(&id).is_none());
        assert!(pending
            .retry_logout(&path, &id, &receipt.operation)
            .is_err());
        assert_eq!(
            pending.followups(&path, 1).unwrap()["items"][0]["accepted"],
            false
        );
        conn.execute_batch("DROP TRIGGER deny_ack").unwrap();
        receipt.record(&path, &id).unwrap();
        let prior = model::Restrictions::default();
        prior.restore(&path).unwrap();
        assert_eq!(prior.skip(&id), Some(model::SkipReason::LoginRequired));
        let login = Database::begin_task(&path, &id, Kind::Login, |_| Ok(()))
            .unwrap()
            .unwrap();
        login
            .pending
            .finish(&path, |a| {
                a.authorize(login.old.as_ref().unwrap())?;
                a.checked(Kind::Login, Ok(true), a.revision);
                Ok(())
            })
            .unwrap();
        // 登录返回完全相同的会话时，也不能用旧回执清除新授权。
        let restored = model::Restrictions::default();
        restored.restore(&path).unwrap();
        assert_eq!(restored.logout_count(), 0);
        let (fresh, _) = Database::activity_authorization(&path, &id)
            .unwrap()
            .unwrap();
        let latest = model::Receipt::prepare(&path, &fresh).unwrap();
        assert!(matches!(
            prior.retry_logout(&path, &id, &receipt.operation),
            Err(model::CommitError::Stale)
        ));
        assert_eq!(prior.logout_count(), 0);
        let recovered = model::Restrictions::default();
        recovered.restore(&path).unwrap();
        assert_eq!(
            recovered.followups(&path, 1).unwrap()["items"][0]["operation"],
            latest.operation
        );
        assert_eq!(
            Database::one(&path, &id).unwrap().view()["status"],
            "available"
        );
    }

    #[test]
    fn logout_recovery_checks_only_affected_rows_and_pages_without_decryption() {
        let (_dir, path, id) = fixture();
        let meter = metrics::TaskMeter::begin().unwrap();
        let empty = model::Restrictions::default();
        empty.restore(&path).unwrap();
        assert_eq!(meter.totals().verified_receipts, 0);
        let make = |id: &str, accepted| {
            let (task, _) = Database::activity_authorization(&path, id)
                .unwrap()
                .unwrap();
            let mut receipt = model::Receipt::prepare(&path, &task).unwrap();
            if accepted {
                receipt.accepted = true;
                receipt.record(&path, id).unwrap();
            }
            receipt
        };
        let first = make(&id, true);
        for n in 1..=20 {
            let other = login_fixture(&path, &format!("sample{n}@example.test"));
            make(&other, n % 2 == 0);
        }
        let _unrelated = login_fixture(&path, "outside@example.test");
        let meter = metrics::TaskMeter::begin().unwrap();
        let recovered = model::Restrictions::default();
        recovered.restore(&path).unwrap();
        recovered.restore(&path).unwrap();
        assert_eq!(meter.totals().verified_receipts, 21);
        assert_eq!(
            recovered.followups(&path, 1).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            20
        );
        assert_eq!(
            recovered.followups(&path, 99).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let list = |status: &str| {
            json!(recovered
                .page(
                    &path,
                    serde_json::from_value(json!({"filter":status})).unwrap(),
                    true
                )
                .unwrap())
        };
        assert_eq!(list("available")["matched"], 11);
        assert_eq!(list("pending")["matched"], 11);
        assert_eq!(list("pending")["logoutCount"], 21);
        recovered
            .retry_logout(&path, &id, &first.operation)
            .unwrap();
        assert_eq!(recovered.logout_count(), 20);
        assert_eq!(meter.totals().decrypts, 0);
        assert_eq!(meter.totals().exits, 0);
    }

    #[test]
    fn activity_authorization_and_logout_cleanup_preserve_confirmed_history() {
        let (_dir, path, id) = fixture();
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "UPDATE accounts SET trial_checked_at=37,trial_attempted_at=37,trial_value=0;",
            )
            .unwrap();
        let view = || Database::one(&path, &id).unwrap().view();
        let before = view();
        let meter = metrics::TaskMeter::begin().unwrap();
        let (mut task, mut session) = Database::activity_authorization(&path, &id)
            .unwrap()
            .unwrap();
        task.update_activity_authorization(&path, &session, None)
            .unwrap();
        assert_eq!(meter.totals().reads, 1);
        assert_eq!(meter.totals().decrypts, 1);
        assert_eq!(meter.totals().versions, 1);
        assert_eq!(meter.totals().updates, 0);
        assert_eq!(meter.totals().commits, 0);
        assert_eq!(view(), before);

        session.expires += 60;
        task.update_activity_authorization(&path, &session, Some(41))
            .unwrap();
        assert_eq!(meter.totals().updates, 1);
        assert_eq!(meter.totals().commits, 1);
        let refreshed = view();
        assert_eq!(refreshed["refreshedAt"], 41);
        assert_eq!(refreshed["expiresAt"], session.expires);

        let mut receipt = model::Receipt::prepare(&path, &task).unwrap();
        receipt.accepted = true;
        receipt.record(&path, &id).unwrap();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TRIGGER reject_logout BEFORE UPDATE OF session ON accounts BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
        assert!(matches!(
            receipt.clean(&path, &id),
            Err(model::CommitError::Storage(_))
        ));
        let restrictions = model::Restrictions::default();
        restrictions.restore(&path).unwrap();
        assert_eq!(
            restrictions.skip(&id),
            Some(model::SkipReason::LoginRequired)
        );
        let pending = json!(restrictions
            .page(&path, model::PageQuery::default(), false)
            .unwrap());
        let pending = &pending["accounts"][0];
        assert_eq!(pending["status"], "pending");
        assert_eq!(pending["hasSession"], false);
        assert_eq!(pending["logoutUnsaved"], true);
        assert_eq!(view(), refreshed);

        let meter = metrics::TaskMeter::begin().unwrap();
        assert!(restrictions
            .retry_logout(&path, &id, "old-operation")
            .is_err());
        assert!(restrictions
            .retry_logout(&path, &id, &receipt.operation)
            .is_err());
        assert_eq!(restrictions.logout_count(), 1);
        conn.execute_batch("DROP TRIGGER reject_logout").unwrap();
        restrictions
            .retry_logout(&path, &id, &receipt.operation)
            .unwrap();
        assert_eq!(meter.totals().decrypts, 0);
        assert_eq!(restrictions.logout_count(), 0);
        let restored = model::Restrictions::default();
        restored.restore(&path).unwrap();
        assert_eq!(restored.logout_count(), 0);
        assert!(matches!(
            Database::activity_authorization(&path, &id),
            Ok(Err(model::SkipReason::LoginRequired))
        ));
        let after = view();
        assert_eq!(after["status"], "pending");
        assert_eq!(after["hasSession"], false);
        assert_eq!(after["renewable"], false);
        assert_eq!(after["expiresAt"], 0);
        for key in [
            "token",
            "trial",
            "loginAt",
            "plan",
            "planAt",
            "hasPassword",
            "hasMfa",
            "note",
        ] {
            assert_eq!(pending[key], before[key], "pending {key}");
            assert_eq!(after[key], before[key], "saved {key}");
        }
    }

    #[test]
    fn official_rejections_from_all_tasks_keep_history_and_restrict_access() {
        use model::OfficialRejection::{Deactivated, Deleted};
        for kind in [Kind::Login, Kind::Token, Kind::Trial] {
            for (reason, code) in [
                (Deleted, "account_deleted"),
                (Deactivated, "account_deactivated"),
            ] {
                let (_dir, path, id) = fixture();
                Connection::open(&path)
                    .unwrap()
                    .execute_batch("UPDATE accounts SET trial_checked_at=37,trial_value=0;")
                    .unwrap();
                let view = || Database::one(&path, &id).unwrap().view();
                let before = view();
                let task = Database::begin_task(&path, &id, kind, |_| Ok(()))
                    .unwrap()
                    .unwrap();
                task.pending
                    .finish(&path, |a| {
                        a.reject_official(reason, now());
                        Ok(())
                    })
                    .unwrap();
                let saved = view();
                assert_eq!(saved["status"], "officialDisabled");
                assert_eq!(saved["officialReason"], code);
                assert!(saved["officialAt"].as_u64().is_some_and(|at| at > 0));
                for key in [
                    "plan",
                    "planAt",
                    "note",
                    "hasSession",
                    "hasPassword",
                    "hasMfa",
                ] {
                    assert_eq!(saved[key], before[key]);
                }
                for key in ["token", "trial"] {
                    assert_eq!(saved[key]["value"], before[key]["value"]);
                    assert_eq!(saved[key]["checkedAt"], before[key]["checkedAt"]);
                    assert_eq!(saved[key]["error"], "");
                }
                let listed =
                    json!(Database::page(&path, model::PageQuery::default(), false).unwrap());
                assert_eq!(listed["accounts"][0], saved);
                let account = Database::one(&path, &id).unwrap();
                assert!(account.reveal("password").is_err());
                assert!(account.reveal("mfa").is_err());
                assert!(
                    Database::change(&path, Some(&id), |db| db.get(&id)?.set_retired(true))
                        .is_err()
                );
                for extra in ["", "changed"] {
                    let form = serde_json::from_value(
                        json!({"id":id,"email":"local@example.test","note":"new","password":extra}),
                    )
                    .unwrap();
                    assert!(Database::save_form(&path, form).is_err());
                }
                assert!(
                    Database::repair_login(&path, &id, "corrected".into(), String::new()).is_ok()
                );
                assert_eq!(view()["status"], "officialDisabled");
                assert_eq!(view()["officialAt"], saved["officialAt"]);
            }
        }
    }

    #[test]
    fn official_trial_denial_keeps_confirmed_metadata_without_granting_access() {
        for (plan, renewed) in [(Some("TEAM"), true), (None, false)] {
            let (_dir, path, id) = fixture();
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "UPDATE accounts SET trial_checked_at=37,trial_value=0,token_checked_at=38,
                 plan_at=39,refreshed_at=40,token_error='超时',token_cancelled=1;
                 CREATE TRIGGER guard_history BEFORE UPDATE OF password,mfa,session,expires_at,
                    renewable,trial_checked_at,trial_value ON accounts
                 BEGIN SELECT RAISE(ABORT,'unconfirmed fields touched'); END;",
            )
            .unwrap();
            let task = Database::begin_task(&path, &id, Kind::Trial, |_| Ok(()))
                .unwrap()
                .unwrap();
            let meter = metrics::TaskMeter::begin().unwrap();
            task.pending
                .finish(&path, |a| {
                    let check = TokenCheck {
                        valid: Ok(true),
                        plan,
                        renewed,
                        at: 41,
                    };
                    a.record_precheck(&check);
                    a.reject_official(OfficialRejection::Deleted, 42);
                    Ok(())
                })
                .unwrap();
            assert_eq!(meter.totals().commits, 1);
            let a = Database::one(&path, &id).unwrap().view();
            assert_eq!(a["status"], "officialDisabled");
            assert_eq!(a["officialReason"], "account_deleted");
            assert_eq!(a["officialAt"], 42);
            assert_eq!(a["token"]["checkedAt"], 41);
            assert_eq!(a["token"]["value"], true);
            assert_eq!(a["token"]["error"], "");
            assert_eq!(a["token"]["cancelled"], false);
            assert_eq!(a["plan"], plan.unwrap_or("PLUS"));
            assert_eq!(a["planAt"], if plan.is_some() { 41 } else { 39 });
            assert_eq!(a["refreshedAt"], if renewed { 41 } else { 40 });
            assert_eq!(a["trial"]["checkedAt"], 37);
            assert_eq!(a["trial"]["value"], false);
            assert_eq!(a["trial"]["attemptedAt"], 42);
            assert_eq!(a["trial"]["error"], "");
            assert!(Database::begin_task(&path, &id, Kind::Token, |_| Ok(()))
                .unwrap()
                .is_err());
        }
    }

    #[test]
    fn unsaved_official_status_blocks_actions_and_retries_only_the_local_result() {
        let (_dir, path, id) = fixture();
        let rt = Runtime::default();
        let task = Database::begin_task(&path, &id, Kind::Trial, |_| Ok(()))
            .unwrap()
            .unwrap();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER deny_rejection BEFORE UPDATE OF status ON accounts
          BEGIN SELECT RAISE(ABORT,'simulated failure'); END;",
        )
        .unwrap();
        let check = TokenCheck {
            valid: Ok(true),
            plan: Some("TEAM"),
            renewed: true,
            at: 71,
        };
        let result = rt
            .restrictions
            .save(
                task.pending,
                OfficialRejection::Deleted,
                72,
                Some(check),
                |pending, edit| pending.finish(&path, edit),
            )
            .unwrap();
        assert_eq!(json!(result)["reason"], "officialUnsaved");
        assert_eq!(
            Database::one(&path, &id).unwrap().view()["status"],
            "available"
        );
        assert!(rt.restrictions.ensure_editable(&id).is_err());
        let list = rt
            .restrictions
            .page(&path, model::PageQuery::default(), false)
            .unwrap();
        let row = &json!(list)["accounts"][0];
        assert_eq!(row["officialUnsaved"], true);
        assert_eq!(row["officialReason"], "account_deleted");
        assert_eq!(row["status"], "officialDisabled");
        let meter = metrics::TaskMeter::begin().unwrap();
        assert!(rt.restrictions.retry(&path, &id).is_err());
        assert!(rt.restrictions.ensure_editable(&id).is_err());
        conn.execute_batch("DROP TRIGGER deny_rejection").unwrap();
        rt.restrictions.retry(&path, &id).unwrap();
        rt.restrictions.retry(&path, &id).unwrap();
        assert_eq!(meter.totals().commits, 1);
        assert_eq!(meter.totals().decrypts, 0);
        assert!(rt.restrictions.ensure_editable(&id).is_ok());
        let saved = Database::one(&path, &id).unwrap().view();
        assert_eq!(saved["officialAt"], 72);
        assert_eq!(saved["plan"], "TEAM");
        assert_eq!(saved["token"]["checkedAt"], 71);
        assert_eq!(saved["status"], "officialDisabled");
        assert!(Database::repair_login(&path, &id, "corrected".into(), String::new()).is_ok());
        assert!(Database::begin_task(&path, &id, Kind::Trial, |_| Ok(()))
            .unwrap()
            .is_err());
    }

    #[test]
    fn unsaved_expiry_blocks_checks_and_is_retried_without_secrets_or_network() {
        for kind in [Kind::Token, Kind::Trial] {
            let (_dir, path, id) = fixture();
            let rt = Runtime::default();
            let conn = Connection::open(&path).unwrap();
            let task = Database::begin_task(&path, &id, kind, |_| Ok(()))
                .unwrap()
                .unwrap();
            conn.execute_batch(
                "CREATE TRIGGER reject_expiry BEFORE UPDATE OF status ON accounts
                BEGIN SELECT RAISE(ABORT,'simulate write failure'); END;",
            )
            .unwrap();
            let result = rt
                .restrictions
                .save_invalid(task.pending, 120, |pending, edit| {
                    pending.finish(&path, edit)
                })
                .unwrap();
            assert_eq!(json!(result)["reason"], "invalidSessionUnsaved");
            assert_eq!(
                Database::one(&path, &id).unwrap().view()["status"],
                "available"
            );
            assert!(rt.restrictions.ensure_editable(&id).is_err());
            assert_eq!(rt.restrictions.skip(&id), Some(model::SkipReason::Retired));
            let list = |filter: &str, query: &str| {
                let req = serde_json::from_value(json!({"filter":filter,"query":query})).unwrap();
                json!(rt.restrictions.page(&path, req, false).unwrap())
            };
            for query in ["", "local@"] {
                assert_eq!(list("available", query)["matched"], 0);
                let retired = list("retired", query);
                assert_eq!(retired["matched"], 1);
                assert_eq!(retired["accounts"][0]["retirementUnsaved"], true);
                assert_eq!(retired["accounts"][0]["status"], "retired");
                assert_eq!(retired["accounts"][0]["hasSession"], false);
            }
            assert!(rt.restrictions.retry(&path, &id).is_err());
            conn.execute_batch("DROP TRIGGER reject_expiry").unwrap();
            let meter = metrics::TaskMeter::begin().unwrap();
            rt.restrictions.retry(&path, &id).unwrap();
            rt.restrictions.retry(&path, &id).unwrap();
            assert_eq!(meter.totals().decrypts, 0);
            assert_eq!(meter.totals().commits, 1);
            let saved = Database::one(&path, &id).unwrap().view();
            assert_eq!(saved["status"], "retired");
            assert_eq!(saved["hasSession"], false);
            assert_eq!(saved["token"]["value"], false);
            assert_eq!(saved["token"]["checkedAt"], 120);
            assert_eq!(saved["hasPassword"], true);
            assert_eq!(saved["hasMfa"], true);
            assert_eq!(saved["plan"], "PLUS");
            assert_eq!(
                !saved["trial"]["error"].as_str().unwrap().is_empty(),
                kind == Kind::Trial
            );
        }
    }

    #[test]
    fn storage_error_text_alone_cannot_discard_an_unsaved_restriction() {
        let (_dir, path, id) = fixture();
        let rt = Runtime::default();
        let task = Database::begin_task(&path, &id, Kind::Token, |_| Ok(()))
            .unwrap()
            .unwrap();
        let result = rt
            .restrictions
            .save_invalid(task.pending, 77, |_, _| Err(model::STALE_TASK.into()))
            .unwrap();
        assert_eq!(json!(result)["reason"], "invalidSessionUnsaved");
        assert_eq!(rt.restrictions.skip(&id), Some(model::SkipReason::Retired));
    }

    #[test]
    fn unsaved_official_status_is_filtered_before_paging_and_does_not_change_disk() {
        let (_dir, path, id) = fixture();
        let rt = Runtime::default();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<20)
             INSERT INTO accounts(id,email,note_key,status,official_reason) SELECT i,i||'@example.test','','officialDisabled','account_deleted' FROM n;").unwrap();
        let task = Database::begin_task(&path, &id, Kind::Token, |_| Ok(()))
            .unwrap()
            .unwrap();
        rt.restrictions
            .save(
                task.pending,
                OfficialRejection::Deleted,
                72,
                None,
                |_, _| Err("模拟存储暂时不可用".into()),
            )
            .unwrap();
        let bytes = std::fs::read(&path).unwrap();
        for read_only in [true, false] {
            let list = |filter: &str, query: &str, page: usize| {
                let req =
                    serde_json::from_value(json!({"filter":filter,"query":query,"page":page}))
                        .unwrap();
                json!(rt.restrictions.page(&path, req, read_only).unwrap())
            };
            let page = list("officialDisabled", "", 2);
            assert_eq!(page["matched"], 21);
            assert_eq!(page["pages"], 2);
            assert_eq!(page["accounts"][0]["id"], id);
            assert_eq!(page["accounts"][0]["officialUnsaved"], true);
            assert_eq!(list("officialDisabled", "local@", 1)["matched"], 1);
            assert_eq!(list("available", "", 1)["matched"], 0);
            assert_eq!(list("available", "local@", 1)["matched"], 0);
            assert_eq!(list("pending", "", 1)["matched"], 0);
            assert_eq!(
                list("officialDisabled", "@example", 1)["accounts"]
                    .as_array()
                    .unwrap()
                    .len(),
                20
            );
        }
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn unsaved_official_login_hides_the_interruption_marker_and_rejects_stale_retries() {
        for change in ["revision=revision+1", "session='AAAA'", "status='retired'"] {
            let (_dir, path, id) = fixture();
            let rt = Runtime::default();
            let task = Database::begin_task(&path, &id, Kind::Login, |_| Ok(()))
                .unwrap()
                .unwrap();
            let notice = rt
                .restrictions
                .save(
                    task.pending,
                    OfficialRejection::Deactivated,
                    now(),
                    None,
                    |_, _| Err("模拟存储暂时不可用".into()),
                )
                .unwrap();
            assert_eq!(json!(notice)["reason"], "officialUnsaved");
            let list = rt
                .restrictions
                .page(&path, model::PageQuery::default(), false)
                .unwrap();
            let row = &json!(list)["accounts"][0];
            assert_eq!(row["loginError"], "");
            assert_eq!(row["officialReason"], "account_deactivated");
            let conn = Connection::open(&path).unwrap();
            conn.execute(&format!("UPDATE accounts SET {change}"), [])
                .unwrap();
            let bytes = std::fs::read(&path).unwrap();
            assert_eq!(
                rt.restrictions.retry(&path, &id).unwrap_err(),
                model::STALE_TASK
            );
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            assert!(rt.restrictions.ensure_editable(&id).is_ok());
        }
    }

    #[test]
    fn stale_official_task_does_not_lock_a_newer_record() {
        let (_dir, path, id) = fixture();
        let rt = Runtime::default();
        let task = Database::begin_task(&path, &id, Kind::Login, |_| Ok(()))
            .unwrap()
            .unwrap();
        Database::retire(&path, &id, true).unwrap();
        let saved = rt.restrictions.save(
            task.pending,
            OfficialRejection::Deleted,
            now(),
            None,
            |pending, edit| pending.finish(&path, edit),
        );
        assert!(matches!(saved,Err(e) if e==model::STALE_TASK));
        assert!(rt.restrictions.ensure_editable(&id).is_ok());
        let list = rt
            .restrictions
            .page(&path, model::PageQuery::default(), false)
            .unwrap();
        assert_eq!(json!(list)["accounts"][0]["status"], "retired");
    }

    #[test]
    fn official_state_blocks_old_selections_before_decrypt_or_write() {
        let (_dir, path, id) = fixture();
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "UPDATE accounts SET status='officialDisabled',official_reason='account_deleted',official_at=42;",
            )
            .unwrap();
        for kind in [Kind::Token, Kind::Trial] {
            let meter = metrics::TaskMeter::begin().unwrap();
            assert!(
                Database::selection(&path, std::slice::from_ref(&id), kind).unwrap()[0].is_some()
            );
            assert!(Database::begin_task(&path, &id, kind, |_| Ok(()))
                .unwrap()
                .is_err());
            assert_eq!(meter.totals().decrypts, 0);
            assert_eq!(meter.totals().commits, 0);
        }
    }

    #[test]
    fn official_reason_survives_old_tasks_and_failed_retries_until_verified_commit() {
        let (_dir, path, id) = fixture();
        let begin = |kind| {
            Database::begin_task(&path, &id, kind, |_| Ok(()))
                .unwrap()
                .unwrap()
        };
        let view = || Database::one(&path, &id).unwrap().view();
        let stale = begin(Kind::Token);
        begin(Kind::Login)
            .pending
            .finish(&path, |a| {
                a.reject_official(model::OfficialRejection::Deleted, now());
                Ok(())
            })
            .unwrap();
        let first = view();
        assert!(stale
            .pending
            .finish(&path, |a| {
                a.checked(Kind::Token, Ok(true), a.revision);
                Ok(())
            })
            .is_err());
        for error in [TaskFailure::Cancelled, "测试超时".into()] {
            let login = begin(Kind::Login);
            assert_eq!(view()["officialReason"], "account_deleted");
            login
                .pending
                .finish(&path, |a| {
                    a.set_login_error(&error);
                    Ok(())
                })
                .unwrap();
            assert_eq!(view()["loginError"], error.message());
            assert_eq!(view()["officialAt"], first["officialAt"]);
            assert_eq!(view()["status"], "officialDisabled");
        }
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TRIGGER deny_save BEFORE UPDATE OF status ON accounts BEGIN SELECT RAISE(ABORT,'no write'); END;").unwrap();
        let confirm = || {
            begin(Kind::Login).pending.finish(&path, |a| {
                a.authorize(&chat_session())?;
                a.checked(Kind::Login, Ok(true), a.revision);
                Ok(())
            })
        };
        assert!(confirm().is_err());
        assert_eq!(view()["status"], "officialDisabled");
        assert_eq!(view()["officialReason"], "account_deleted");
        db.execute_batch("DROP TRIGGER deny_save").unwrap();
        confirm().unwrap();
        let after = view();
        assert_eq!(after["status"], "available");
        assert!(after["officialReason"].is_null());
        assert!(after["officialAt"].is_null());
        assert_eq!(after["plan"], "PLUS");
    }

    #[test]
    fn stale_login_must_not_change_a_recovered_account_when_session_is_identical() {
        let (_dir, path, id) = fixture();
        let begin = || {
            Database::begin_task(&path, &id, Kind::Login, |_| Ok(()))
                .unwrap()
                .unwrap()
        };
        begin()
            .pending
            .finish(&path, |a| {
                a.reject_official(model::OfficialRejection::Deleted, 42);
                Ok(())
            })
            .unwrap();
        let old = begin();
        let retry = begin();
        let session = retry.old.unwrap();
        retry
            .pending
            .finish(&path, |a| {
                a.authorize(&session)?;
                a.checked(Kind::Login, Ok(true), a.revision);
                Ok(())
            })
            .unwrap();
        assert_eq!(
            old.pending.finish(&path, |a| {
                a.reject_official(model::OfficialRejection::Deactivated, 55);
                Ok(())
            }),
            Err(model::CommitError::Stale)
        );
        assert_eq!(
            Database::one(&path, &id).unwrap().view()["status"],
            "available"
        );
    }

    #[test]
    fn interrupted_retry_gets_a_fresh_time_without_overwriting_the_official_reason() {
        let (_dir, path, id) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "UPDATE accounts SET status='officialDisabled',official_reason='account_deleted',
            official_at=1,login_error='上次登录中断',login_attempted_at=2",
        )
        .unwrap();
        drop(
            Database::begin_task(&path, &id, Kind::Login, |_| Ok(()))
                .unwrap()
                .unwrap(),
        );
        let a = Database::one(&path, &id).unwrap().view();
        assert_eq!(a["officialAt"], 1);
        assert!(a["loginAttemptedAt"].as_u64().unwrap() > 2);
    }

    #[test]
    fn trial_precheck_failure_is_distinct_from_a_trial_failure_after_a_verified_token() {
        let (_dir, path, id) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "UPDATE accounts SET token_checked_at=35, trial_checked_at=36,trial_value=0",
        )
        .unwrap();
        for verified in [false, true] {
            let task = Database::begin_task(&path, &id, Kind::Trial, |_| Ok(()))
                .unwrap()
                .unwrap();
            task.pending
                .finish(&path, |a| {
                    let valid = if verified {
                        Ok(true)
                    } else {
                        Err("超时".into())
                    };
                    a.record_trial_result(
                        &TokenCheck {
                            valid,
                            at: 42,
                            plan: None,
                            renewed: false,
                        },
                        Err("超时".into()),
                        a.revision,
                    );
                    Ok(())
                })
                .unwrap();
            let a = Database::one(&path, &id).unwrap().view();
            assert_eq!(a["trial"]["precheckFailed"] == true, !verified);
            assert_eq!(a["trial"]["error"], "超时");
            assert_eq!(a["trial"]["checkedAt"], 36);
            assert_eq!(a["trial"]["value"], false);
            assert_eq!(a["token"]["checkedAt"], if verified { 42 } else { 35 });
            assert_eq!(a["token"]["value"], true);
        }
    }

    #[test]
    fn unchanged_session_is_not_assigned_and_expiry_alone_is_persisted() {
        let (_dir, path, id) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER guard_profile BEFORE UPDATE OF password,mfa,note,note_key,email,method,sms,payment,revision ON accounts
                BEGIN SELECT RAISE(ABORT,'user data touched'); END;
             CREATE TABLE audit(n INTEGER);
             CREATE TRIGGER audit_session AFTER UPDATE OF session ON accounts BEGIN INSERT INTO audit VALUES(1); END;"
        ).unwrap();
        let writes = || {
            conn.query_row("SELECT count(*) FROM audit", [], |r| r.get::<_, u32>(0))
                .unwrap()
        };
        for change in [false, true] {
            let meter = metrics::TaskMeter::begin().unwrap();
            let task = Database::begin_task(&path, &id, Kind::Token, |a| {
                assert!(a.reveal("password").is_err());
                assert!(a.reveal("mfa").is_err());
                Ok(())
            })
            .unwrap()
            .unwrap();
            let mut s = task.old.unwrap();
            if change {
                s.expires += 123;
            }
            task.pending
                .finish(&path, |a| {
                    a.save_session(&s)?;
                    a.checked(Kind::Token, Ok(true), a.revision);
                    a.record_plan(Err("未返回"));
                    Ok(())
                })
                .unwrap();
            assert_eq!(
                meter.totals(),
                metrics::Totals {
                    preflight: 0,
                    reads: 1,
                    decrypts: 1,
                    encrypts: usize::from(change),
                    commits: 2,
                    ..Default::default()
                }
            );
            drop(meter);
            let account = Database::one(&path, &id).unwrap();
            assert_eq!(account.session().unwrap().unwrap().expires, s.expires);
            assert_eq!(account.info.expires_at, s.expires);
            assert_eq!(account.info.plan, "PLUS");
            assert_eq!(writes(), u32::from(change));
        }
    }

    #[test]
    fn unconfirmed_attempt_never_assigns_confirmed_fields_or_session() {
        let (_dir, path, id) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "UPDATE accounts SET trial_checked_at=42, trial_value=1, refreshed_at=43;
             CREATE TRIGGER guard_history BEFORE UPDATE OF status,login_at,session,expires_at,
                 renewable,refreshed_at,plan,plan_at,plan_source,plan_error,token_checked_at,
                 token_value,trial_checked_at,trial_value ON accounts
             BEGIN SELECT RAISE(ABORT,'confirmation touched'); END;",
        )
        .unwrap();
        let before = Database::one(&path, &id).unwrap().view();
        for kind in [Kind::Token, Kind::Trial, Kind::Login] {
            let task = Database::begin_task(&path, &id, kind, |_| Ok(()))
                .unwrap()
                .unwrap();
            task.pending
                .finish(&path, |a| {
                    match kind {
                        Kind::Login => a.set_login_error(&TaskFailure::Cancelled),
                        Kind::Token => a.checked(kind, Err(TaskFailure::Cancelled), a.revision),
                        Kind::Trial => a.record_trial_result(
                            &TokenCheck {
                                valid: Err("连接失败".into()),
                                plan: None,
                                renewed: false,
                                at: 55,
                            },
                            Err("连接失败".into()),
                            a.revision,
                        ),
                    }
                    Ok(())
                })
                .unwrap();
        }
        let after = Database::one(&path, &id).unwrap().view();
        assert_eq!(after["token"]["cancelled"], true);
        assert_eq!(after["loginCancelled"], true);
        assert_eq!(after["trial"]["error"], "连接失败");
        assert_eq!(after["plan"], before["plan"]);
        for key in ["trial", "token"] {
            assert_eq!(after[key]["checkedAt"], before[key]["checkedAt"]);
            assert_eq!(after[key]["value"], before[key]["value"]);
        }
    }

    #[test]
    fn trial_failure_saves_only_confirmed_updates_and_keeps_previous_results() {
        let (_dir, path, id) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "UPDATE accounts SET trial_checked_at=42,trial_value=1,refreshed_at=43,plan_at=44;",
        )
        .unwrap();
        for renewed in [false, true] {
            let task = Database::begin_task(&path, &id, Kind::Trial, |_| Ok(()))
                .unwrap()
                .unwrap();
            let mut session = task.old.unwrap();
            if renewed {
                session.expires += 50;
            }
            task.pending
                .finish(&path, |a| {
                    a.save_session(&session)?;
                    a.record_trial_result(
                        &TokenCheck {
                            valid: Ok(true),
                            plan: renewed.then_some("TEAM"),
                            renewed,
                            at: 55,
                        },
                        Err(TaskFailure::Cancelled),
                        a.revision,
                    );
                    Ok(())
                })
                .unwrap();
            let after = Database::one(&path, &id).unwrap().view();
            assert_eq!(after["token"]["checkedAt"], 55);
            assert_eq!(after["token"]["value"], true);
            assert_eq!(after["trial"]["checkedAt"], 42);
            assert_eq!(after["trial"]["value"], true);
            assert_eq!(after["trial"]["cancelled"], true);
            assert_eq!(after["plan"], if renewed { "TEAM" } else { "PLUS" });
            assert_eq!(after["planAt"], if renewed { 55 } else { 44 });
            assert_eq!(
                after["planError"],
                if renewed {
                    ""
                } else {
                    "登录会话未返回套餐"
                }
            );
            assert_eq!(after["refreshedAt"], if renewed { 55 } else { 43 });
            assert_eq!(after["expiresAt"], session.expires);
        }
    }

    #[test]
    fn restricted_trial_survives_a_reopen_then_clears_on_a_real_verdict() {
        let (_dir, path, id) = fixture();
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "UPDATE accounts SET trial_checked_at=42,trial_value=1,plan_at=40,refreshed_at=41;",
            )
            .unwrap();
        let start = || {
            Database::begin_task(&path, &id, Kind::Trial, |_| Ok(()))
                .unwrap()
                .unwrap()
        };
        let task = start();
        let mut session = task.old.unwrap();
        session.expires += 123;
        task.pending
            .finish(&path, |a| {
                a.save_session(&session)?;
                a.record_trial_result(
                    &TokenCheck {
                        valid: Ok(true),
                        plan: Some("TEAM"),
                        renewed: true,
                        at: 100,
                    },
                    Err("试用查询受限".into()),
                    a.revision,
                );
                a.info.trial.restricted = true;
                Ok(())
            })
            .unwrap();
        let page = || json!(Database::page(&path, Default::default(), true).unwrap());
        let view = page();
        let account = &view["accounts"][0];
        assert_eq!(view["damaged"], 0);
        assert_eq!(account["status"], "available");
        assert_eq!(account["token"]["value"], true);
        assert_eq!(account["token"]["checkedAt"], 100);
        assert_eq!(account["refreshedAt"], 100);
        assert_eq!(account["expiresAt"], session.expires);
        assert_eq!(account["plan"], "TEAM");
        assert_eq!(account["planAt"], 100);
        assert_eq!(account["trial"]["restricted"], true);
        assert_eq!(account["trial"]["value"], true);
        assert_eq!(account["trial"]["checkedAt"], 42);
        assert!(!account.to_string().contains("gpt:"));
        Database::change(&path, Some(&id), |db| {
            db.get(&id)?.info.note = "changed".into();
            Ok(())
        })
        .unwrap();
        assert_eq!(page()["accounts"][0]["trial"], account["trial"]);
        start()
            .pending
            .finish(&path, |a| {
                a.record_trial_result(
                    &TokenCheck {
                        valid: Ok(true),
                        plan: None,
                        renewed: false,
                        at: 111,
                    },
                    Ok(false),
                    a.revision,
                );
                Ok(())
            })
            .unwrap();
        let next = page();
        let after = &next["accounts"][0];
        assert!(after["trial"].get("restricted").is_none());
        assert_eq!(after["trial"]["error"], "");
        assert_eq!(after["trial"]["value"], false);
        assert!(after["trial"]["checkedAt"].as_u64().unwrap() > 42);
        assert_eq!(after["planAt"], 100);
        assert_eq!(after["plan"], "TEAM");
    }

    #[test]
    fn repeated_login_start_keeps_one_marker_and_does_not_hold_a_write_lock() {
        let (_dir, path, id) = fixture();
        let start = || {
            Database::begin_task(&path, &id, Kind::Login, |_| Ok(()))
                .unwrap()
                .unwrap()
        };
        let conn = Connection::open(&path).unwrap();
        let stamp = || {
            conn.query_row("SELECT login_attempted_at FROM accounts", [], |row| {
                row.get::<_, u64>(0)
            })
            .unwrap()
        };
        drop(start());
        let before = stamp();
        let meter = metrics::TaskMeter::begin().unwrap();
        let task = start();
        // 跨秒的新尝试须更新时间。只有三项开始标记完全相同时才应跳过。
        let writes = usize::from(before != stamp());
        assert_eq!(meter.totals().commits, writes);
        assert_eq!(meter.totals().decrypts, 1);
        conn.execute("UPDATE accounts SET refreshed_at=33", [])
            .unwrap();
        task.pending
            .finish(&path, |a| {
                a.authorize(task.old.as_ref().unwrap())?;
                a.checked(Kind::Login, Ok(true), a.revision);
                a.record_plan(Ok(("TEAM", "token")));
                Ok(())
            })
            .unwrap();
        assert_eq!(meter.totals().commits, writes + 1);
        assert_eq!(meter.totals().encrypts, 0);
        drop(meter);
        let after = Database::one(&path, &id).unwrap().view();
        assert_eq!(after["loginError"], "");
        assert_eq!(after["refreshedAt"], 0);
        assert_eq!(after["status"], "available");
        assert_eq!(after["plan"], "TEAM");
    }

    #[test]
    fn trial_rejection_clears_the_rejected_session_and_stops_future_checks() {
        let (_dir, path, id) = fixture();
        let task = Database::begin_task(&path, &id, Kind::Trial, |_| Ok(()))
            .unwrap()
            .unwrap();
        drop(task.old.unwrap());
        task.pending
            .finish(&path, |a| {
                a.invalidate(Kind::Trial, 50);
                Ok(())
            })
            .unwrap();
        let after = Database::one(&path, &id).unwrap().view();
        assert_eq!(after["status"], "retired");
        assert_eq!(after["hasSession"], false);
        assert_eq!(after["hasPassword"], true);
        assert_eq!(after["hasMfa"], true);
        assert_eq!(after["token"]["value"], false);
        assert_eq!(after["trial"]["error"], INVALID_SESSION);
        assert_eq!(after["plan"], "PLUS");
        let view = json!(Database::page(&path, Default::default(), true).unwrap());
        assert_eq!(view["damaged"], 0);
        assert_eq!(view["accounts"][0]["status"], "retired");
        let bytes = std::fs::read(&path).unwrap();
        for kind in [Kind::Token, Kind::Trial] {
            let blocked = Database::begin_task(&path, &id, kind, |_| -> R<()> {
                panic!("停用后不应读取登录资料")
            })
            .unwrap();
            assert!(matches!(blocked, Err(model::SkipReason::Retired)));
        }
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn pending_result_preserves_manual_changes_and_rejects_replaced_session() {
        let (_dir, path, id) = fixture();
        let start = || {
            Database::begin_task(&path, &id, Kind::Token, |_| Ok(()))
                .unwrap()
                .unwrap()
        };
        let first = start();
        Database::save_form(
            &path,
            serde_json::from_value(json!({
                "id":id,"email":"local@example.test","note":"新备注","password":"changed"
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(first
            .pending
            .finish(&path, |a| {
                a.checked(Kind::Token, Ok(true), a.revision);
                Ok(())
            })
            .is_err());
        let current = Database::one(&path, &id).unwrap();
        assert_eq!(current.info.note, "新备注");
        assert_eq!(current.reveal("password").unwrap(), "changed");
        let second = start();
        Database::change(&path, Some(&id), |db| db.get(&id)?.set_retired(true)).unwrap();
        let manual = std::fs::read(&path).unwrap();
        assert!(second
            .pending
            .finish(&path, |a| {
                a.checked(Kind::Token, Ok(true), a.revision);
                a.record_plan(Ok(("TEAM", "token")));
                Ok(())
            })
            .is_err());
        assert_eq!(std::fs::read(&path).unwrap(), manual);
        assert!(Database::one(&path, &id).unwrap().info.status == Status::Retired);
    }

    #[test]
    fn rejects_a_replaced_session() {
        let (_dir, path, id) = fixture();
        let start = || {
            Database::begin_task(&path, &id, Kind::Token, |_| Ok(()))
                .unwrap()
                .unwrap()
        };
        let stale = start();
        let mut newer = chat_session();
        newer.expires += 999;
        Database::change(&path, Some(&id), |db| db.get(&id)?.save_session(&newer)).unwrap();
        let before = std::fs::read(&path).unwrap();
        let result = stale.pending.finish(&path, |a| {
            a.checked(Kind::Token, Ok(true), a.revision);
            a.record_plan(Ok(("TEAM", "token")));
            Ok(())
        });
        assert_eq!(result.unwrap_err(), model::CommitError::Stale);
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn only_current_verified_login_can_restore_a_retired_account() {
        let (_dir, path, id) = fixture();
        let ids = [id.clone()];
        let view = || Database::one(&path, &id).unwrap().view();
        assert_eq!(
            Database::selection(&path, &ids, Kind::Token).unwrap(),
            [None]
        );
        Database::change(&path, Some(&id), |db| db.get(&id)?.set_retired(true)).unwrap();
        for kind in [Kind::Token, Kind::Trial] {
            assert_eq!(
                Database::selection(&path, &ids, kind).unwrap(),
                [Some(model::SkipReason::Retired)]
            );
            let meter = metrics::TaskMeter::begin().unwrap();
            assert!(matches!(
                Database::begin_task(&path, &id, kind, |_| Ok(())).unwrap(),
                Err(model::SkipReason::Retired)
            ));
            assert_eq!(meter.totals().decrypts, 0);
            assert_eq!(meter.totals().commits, 0);
        }
        for field in ["password", "mfa"] {
            assert!(Database::one(&path, &id).unwrap().reveal(field).is_err());
        }
        for form in [
            json!({"id":id,"email":"local@example.test","note":"不能更改"}),
            json!({"id":id,"email":"local@example.test","password":"不能更改"}),
        ] {
            assert!(Database::save_form(&path, serde_json::from_value(form).unwrap()).is_err());
        }
        let start = || {
            Database::begin_task(&path, &id, Kind::Login, |_| Ok(()))
                .unwrap()
                .unwrap()
        };
        let stale = start();
        Database::repair_login(&path, &id, "corrected".into(), String::new()).unwrap();
        assert!(stale
            .pending
            .finish(&path, |a| {
                a.authorize(&chat_session())?;
                a.checked(Kind::Login, Ok(true), a.revision);
                Ok(())
            })
            .is_err());
        assert_eq!(view()["status"], "retired");
        for error in [TaskFailure::Cancelled, "密码错误".into()] {
            start()
                .pending
                .finish(&path, |a| {
                    a.set_login_error(&error);
                    Ok(())
                })
                .unwrap();
            assert_eq!(view()["status"], "retired");
        }
        let live = start();
        live.pending
            .finish(&path, |a| {
                a.authorize(&chat_session())?;
                a.checked(Kind::Login, Ok(true), a.revision);
                a.record_plan(model::plan_result(None));
                Ok(())
            })
            .unwrap();
        let updated = Database::one(&path, &id).unwrap();
        assert_eq!(updated.reveal("password").unwrap(), "corrected");
        assert_eq!(updated.reveal("mfa").unwrap(), "fixture");
        assert_eq!(updated.view()["status"], "available");
        assert_eq!(updated.view()["plan"], "PLUS");
        assert_eq!(updated.view()["note"], "原备注");
        assert!(Database::repair_login(&path, &id, "obsolete".into(), String::new()).is_err());
        assert_eq!(
            Database::selection(&path, &ids, Kind::Trial).unwrap(),
            [None]
        );
    }

    #[test]
    fn a_login_that_cannot_commit_never_unlocks_a_retired_account() {
        let (_dir, path, id) = fixture();
        Database::change(&path, Some(&id), |db| db.get(&id)?.set_retired(true)).unwrap();
        let task = Database::begin_task(&path, &id, Kind::Login, |_| Ok(()))
            .unwrap()
            .unwrap();
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER reject_unlock BEFORE UPDATE OF status ON accounts
                BEGIN SELECT RAISE(ABORT,'write failure'); END;",
            )
            .unwrap();
        let prior = std::fs::read(&path).unwrap();
        assert!(task
            .pending
            .finish(&path, |a| {
                a.authorize(&chat_session())?;
                a.checked(Kind::Login, Ok(true), a.revision);
                a.record_plan(Ok(("TEAM", "token")));
                Ok(())
            })
            .is_err());
        assert_eq!(std::fs::read(&path).unwrap(), prior);
        let view = Database::one(&path, &id).unwrap().view();
        assert_eq!(view["status"], "retired");
        assert_eq!(view["plan"], "PLUS");
        assert_eq!(
            Database::selection(&path, &[id], Kind::Token).unwrap(),
            [Some(model::SkipReason::Retired)]
        );
    }

    #[test]
    fn failed_result_commit_keeps_interruption_marker_and_old_confirmation() {
        let (_dir, path, id) = fixture();
        let task = Database::begin_task(&path, &id, Kind::Token, |_| Ok(()))
            .unwrap()
            .unwrap();
        let prior = Database::one(&path, &id).unwrap().view();
        assert!(prior["token"]["error"].as_str().unwrap().contains("中断"));
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER reject_result BEFORE UPDATE ON accounts
            BEGIN SELECT RAISE(ABORT,'write failure'); END;",
        )
        .unwrap();
        assert!(task
            .pending
            .finish(&path, |a| {
                a.checked(Kind::Token, Ok(true), a.revision);
                a.record_plan(Ok(("TEAM", "token")));
                Ok(())
            })
            .is_err());
        assert_eq!(Database::one(&path, &id).unwrap().view(), prior);
    }
}

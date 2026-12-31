use super::*;
use serde_json::json;
use std::cell::RefCell;

const NOW: u64 = 1_800_000_000;
const OLD: u64 = NOW - 3600;
const LIVE: u64 = NOW + 3600;

fn scripted(
    workspace: &str,
    accounts: Result<Value, Failure>,
    details: Result<Value, Failure>,
) -> (Lookup, Vec<Endpoint>) {
    let calls = RefCell::new(Vec::new());
    let result = tauri::async_runtime::block_on(resolve(
        "test@example.test",
        workspace,
        NOW,
        async |which| {
            calls.borrow_mut().push(which);
            match which {
                Endpoint::Accounts => accounts.clone(),
                Endpoint::Details => details.clone(),
            }
        },
    ));
    (result, calls.into_inner())
}

fn lookup(accounts: Value, details: Result<Value, Failure>) -> (Expiry, usize) {
    let (result, calls) = scripted("mine", Ok(accounts), details);
    (result.expiry, calls.len())
}

fn account(plan: &str, end: Option<u64>) -> Value {
    json!({"accounts": {
        "default": {"account":{"id":"other","plan_type":"plus","expires_at":LIVE+100}},
        "mine": {"account":{"id":"mine","plan_type":plan},"entitlement":{"expires_at":end}}
    }})
}

#[test]
fn plan_sync_preserves_early_exits_and_identity_checks() {
    use Endpoint::*;
    let no_detail = Err(Failure::Connection);
    let (res, calls) = scripted("", Ok(account("plus", None)), no_detail.clone());
    assert_eq!(res, Lookup::failed(Failure::Authorization));
    assert!(calls.is_empty());
    let (res, calls) = scripted("mine", Err(Failure::Restricted), no_detail.clone());
    assert_eq!(res, Lookup::failed(Failure::Restricted));
    assert!(calls == [Accounts]);
    let mut free = account("free", Some(OLD));
    free["accounts"]["mine"]["entitlement"]["subscription_plan"] = json!("pro");
    let (res, calls) = scripted("mine", Ok(free), no_detail.clone());
    assert_eq!((res.plan, res.expiry), (Some("FREE"), Ok(None)));
    assert!(calls == [Accounts]);
    let (res, calls) = scripted(
        "mine",
        Ok(json!([{"id":"other","plan_type":"pro"}])),
        no_detail,
    );
    assert_eq!(res, Lookup::failed(Failure::Unconfirmed));
    assert!(calls == [Accounts]);
    let other = json!({"account_id":"other","subscription_plan":"team","active_until":LIVE});
    let (res, calls) = scripted("mine", Ok(account("pro", None)), Ok(other));
    assert_eq!(res, Lookup::failed(Failure::Unconfirmed));
    assert!(calls == [Accounts, Details]);
}

#[test]
fn plan_sync_resolves_plan_and_date_independently_with_two_requests() {
    let check = |accounts, details, plan, expiry| {
        let (res, calls) = scripted("mine", Ok(accounts), details);
        assert_eq!(res, Lookup { plan, expiry });
        assert!(calls == [Endpoint::Accounts, Endpoint::Details]);
    };
    let mut live = account("plus", Some(LIVE));
    live["accounts"]["mine"]["entitlement"]["subscription_plan"] = json!("prolite");
    let detail = json!({"plan_type":"team","subscription_plan":"pro","active_until":LIVE+99});
    check(
        live.clone(),
        Ok(detail.clone()),
        Some("PRO 100"),
        Ok(Some(LIVE + 99)),
    );
    check(
        live.clone(),
        Err(Failure::Connection),
        Some("PRO 100"),
        Ok(Some(LIVE)),
    );
    check(
        live,
        Err(Failure::Proxy),
        Some("PRO 100"),
        Err(Failure::Proxy),
    );
    check(
        account("plus", None),
        Ok(detail),
        Some("PRO"),
        Ok(Some(LIVE + 99)),
    );
    check(
        account("pro", None),
        Err(Failure::Connection),
        Some("PRO"),
        Err(Failure::Connection),
    );
    check(
        account("pro", None),
        Ok(json!({})),
        Some("PRO"),
        Err(Failure::Unconfirmed),
    );
    check(
        account("pro", None),
        Ok(Value::Null),
        Some("PRO"),
        Err(Failure::Unconfirmed),
    );
    let mut ambiguous = account("free", Some(OLD));
    ambiguous["accounts"]["mine"]["entitlement"] = json!({
        "expires_at":OLD,"subscription_plan":"plus","has_active_subscription":true
    });
    check(
        ambiguous,
        Err(Failure::Connection),
        None,
        Err(Failure::Connection),
    );
    check(
        account("unknown", None),
        Ok(json!({"active_until":LIVE})),
        None,
        Ok(Some(LIVE)),
    );
    check(
        account("unknown", None),
        Ok(json!({"plan_type":"pro_500"})),
        Some("PRO 500"),
        Err(Failure::Unconfirmed),
    );
}

#[test]
fn free_does_not_request_details_or_select_other_workspaces() {
    assert_eq!(
        lookup(account("free", None), Err(Failure::Connection)),
        (Ok(None), 1)
    );
    assert_eq!(
        lookup(account("free", Some(OLD)), Err(Failure::Proxy)),
        (Ok(None), 1)
    );
    let mut wrong = account("free", None);
    wrong["accounts"]["mine"]["account"]["id"] = json!("other");
    assert_eq!(lookup(wrong, Ok(json!({}))), (Err(Failure::Unconfirmed), 1));
}

#[test]
fn only_unambiguous_own_records_are_accepted() {
    let mut wrong = account("plus", Some(LIVE));
    wrong["accounts"]["mine"]["email"] = json!("another@example.test");
    for accounts in [
        wrong,
        json!([{"id":"mine"},{"id":"mine"}]),
        json!({"accounts":{"default":{"id":"other"}}}),
    ] {
        assert_eq!(
            lookup(accounts, Ok(json!({"active_until":LIVE}))),
            (Err(Failure::Unconfirmed), 1)
        );
    }
    let mismatched = json!({"account_id":"other","expires_at":LIVE});
    assert_eq!(
        lookup(account("plus", None), Ok(mismatched)),
        (Err(Failure::Unconfirmed), 2)
    );
}

#[test]
fn prefers_current_detail_but_never_rolls_back_a_renewal() {
    let run = |details| lookup(account("plus", Some(LIVE)), details);
    assert_eq!(
        run(Ok(json!({"active_until":LIVE+60,"expires_at":LIVE+90}))),
        (Ok(Some(LIVE + 60)), 2)
    );
    assert_eq!(run(Ok(json!({"active_until":OLD}))), (Ok(Some(LIVE)), 2));
    assert_eq!(run(Err(Failure::Restricted)), (Ok(Some(LIVE)), 2));
    assert_eq!(
        lookup(
            account("plus", None),
            Ok(json!({"active_until":"bad","expires_at":OLD}))
        ),
        (Ok(Some(OLD)), 2)
    );
}

#[test]
fn ambiguous_expiry_never_clears_history() {
    assert_eq!(
        lookup(account("plus", Some(OLD)), Err(Failure::Proxy)),
        (Err(Failure::Proxy), 2)
    );
    assert_eq!(
        lookup(account("plus", None), Ok(json!({}))),
        (Err(Failure::Unconfirmed), 2)
    );
    assert_eq!(date(&json!(LIVE * 1000)), Some(LIVE));
    assert_eq!(date(&json!("2027-01-15T16:00:00+08:00")), Some(NOW));
    for bad in [json!(-1), json!(0), json!("not a date"), json!(1e35)] {
        assert_eq!(date(&bad), None);
    }
}

#[test]
fn transport_reuses_only_overlapping_lookups_with_the_same_network() {
    use std::sync::Arc;
    let first = transport::acquire(None).unwrap();
    let same = transport::acquire(None).unwrap();
    assert!(Arc::ptr_eq(&first, &same));
    let current = Arc::downgrade(&same);
    drop(first);
    drop(same);
    assert!(current.upgrade().is_none());

    let network = Some("http://example.invalid:8181");
    let proxy = transport::acquire(network).unwrap();
    assert!(Arc::ptr_eq(&proxy, &transport::acquire(network).unwrap()));
    assert!(matches!(
        transport::acquire(Some("http://[")),
        Err(Failure::Proxy)
    ));
    assert!(Arc::ptr_eq(&proxy, &transport::acquire(network).unwrap()));
    let other = transport::acquire(Some("http://example.invalid:8182")).unwrap();
    assert!(!Arc::ptr_eq(&proxy, &other));
    assert!(!Arc::ptr_eq(&other, &transport::acquire(None).unwrap()));
}

#[test]
fn transport_does_not_share_authorization_or_workspace_between_lookups() {
    let client = transport::acquire(None).unwrap();
    let mut a = crate::gpt::tests::chat_session();
    let mut b = crate::gpt::tests::chat_session();
    a.workspace = "one".into();
    b.workspace = "two".into();
    a.access = "local-one".into();
    b.access = "local-two".into();
    let build = |session| {
        request(&client, Endpoint::Details, session)
            .unwrap()
            .build()
            .unwrap()
    };
    let first = build(&a);
    let second = build(&b);
    assert_eq!(first.headers()["authorization"], "Bearer local-one");
    assert_eq!(second.headers()["authorization"], "Bearer local-two");
    assert_eq!(first.url().query(), Some("account_id=one"));
    assert_eq!(second.url().query(), Some("account_id=two"));
    for req in [first, second] {
        assert!(!req.headers().contains_key("cookie"));
    }
}

#[test]
fn request_is_get_only_and_keeps_access_out_of_urls_and_redirects() {
    let mut session = crate::gpt::tests::chat_session();
    session.workspace = "work +&/?".into();
    let client = Client::builder().no_proxy().build().unwrap();
    for endpoint in [Endpoint::Accounts, Endpoint::Details] {
        let built = request(&client, endpoint, &session)
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(built.method(), reqwest::Method::GET);
        let url = built.url();
        assert_eq!(url.scheme(), "https");
        assert_eq!(url.host_str(), Some("chatgpt.com"));
        assert!(!url.as_str().contains(&session.access));
        assert!(!built.headers().contains_key("cookie"));
        assert_eq!(built.headers()["x-openai-target-path"], url.path());
        let pairs = url.query_pairs().collect::<Vec<_>>();
        assert_eq!(pairs.len(), 1);
        if endpoint == Endpoint::Accounts {
            assert_eq!(pairs[0].0, "timezone_offset_min");
            assert!(pairs[0].1.parse::<i32>().is_ok());
        } else {
            assert_eq!(pairs[0].0, "account_id");
            assert_eq!(pairs[0].1, session.workspace);
        }
    }
}

#[test]
fn invalid_free_dates_and_explicit_paid_flags_need_confirmation() {
    let mut free = account("free", None);
    free["accounts"]["mine"]["entitlement"]["expires_at"] = json!("unknown");
    assert_eq!(
        lookup(free, Err(Failure::Restricted)),
        (Err(Failure::Restricted), 2)
    );
    let mut paid = account("free", None);
    paid["accounts"]["mine"]["account"]["has_paid_subscription"] = json!(true);
    assert_eq!(
        lookup(paid.clone(), Ok(json!({"active_until":LIVE}))),
        (Ok(Some(LIVE)), 2)
    );
    paid["accounts"]["mine"]["entitlement"]["expires_at"] = json!(OLD);
    assert_eq!(
        lookup(paid, Err(Failure::Restricted)),
        (Err(Failure::Restricted), 2)
    );
    assert_eq!(
        lookup(account("plus", Some(LIVE)), Err(Failure::Proxy)),
        (Err(Failure::Proxy), 2)
    );
}

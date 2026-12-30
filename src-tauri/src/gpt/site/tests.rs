use super::*;
use serde_json::json;

const OWNER: &str = "owner@example.test";

#[test]
fn explicit_account_rejections_take_priority_over_trial_permissions() {
    for endpoint in [Endpoint::Identity, Endpoint::Trial] {
        for status in [400, 401, 403] {
            for (code, reason) in [
                ("account_deleted", super::super::OfficialRejection::Deleted),
                (
                    "account_deactivated",
                    super::super::OfficialRejection::Deactivated,
                ),
            ] {
                let body = json!({"error":{"code":"invalid_token"},"detail":{"code":code}});
                assert_eq!(
                    endpoint.denial(status, body.to_string().as_bytes()),
                    TrialError::Official(reason)
                );
            }
        }
        let message = br#"{"error":{"message":"account_deleted"}}"#;
        assert_eq!(
            endpoint.denial(403, message.as_slice()),
            endpoint.failure(403)
        );
        assert_eq!(
            endpoint.denial(403, br#"{"code":"token_expired"}"#.as_slice()),
            TrialError::InvalidSession
        );
    }
}

#[test]
fn permission_scope_is_determined_by_the_endpoint() {
    assert_eq!(Endpoint::Identity.failure(401), TrialError::InvalidSession);
    assert!(matches!(
        Endpoint::Identity.failure(403),
        TrialError::Other(_)
    ));
    for status in [401, 403] {
        assert_eq!(Endpoint::Trial.failure(status), TrialError::Restricted);
    }
    for status in [408, 429, 503] {
        assert!(matches!(
            Endpoint::Trial.failure(status),
            TrialError::Other(_)
        ));
        assert!(matches!(
            Endpoint::Identity.failure(status),
            TrialError::Other(_)
        ));
    }
}

fn me() -> Value {
    json!({"email":OWNER,"id":"user-1"})
}

#[test]
fn uses_default_row_when_session_account_id_differs() {
    let accounts = json!({"accounts":{
        "default":{"account":{"account_id":"other-id","account_user_id":"user-1"},
            "eligible_promo_campaigns":{"plus":{"id":"plus-1-month-free"}}}
    }});
    assert_eq!(select(accounts.clone(), "session-id"), Ok(true));
    assert_eq!(
        result(
            &json!({"email":"another@example.test"}),
            &accounts,
            OWNER,
            "session-id"
        ),
        Err(MISMATCH.into())
    );
}
fn select(value: Value, workspace: &str) -> R<bool> {
    result(&me(), &value, OWNER, workspace)
}

#[test]
fn requires_current_identity_and_selected_workspace() {
    let body = json!({"accounts":{
        "default":{"account":{"account_id":"personal","email":OWNER},
            "eligible_promo_campaigns":{"plus":{"id":"plus-1-month-free"}}},
        "org":{"account":{"account_id":"corp","email":OWNER},
            "eligible_promo_campaigns":{}}
    }});
    assert_eq!(select(body.clone(), ""), Ok(true));
    assert_eq!(select(body.clone(), "corp"), Ok(false));
    assert_eq!(
        result(&json!({"email":"other@example.test"}), &body, OWNER, ""),
        Err(MISMATCH.into())
    );
    let mut wrong = body;
    wrong["accounts"]["org"]["email"] = json!("other@example.test");
    assert_eq!(select(wrong, "corp"), Err(MISMATCH.into()));
}

#[test]
fn only_explicit_one_month_plus_campaign_counts() {
    for (campaigns, expected) in [
        (json!({"plus":{"id":"plus-1-month-free"}}), true),
        (json!({"plus":{"id":"other"}}), false),
        (json!({"team":{"id":"plus-1-month-free"}}), false),
        (json!({}), false),
    ] {
        let body = json!({"accounts":{"default":{"eligible_promo_campaigns":campaigns}}});
        assert_eq!(select(body, ""), Ok(expected));
    }
    for campaigns in [Value::Null, json!({"plus":{}}), json!([])] {
        let body = json!({"accounts":{"default":{"eligible_promo_campaigns":campaigns}}});
        assert!(select(body, "").is_err());
    }
    let missing = json!({"accounts":{"default":{"trial_eligible":true}}});
    assert!(select(missing, "").is_err());
}

use super::login::SessionUpdate;
use super::protocol::{Reply, Session, Transport};
use super::*;
use crate::{
    jobs::{reserve, Report, Reservation, Work},
    tests::{call, setup},
};
use reqwest::{blocking::Request, header::HeaderMap};
use std::cell::RefCell;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Confirmation {
    Http(u16),
    RejectSession,
    RejectKey,
    RetryToken,
    RejectCandidate,
    LostThenUnauthorized,
    Disconnected,
    Empty,
    Errors,
    NestedFailure,
    Mismatch,
}
use Confirmation::*;

struct Mock {
    confirmation: Confirmation,
    found: bool,
    paths: RefCell<Vec<String>>,
}

impl Transport for Mock {
    fn send(&self, req: Request) -> Result<Reply> {
        let path = req.url().path();
        self.paths
            .borrow_mut()
            .push(format!("{} {path}", req.method()));
        if path.contains("email/private") {
            assert_eq!(req.headers()["x-apple-api-key"], "fixture")
        }
        let body =
            || serde_json::from_slice::<Value>(req.body().unwrap().as_bytes().unwrap()).unwrap();
        let mut status = 200;
        let data = match path {
            "/account/manage/gs/ws/token" => {
                if self.paths.borrow().len() > 1
                    && matches!(
                        self.confirmation,
                        RejectSession | RejectCandidate | LostThenUnauthorized
                    )
                {
                    status = 401;
                } else if self.paths.borrow().len() > 1 && self.confirmation == RetryToken {
                    status = 503;
                }
                json!({})
            }
            "/account/manage" => {
                if self.confirmation == RejectKey {
                    status = 401;
                }
                json!({"apiKey":"fixture"})
            }
            "/account/manage/email/private/add" => {
                assert_eq!(body(), json!({}));
                if self.confirmation == RejectCandidate {
                    status = 401;
                }
                json!({"privateEmail":{"emailAddress":"New@iCloud.com"}})
            }
            "/account/manage/email/private/add/complete" => {
                assert_eq!(
                    body(),
                    json!({"emailAddress":"new@icloud.com","label":"测试 1","note":""})
                );
                match self.confirmation {
                    Disconnected | LostThenUnauthorized => return Err("模拟提交后断线".into()),
                    RejectKey | RejectCandidate => panic!("申请被拒绝时禁止提交"),
                    RejectSession | RetryToken => {
                        status = 401;
                        json!({})
                    }
                    Empty => json!({}),
                    Errors => json!({"errors":["invalid"]}),
                    NestedFailure => json!({"privateEmail":{"success":false}}),
                    Mismatch => json!({"emailAddress":"other@icloud.com"}),
                    Http(code) => {
                        status = code;
                        json!({"id":"new-id","emailAddress":"new@icloud.com"})
                    }
                }
            }
            "/account/manage/email/private" => {
                if self.confirmation == LostThenUnauthorized {
                    status = 401;
                }
                let mut rows = vec![json!({"emailAddress":"unrelated@icloud.com"})];
                if self.found {
                    rows.push(json!({"emailAddress":"NEW@icloud.com","id":"new-id"}))
                }
                json!({"privateEmailList":rows,"inactivePrivateEmailList":[]})
            }
            _ => panic!("unexpected request {path}"),
        };
        Ok(Reply {
            status,
            headers: HeaderMap::new(),
            data: serde_json::to_vec(&data).unwrap(),
        })
    }
}

#[test]
fn manual_and_scheduled_icloud_creation_only_reconcile_uncertain_confirmation() {
    for (confirmation, found, expected) in [
        (Http(200), false, "SUCCEEDED"),
        (Disconnected, true, "SUCCEEDED"),
        (Disconnected, false, "UNKNOWN"),
        (Empty, false, "UNKNOWN"),
        (Empty, true, "SUCCEEDED"),
        (Mismatch, false, "UNKNOWN"),
        (Errors, false, "FAILED"),
        (NestedFailure, false, "FAILED"),
        (Http(503), false, "UNKNOWN"),
        (Http(401), false, "FAILED"),
        (RetryToken, false, "FAILED"),
        (RejectKey, false, "FAILED"),
        (RejectSession, false, "FAILED"),
        (RejectCandidate, true, "SKIPPED"),
        (LostThenUnauthorized, false, "UNKNOWN"),
        (Http(429), false, "FAILED"),
    ] {
        let (_dir, m, _, _) = setup();
        let a = call(
            &m,
            json!({"action":"saveAccount","service":"ICLOUD","email":"owner@icloud.com"}),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let target = owner(&m.db().unwrap(), &a).unwrap();
        let mut session = Session::default();
        session.login_at = now() - 7 * 86_400_000;
        m.save_cloud_session(&target, SessionUpdate::Verified(&session), &|| false)
            .unwrap();
        let successful = expected == "SUCCEEDED";
        let work = Work::Create {
            account_id: a.clone(),
            label: if successful {
                "测试 1".into()
            } else {
                "测试".into()
            },
            count: if successful { 1 } else { 3 },
        };
        let Reservation::Started(job) = reserve(
            &m.db().unwrap(),
            work,
            "create-fixture",
            if found { now() } else { 0 },
        )
        .unwrap() else {
            panic!()
        };
        let mock = Mock {
            confirmation,
            found,
            paths: RefCell::new(Vec::new()),
        };
        let mut report = Report::default();
        let result = m.cloud_batch_with(&job, &mut report, &mock);
        assert_eq!(result.is_ok(), successful, "{confirmation:?} {result:?}");
        m.finish(&job, report, result).unwrap();
        let mut paths = vec![
            "GET /account/manage/gs/ws/token",
            "GET /account/manage",
            "POST /account/manage/email/private/add",
            "PUT /account/manage/email/private/add/complete",
        ];
        if confirmation == RejectCandidate {
            paths.pop();
        } else if confirmation == RejectKey {
            paths.truncate(2);
        }
        if matches!(
            confirmation,
            Disconnected | Empty | Mismatch | Http(503) | LostThenUnauthorized
        ) {
            paths.push("GET /account/manage/email/private");
        }
        if matches!(
            confirmation,
            Http(401)
                | RejectKey
                | RetryToken
                | RejectSession
                | RejectCandidate
                | LostThenUnauthorized
        ) {
            paths.push("GET /account/manage/gs/ws/token");
        }
        assert_eq!(*mock.paths.borrow(), paths);
        let state = call(&m, json!({"action":"snapshot"}));
        assert_eq!(state["jobs"][0]["state"], expected);
        let card = state["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == a)
            .unwrap();
        if matches!(confirmation, RetryToken | Http(429 | 503)) {
            assert_eq!(card["serviceStatus"], "READY");
            assert_eq!(card["cloudPending"], true);
        } else if matches!(confirmation, RejectKey | Http(401)) {
            assert_eq!(card["serviceStatus"], "READY");
            assert_eq!(card["cloudPending"], false);
        }
        if !successful {
            let detail = call(&m, json!({"action":"jobDetail","jobId":job.id}));
            assert_eq!(detail["items"][1]["state"], "NOT_SENT");
            assert_eq!(detail["items"][2]["state"], "NOT_SENT");
            if expected == "UNKNOWN" {
                assert_eq!(detail["items"][0]["email"], "new@icloud.com");
                assert!(!detail["items"][0]["error"].as_str().unwrap().is_empty());
            }
        }
        let db = m.db().unwrap();
        assert_eq!(
            db.query_row(
                "SELECT last_pull_at FROM mail_auth WHERE account_id=? AND channel='SERVICE'",
                [&a],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM mail_alias WHERE account_id=? AND id<>account_id",
                [&a],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            i64::from(successful)
        );
        if successful {
            assert!(db.prepare("SELECT 1 FROM mail_address d JOIN mail_alias a ON a.id=d.id WHERE a.account_id=? AND d.label='测试 1' AND a.remote_id='new-id' AND d.email='new@icloud.com'").unwrap().exists([&a]).unwrap());
        }
        assert_eq!(
            jobs_reauth(&db, &a),
            matches!(
                confirmation,
                RejectSession | RejectCandidate | LostThenUnauthorized
            )
        );
    }
}

fn jobs_reauth(db: &Connection, a: &str) -> bool {
    db.prepare(
        "SELECT 1 FROM mail_auth WHERE account_id=? AND channel='SERVICE' AND status='REAUTH'",
    )
    .unwrap()
    .exists([a])
    .unwrap()
}

#[test]
fn icloud_direct_collision_rejects_candidate_before_confirmation() {
    let (_dir, m, _, _) = setup();
    let account_id = call(
        &m,
        json!({"action":"saveAccount","service":"ICLOUD",
        "email":"card@example.test","imapLogin":"New@iCloud.com"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let target = owner(&m.db().unwrap(), &account_id).unwrap();
    let mut session = Session::default();
    session.login_at = now();
    m.save_cloud_session(&target, SessionUpdate::Verified(&session), &|| false)
        .unwrap();
    let work = Work::Create {
        account_id,
        count: 2,
        label: "测试".into(),
    };
    let Reservation::Started(job) = reserve(&m.db().unwrap(), work, "direct", 0).unwrap() else {
        panic!()
    };
    let mock = Mock {
        confirmation: Http(200),
        found: false,
        paths: RefCell::new(Vec::new()),
    };
    let mut report = Report::default();
    let result = m.cloud_batch_with(&job, &mut report, &mock);
    assert!(result.is_err());
    m.finish(&job, report, result).unwrap();
    let paths = mock.paths.borrow();
    assert_eq!(paths.iter().filter(|p| p.starts_with("POST ")).count(), 1);
    assert!(!paths.iter().any(|p| p.starts_with("PUT ")));
    let detail = call(&m, json!({"action":"jobDetail","jobId":job.id}));
    assert_eq!(detail["items"][0]["state"], "NOT_SENT");
    assert_eq!(detail["items"][1]["state"], "NOT_SENT");
}

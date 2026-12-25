use super::{
    account_owner, parse, parse_alias,
    protocol::{self, Flow, Transport},
    AddressKind,
};
use crate::{
    email_key,
    jobs::{Job, Report},
    provider::{Created, Failure},
    Mailbox, Result,
};
use serde_json::Value;
use std::sync::atomic::Ordering;

type Outcome = std::result::Result<Created, Failure>;

impl Mailbox {
    pub(crate) fn cloud_batch(&self, job: &Job, report: &mut Report) -> Result<()> {
        self.cloud_batch_with(job, report, &protocol::client()?)
    }

    pub(super) fn cloud_batch_with(
        &self,
        job: &Job,
        report: &mut Report,
        transport: &dyn Transport,
    ) -> Result<()> {
        self.with_cloud_creation(&job.account, || {
            let target = self.read(|db| account_owner(db, &job.account))?;
            let stopped = || job.cancelled() || self.paused.load(Ordering::SeqCst);
            let expired = || {
                self.save_cloud_session(&target, None, &|| false)?;
                Err(super::LOGIN_EXPIRED.into())
            };
            let Some(session) = self.restore_cloud_session(&target)? else {
                return expired();
            };
            let mut flow = Flow {
                transport,
                session,
                stopped: &stopped,
            };
            if !flow.session_valid()? || flow.session.expired() {
                return expired();
            }
            let Some(key) = flow.account_key()? else {
                return expired();
            };
            // 申请前保存已验证的会话，清单拉取时间不变。
            self.save_cloud_session(&target, Some(&flow.session), &stopped)?;
            if flow.session.expired() {
                return expired();
            }
            let mut reauth = false;
            let result = self.run_batch(job, report, |label| {
                let outcome = create_one(self, &mut flow, &key, label);
                reauth = outcome.as_ref().is_err_and(Failure::needs_apple_login);
                outcome
            });
            if !reauth {
                self.save_cloud_session(&target, Some(&flow.session), &|| false)?;
            }
            result
        })
    }
}

fn rejected(status: u16) -> Failure {
    match status {
        401 => Failure::AppleReauth,
        429 => Failure::Limited,
        403 => Failure::Apple("Apple 未允许创建，请检查隐藏邮件地址服务和账户权限".into()),
        _ => Failure::Apple(format!("Apple 未完成创建请求（HTTP {status}）")),
    }
}

fn create_one(mailbox: &Mailbox, flow: &mut Flow<'_>, key: &str, label: &str) -> Outcome {
    if flow.session.expired() {
        return Err(Failure::AppleExpiredBeforeSubmit);
    }
    let response = flow.candidate(key).map_err(|e| {
        if e.0 == super::LOGIN_EXPIRED {
            Failure::AppleExpiredBeforeSubmit
        } else {
            Failure::Apple(e.to_string())
        }
    })?;
    if !(200..300).contains(&response.status) {
        return Err(rejected(response.status));
    }
    let data: Value = serde_json::from_slice(&response.data).map_err(|_| Failure::Rejected)?;
    let candidate = [&data["emailAddress"], &data["privateEmail"]["emailAddress"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|s| !s.trim().is_empty())
        .and_then(|email| email_key(email).ok())
        .filter(|email| email.ends_with("@icloud.com"))
        .ok_or_else(|| Failure::Apple("Apple 未返回可用的 iCloud 候选地址，未提交创建".into()))?;
    if failed(&data) {
        return Err(Failure::Rejected);
    }
    // 申请候选地址还未提交创建。确认前核对本机主卡、直收和历史隐私地址，网络期间不持有锁。
    if mailbox
        .db()
        .and_then(|db| crate::provider::address_taken(&db, &candidate))
        .map_err(|e| Failure::Apple(e.to_string()))?
    {
        return Err(Failure::Conflict {
            candidate,
            submitted: false,
        });
    }
    if (flow.stopped)() {
        return Err(Failure::Apple("已停止，未提交创建".into()));
    }
    if flow.session.expired() {
        return Err(Failure::AppleExpiredBeforeSubmit);
    }
    // 一旦确认请求已发出，取消只能阻止下一项。保留本次明确的响应，避免误判为未发送。
    let response = flow.confirm(key, &candidate, label);
    if response
        .as_ref()
        .is_err_and(|e| e.0 == super::LOGIN_EXPIRED)
    {
        return Err(Failure::AppleExpiredBeforeSubmit);
    }
    if let Ok(reply) = response {
        match reply.status {
            200..=299 => {
                if let Ok(data) = serde_json::from_slice::<Value>(&reply.data) {
                    if failed(&data) {
                        return Err(Failure::Rejected);
                    }
                    if let Some(created) = from_confirmation(data, &candidate) {
                        return Ok(created);
                    }
                }
            }
            408 | 500..=599 => {}
            _ => return Err(rejected(reply.status)),
        }
    }
    // 仅确认结果不明确时允许一次只读核对。不得重发 PUT，不生成导入预览。
    let list = flow.list_with_key(key);
    let expired = matches!(list, Ok(None)) || flow.session.expired();
    if let Ok(Some(bytes)) = list {
        if let Some(created) = matching(&bytes, &candidate) {
            return Ok(created);
        }
    }
    Err(Failure::Unconfirmed { candidate, expired })
}

fn failed(data: &Value) -> bool {
    [data, &data["privateEmail"]].into_iter().any(|entry| {
        entry["success"] == false
            || ["error", "errors", "serviceErrors"]
                .iter()
                .any(|key| match &entry[*key] {
                    Value::Null | Value::Bool(false) => false,
                    Value::String(s) => !s.is_empty(),
                    Value::Array(a) => !a.is_empty(),
                    Value::Object(o) => !o.is_empty(),
                    _ => true,
                })
    })
}

fn from_confirmation(mut data: Value, candidate: &str) -> Option<Created> {
    let success = data["success"] == true;
    let row = if data["privateEmail"].is_object() {
        &mut data["privateEmail"]
    } else {
        &mut data
    };
    if !row.is_object() {
        return None;
    }
    if ["emailAddress", "email", "hme"]
        .iter()
        .all(|k| row.get(*k).is_none())
    {
        // 只有明确成功或返回了服务商标识时，才允许使用候选地址补齐响应。
        if !success
            && row["success"] != true
            && !["id", "privateEmailId", "anonymousId"]
                .iter()
                .any(|k| row[*k].as_str().is_some_and(|s| !s.trim().is_empty()))
        {
            return None;
        }
        row["emailAddress"] = candidate.into();
    }
    let alias = parse_alias(row, true);
    (alias.email == candidate && matches!(alias.kind, AddressKind::Private)).then_some(Created {
        email: alias.email,
        remote: alias.remote,
        state: alias.state,
    })
}

fn matching(bytes: &[u8], candidate: &str) -> Option<Created> {
    let mut aliases = parse(bytes)
        .ok()?
        .into_iter()
        .filter(|r| r.email == candidate && matches!(r.kind, AddressKind::Private));
    let alias = aliases.next()?;
    if aliases.next().is_some() {
        return None;
    }
    Some(Created {
        email: alias.email,
        remote: alias.remote,
        state: alias.state,
    })
}

#[cfg(all(test, windows))]
#[test]
fn icloud_expiry_at_first_candidate_preserves_unsent_job() {
    use crate::{
        jobs::{reserve, Reservation, Work},
        tests::{call, setup},
    };
    use serde_json::json;
    struct Offline;
    impl Transport for Offline {
        fn send(&self, _: reqwest::blocking::Request) -> Result<protocol::Reply> {
            panic!("到期后不能发送候选地址或确认请求")
        }
    }
    let (_dir, m, _, _) = setup();
    let a = call(
        &m,
        json!({"action":"saveAccount","service":"ICLOUD","email":"expire@icloud.com"}),
    );
    let account_id = a["id"].as_str().unwrap().to_owned();
    let target = account_owner(&m.db().unwrap(), &account_id).unwrap();
    let mut session = protocol::Session::default();
    session.login_at = crate::now();
    m.save_cloud_session(&target, Some(&session), &|| false)
        .unwrap();
    let work = Work::Create {
        account_id,
        count: 1,
        label: "定时创建".into(),
    };
    let Reservation::Started(job) = reserve(&m.db().unwrap(), work, "timer", crate::now()).unwrap()
    else {
        panic!("领取失败")
    };
    // 模拟读取 Apple 账户信息后刚好到期。即使已登记发送意图，也不得把创建视为已提交。
    session.login_at -= super::LIFETIME;
    let mut flow = Flow {
        transport: &Offline,
        session,
        stopped: &|| false,
    };
    let mut report = Report::default();
    let result = m.run_batch(&job, &mut report, |label| {
        create_one(&m, &mut flow, "key", label)
    });
    m.finish(&job, report, result).unwrap();
    let summary = call(&m, json!({"action":"snapshot"}));
    assert_eq!(summary["jobs"][0]["state"], "SKIPPED");
    let detail = call(&m, json!({"action":"jobDetail","jobId":job.id}));
    assert_eq!(detail["items"][0]["state"], "NOT_SENT");
    assert!(m.restore_cloud_session(&target).unwrap().is_none());
}

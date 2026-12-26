use super::{
    account_owner, parse, parse_alias,
    protocol::{self, Flow, Transport},
    AddressKind, Owner,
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
            let Some(mut flow) = self.verified_cloud_flow(&target, &stopped, transport)? else {
                return Err(super::LOGIN_EXPIRED.into());
            };
            let key = match flow.account_key() {
                Ok(Some(key)) => key,
                Ok(None) => {
                    return Err(if self.check_cloud_session(&target, &mut flow)? {
                        "Apple 未允许获取创建权限，请稍后重试"
                    } else {
                        super::LOGIN_EXPIRED
                    }
                    .into());
                }
                Err(error) => {
                    self.defer_cloud_session(&target, &mut flow)?;
                    return Err(error);
                }
            };
            self.save_rotated_cloud_session(&target, &mut flow)?;
            let result = self.run_batch(job, report, |label| {
                // 上一项若未能持久化，先重试本地保存，不重发已确认的创建。
                self.save_rotated_cloud_session(&target, &mut flow)
                    .map_err(|e| Failure::Apple(e.to_string()))?;
                let outcome = create_one(self, &target, &mut flow, &key, label);
                if outcome.is_ok()
                    && flow.session.rotated
                    && self
                        .save_cloud_session(
                            &target,
                            super::login::SessionUpdate::Verified(&flow.session),
                            &|| false,
                        )
                        .is_ok()
                {
                    flow.session.rotated = false;
                }
                outcome
            });
            // 已发出的确认可能在用户停止后返回。保留其明确结果和凭据，不再发请求。
            if flow.session.rotated {
                let saved = self.save_cloud_session(
                    &target,
                    super::login::SessionUpdate::Verified(&flow.session),
                    &|| false,
                );
                return result.and(saved);
            }
            result
        })
    }
}

fn rejected(
    mailbox: &Mailbox,
    target: &Owner,
    flow: &mut Flow<'_>,
    status: u16,
    submitted: bool,
) -> Failure {
    if status == 401 {
        return match mailbox.check_cloud_session(target, flow) {
            Ok(false) if submitted => Failure::AppleReauth,
            Ok(false) => Failure::AppleExpiredBeforeSubmit,
            Ok(true) => Failure::Apple("Apple 拒绝了创建请求，未重复提交".into()),
            Err(e) => Failure::Apple(e.to_string()),
        };
    }
    if let Err(e) = mailbox.defer_cloud_session(target, flow) {
        return Failure::Apple(e.to_string());
    }
    match status {
        429 => Failure::Limited,
        403 => Failure::Apple("Apple 未允许创建，请检查隐藏邮件地址服务和账户权限".into()),
        _ => Failure::Apple(format!("Apple 未完成创建请求（HTTP {status}）")),
    }
}

fn create_one(
    mailbox: &Mailbox,
    target: &Owner,
    flow: &mut Flow<'_>,
    key: &str,
    label: &str,
) -> Outcome {
    let response = flow.candidate(key).map_err(|e| {
        let _ = mailbox.defer_cloud_session(target, flow);
        Failure::Apple(e.to_string())
    })?;
    if !(200..300).contains(&response.status) {
        return Err(rejected(mailbox, target, flow, response.status, false));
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
    mailbox
        .save_rotated_cloud_session(target, flow)
        .map_err(|e| Failure::Apple(e.to_string()))?;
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
    // 一旦确认请求已发出，取消只能阻止下一项。保留本次明确的响应，避免误判为未发送。
    let response = flow.confirm(key, &candidate, label);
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
            _ => return Err(rejected(mailbox, target, flow, reply.status, true)),
        }
    }
    // 仅确认结果不明确时允许一次只读核对。不得重发 PUT，不生成导入预览。
    let expired = match flow.list_with_key(key) {
        Ok(None) => matches!(mailbox.check_cloud_session(target, flow), Ok(false)),
        list => {
            if let Ok(Some(bytes)) = list {
                if let Some(created) = matching(&bytes, &candidate) {
                    return Ok(created);
                }
            }
            // 即使记录待验证状态失败，仍须保留待核对的候选地址。
            let _ = mailbox.defer_cloud_session(target, flow);
            false
        }
    };
    Err(Failure::Unconfirmed { candidate, expired })
}

fn failed(data: &Value) -> bool {
    protocol::failed(data) || protocol::failed(&data["privateEmail"])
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
fn icloud_unreadable_session_after_claim_preserves_unsent_job() {
    use super::login::SessionUpdate;
    use crate::{
        jobs::{reserve, Reservation, Work},
        tests::{call, setup},
    };
    use serde_json::json;
    struct Offline;
    impl Transport for Offline {
        fn send(&self, _: reqwest::blocking::Request) -> Result<protocol::Reply> {
            panic!("无可用凭据时不能发出请求")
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
    m.save_cloud_session(&target, SessionUpdate::Verified(&session), &|| false)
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
    m.db()
        .unwrap()
        .execute(
            "UPDATE mail_auth SET protected_value=X'00' WHERE account_id=? AND channel='SERVICE'",
            [&target.id],
        )
        .unwrap();
    let mut report = Report::default();
    let result = m.cloud_batch_with(&job, &mut report, &Offline);
    m.finish(&job, report, result).unwrap();
    let summary = call(&m, json!({"action":"snapshot"}));
    assert_eq!(summary["jobs"][0]["state"], "SKIPPED");
    let detail = call(&m, json!({"action":"jobDetail","jobId":job.id}));
    assert_eq!(detail["items"][0]["state"], "NOT_SENT");
    assert!(m.restore_cloud_session(&target).unwrap().is_none());
}

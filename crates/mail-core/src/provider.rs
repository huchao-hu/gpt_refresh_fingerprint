//! 创建任务按主邮箱路由到对应服务。记录每次提交结果，失败或结果未知时停止整批。
use crate::jobs::{Job, Report};
use crate::{email_key, id, now, storage, vault, Mailbox, Result};
use rusqlite::{params, Connection};
use serde_json::Value;
use std::{io::Read, sync::atomic::Ordering, time::Duration};
use zeroize::Zeroizing;

pub fn secret(db: &Connection, account: &str, channel: &str) -> Result<Zeroizing<String>> {
    let raw:Vec<u8>=db.query_row("SELECT protected_value FROM mail_auth WHERE account_id=?1 AND channel=?2 AND status='READY'",
        params![account,channel],|r|r.get(0)).map_err(|_|"请先在主邮箱管理中配置对应授权")?;
    let clear = vault::open(&raw, &format!("{account}:{channel}"))?;
    Ok(Zeroizing::new(
        std::str::from_utf8(&clear)
            .map_err(|_| "请重新授权")?
            .to_owned(),
    ))
}

pub(crate) enum Failure {
    Reauth,
    Limited,
    Rejected,
    Unknown,
    Offline,
    Apple(String),
    Unconfirmed { candidate: String, expired: bool },
    Conflict { candidate: String, submitted: bool },
    AppleReauth,
    AppleExpiredBeforeSubmit,
}
impl Failure {
    pub(crate) fn needs_apple_login(&self) -> bool {
        matches!(
            self,
            Self::AppleReauth
                | Self::AppleExpiredBeforeSubmit
                | Self::Unconfirmed { expired: true, .. }
        )
    }

    fn reason(&self) -> &str {
        match self {
            Self::Reauth => "授权已失效，请重新配置 Duck 令牌",
            Self::Limited => "服务商限制了创建频率，已停止本批任务",
            Self::Rejected => "服务商拒绝了创建请求",
            Self::Unknown => "无法确定服务商是否已创建，请先核对，程序不会重发",
            Self::Offline => "无法连接服务商，未发送创建请求",
            Self::Apple(reason) => reason,
            Self::AppleReauth => "iCloud 登录已失效，请重新登录",
            Self::AppleExpiredBeforeSubmit => crate::icloud::LOGIN_EXPIRED,
            Self::Conflict {
                submitted: false, ..
            } => "候选地址与已有收件地址冲突，未提交创建",
            Self::Conflict {
                submitted: true, ..
            } => "服务商返回的地址或标识与本机资料冲突，请手动核对，未重复提交",
            Self::Unconfirmed { expired: true, .. } => {
                "登录已过期，无法确认创建结果，请重新登录后手动核对"
            }
            Self::Unconfirmed { .. } => "未能核实 iCloud 候选地址，请手动拉取核对，未重复提交",
        }
    }
}

pub(crate) fn address_taken(db: &Connection, key: &str) -> Result<bool> {
    Ok(db
        .prepare_cached("SELECT 1 FROM mail_address WHERE email_key=?")?
        .exists([key])?
        || storage::ImapLogins::load(db)?
            .icloud_owner(key, "")
            .is_some())
}

pub(crate) struct Created {
    pub email: String,
    pub remote: String,
    pub state: &'static str,
}

impl Created {
    fn duck(email: String) -> Self {
        Self {
            remote: email.trim_end_matches("@duck.com").to_owned(),
            email,
            state: "ACTIVE",
        }
    }
}

fn decode_address(data: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(data).ok()?;
    let value = v.get("address")?.as_str()?.trim().to_lowercase();
    let email = if value.contains('@') {
        value
    } else {
        format!("{value}@duck.com")
    };
    email_key(&email).ok().filter(|s| s.ends_with("@duck.com"))
}

fn send(client: &reqwest::blocking::Client, secret: &str) -> std::result::Result<String, Failure> {
    let response = client
        .post("https://quack.duckduckgo.com/api/email/addresses")
        .bearer_auth(secret)
        .header("Accept", "application/json")
        .send()
        .map_err(|e| {
            if e.is_connect() {
                Failure::Offline
            } else {
                Failure::Unknown
            }
        })?;
    match response.status().as_u16() {
        200 | 201 => {
            let mut body = Vec::new();
            response
                .take(32769)
                .read_to_end(&mut body)
                .map_err(|_| Failure::Unknown)?;
            if body.len() > 32768 {
                return Err(Failure::Unknown);
            }
            decode_address(&body).ok_or(Failure::Unknown)
        }
        401 | 403 => Err(Failure::Reauth),
        429 => Err(Failure::Limited),
        400 | 402 | 404 | 405 | 422 => Err(Failure::Rejected),
        _ => Err(Failure::Unknown),
    }
}

impl Mailbox {
    pub(crate) fn create_batch(&self, job: &Job, report: &mut Report) -> Result<()> {
        let service = crate::storage::active(&*self.db()?, &job.account)?;
        if service == "ICLOUD" {
            return self.cloud_batch(job, report);
        }
        if !matches!(service.as_str(), "DUCK" | crate::storage::NETEASE) {
            return Err("主邮箱不支持创建隐私地址".into());
        }
        let token = secret(&*self.db()?, &job.account, "SERVICE")?;
        let client = reqwest::blocking::Client::builder()
            .user_agent("Codex-Aegis-Mail/1.0")
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| "无法初始化安全连接")?;
        self.run_batch(job, report, |_| send(&client, &token).map(Created::duck))
    }

    pub(crate) fn run_batch(
        &self,
        job: &Job,
        report: &mut Report,
        mut create: impl FnMut(&str) -> std::result::Result<Created, Failure>,
    ) -> Result<()> {
        for n in 1..=job.count {
            if self.paused.load(Ordering::SeqCst) || job.cancelled() {
                break;
            }
            // 必须先提交发送意图。崩溃、断线、保存失败均不可自动重试。
            if self.db()?.execute("UPDATE mail_job_item SET state='SENDING',sent_at=?3,updated_at=?3 WHERE job_id=?1 AND ordinal=?2 AND state='PENDING'",params![job.id,n,now()])?!=1{
                return Err("任务已处理，请刷新".into())
            }
            let label = if job.count == 1 {
                job.label.clone()
            } else {
                format!("{} {}", job.label, n)
            };
            let outcome = create(&label);
            let mut db = self.db()?;
            let tx = db.transaction()?;
            let t = now();
            // 请求在途时，其他主邮箱仍可能修改登录地址。确认返回后必须在落库事务里再次核对。
            let outcome = match outcome {
                Ok(row) if address_taken(&tx, &row.email)? || (!row.remote.is_empty()
                    && tx.prepare_cached(
                        "SELECT 1 FROM mail_alias WHERE service=(SELECT service FROM mail_account WHERE id=?1)
                         AND remote_id<>'' AND remote_id=?2",
                    )?.exists(params![job.account, row.remote])?) =>
                {
                    Err(Failure::Conflict { candidate: row.email, submitted: true })
                }
                other => other,
            };
            match outcome {
                Ok(Created {
                    email,
                    remote,
                    state,
                }) => {
                    let key = id();
                    tx.execute("INSERT INTO mail_address(id,kind,email,email_key,label,created_at,updated_at,state) VALUES(?1,'ALIAS',?2,?2,?3,?4,?4,?5)",
                        params![key,email,label,t,state])?;
                    tx.execute("INSERT INTO mail_alias(id,account_id,service,remote_id,created_at,updated_at) SELECT ?1,id,service,?3,?4,?4 FROM mail_account WHERE id=?2",params![key,job.account,remote,t])?;
                    tx.execute("UPDATE mail_job_item SET state='SUCCEEDED',result_key=?3,remote_id=?4,finished_at=?5,updated_at=?5 WHERE job_id=?1 AND ordinal=?2",params![job.id,n,email,remote,t])?;
                    tx.commit()?;
                    report.added += 1;
                }
                Err(reason) => {
                    let state = match reason {
                        Failure::Unknown
                        | Failure::Unconfirmed { .. }
                        | Failure::Conflict {
                            submitted: true, ..
                        } => "UNKNOWN",
                        Failure::Offline
                        | Failure::AppleExpiredBeforeSubmit
                        | Failure::Conflict {
                            submitted: false, ..
                        } => "NOT_SENT",
                        _ => "FAILED",
                    };
                    if reason.needs_apple_login() {
                        crate::icloud::expire(&tx, &job.account, t)?;
                    } else if matches!(reason, Failure::Reauth) {
                        tx.execute("UPDATE mail_auth SET status='REAUTH',updated_at=?2 WHERE account_id=?1 AND channel='SERVICE'",params![job.account,t])?;
                    }
                    let candidate = match &reason {
                        Failure::Unconfirmed { candidate, .. }
                        | Failure::Conflict { candidate, .. } => candidate.as_str(),
                        _ => "",
                    };
                    tx.execute("UPDATE mail_job_item SET state=?3,error_code=?4,finished_at=?5,updated_at=?5,result_key=?6 WHERE job_id=?1 AND ordinal=?2",params![job.id,n,state,reason.reason(),t,candidate])?;
                    tx.commit()?;
                    return Err(reason.reason().into());
                }
            }
            drop(db);
            if n != job.count {
                self.emit(job, "RUNNING");
                // 间隔发送。遇到限流或任何结果不确定即停。
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn icloud_direct_collision_after_submit_keeps_candidate_and_never_resends() {
        use crate::{
            jobs::{reserve, Reservation, Work},
            tests::{call, ready, setup},
        };
        use serde_json::json;
        let (_dir, m, owner, _) = setup();
        ready(&m, &owner, "SERVICE");
        let work = Work::Create {
            account_id: owner,
            label: "测试".into(),
            count: 2,
        };
        let Reservation::Started(job) = reserve(&m.db().unwrap(), work, "collision", 0).unwrap()
        else {
            panic!()
        };
        let mut report = Report::default();
        let mut calls = 0;
        let result = m.run_batch(&job, &mut report, |_| {
            calls += 1;
            assert_eq!(calls, 1);
            call(
                &m,
                json!({"action":"saveAccount","service":"ICLOUD","email":"card@example.test",
                "imapLogin":"USED@duck.com"}),
            );
            Ok(Created::duck("used@duck.com".into()))
        });
        assert!(result.is_err());
        m.finish(&job, report, result).unwrap();
        let detail = call(&m, json!({"action":"jobDetail","jobId":job.id}));
        assert_eq!(detail["items"][0]["state"], "UNKNOWN");
        assert_eq!(detail["items"][0]["email"], "used@duck.com");
        assert_eq!(detail["items"][1]["state"], "NOT_SENT");
        assert_eq!(
            call(&m, json!({"action":"snapshot"}))["aliases"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
    }
    #[test]
    fn response_must_be_a_duck_address() {
        assert_eq!(
            decode_address(br#"{"address":"Tea"}"#).unwrap(),
            "tea@duck.com"
        );
        assert!(decode_address(br#"{"address":"a@other.test"}"#).is_none());
        assert!(decode_address(b"{}").is_none());
    }
    #[test]
    fn scheduled_creation_keeps_ownership_when_import_confirms_mid_request() {
        use crate::{
            jobs::{reserve, Reservation, Work},
            perf_tests::{import_fixture, ImportFixture},
            tests::{call, ready, setup, NoFiles},
        };
        use serde_json::json;
        let (_dir, m, owner, _) = setup();
        ready(&m, &owner, "SERVICE");
        let data = import_fixture(1024);
        let preview = || {
            let file = ImportFixture(std::cell::RefCell::new(Some(data.clone())));
            m.handle(json!({"action":"importPreview"}), &file).unwrap()
        };
        let apply = |p: &Value| {
            m.handle(
                json!({"action":"importApply","previewId":p["previewId"],"requestId":id()}),
                &NoFiles,
            )
        };
        let original = preview();
        assert_eq!(original["added"], 1024);
        let work = Work::Create {
            account_id: owner.clone(),
            label: "定时创建".into(),
            count: 1,
        };
        let Reservation::Started(job) =
            reserve(&m.db().unwrap(), work, "timer:fixture", now()).unwrap()
        else {
            panic!("expected a new scheduled task")
        };
        let mut report = Report::default();
        let result = m.run_batch(&job, &mut report, |_| {
            // 模拟已发出创建请求，服务商还未返回结果。另一线程提交现有预览。
            let error = std::thread::scope(|scope| {
                scope
                    .spawn(|| apply(&original))
                    .join()
                    .unwrap()
                    .unwrap_err()
            });
            assert!(error.to_string().contains("重新预览"));
            Ok(Created::duck("user9@duck.com".into()))
        });
        m.finish(&job, report, result).unwrap();
        let after = preview();
        assert_eq!(after["conflicts"], 1);
        assert_eq!(apply(&after).unwrap()["added"], 1023);
        let data = call(&m, json!({"action":"snapshot"}));
        assert_eq!(data["jobs"][0]["state"], "SUCCEEDED");
        let mut aliases = data["aliases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["email"] == "user9@duck.com");
        assert_eq!(aliases.next().unwrap()["accountId"], owner);
        assert!(aliases.next().is_none());
    }

    #[test]
    fn unknown_stops_the_batch_and_first_address_is_preserved() {
        use crate::{
            jobs::{reserve, Reservation, Work},
            tests::{call, ready, setup},
        };
        let (_d, m, a, _) = setup();
        ready(&m, &a, "SERVICE");
        let work = Work::Create {
            account_id: a,
            label: "新".into(),
            count: 3,
        };
        let Reservation::Started(job) = reserve(&m.db().unwrap(), work, "batch", 0).unwrap() else {
            panic!()
        };
        let mut report = Report::default();
        let mut calls = 0;
        let result = m.run_batch(&job, &mut report, |_| {
            calls += 1;
            if calls == 1 {
                Ok(Created::duck("one@duck.com".into()))
            } else {
                Err(Failure::Unknown)
            }
        });
        assert_eq!(calls, 2);
        assert!(result.is_err());
        m.finish(&job, report, result).unwrap();
        let info = call(&m, serde_json::json!({"action":"snapshot"}));
        assert_eq!(info["aliases"].as_array().unwrap().len(), 3);
        let record = &info["jobs"][0];
        assert_eq!(record["state"], "UNKNOWN");
        let record = call(
            &m,
            serde_json::json!({"action":"jobDetail","jobId":record["id"]}),
        );
        assert_eq!(record["items"][0]["email"], "one@duck.com");
        assert_eq!(record["items"][1]["state"], "UNKNOWN");
        assert_eq!(record["items"][2]["state"], "NOT_SENT");
    }
}

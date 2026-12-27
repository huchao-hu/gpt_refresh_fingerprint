use std::collections::HashSet;
use std::fs::File;
use std::io;

use chrono::{Local, NaiveDateTime, TimeDelta};
use serde::Serialize;

use super::{tail_through, AuditLogger};

// 只向房卡柜提供本机审计汇总，不附带时间、账号或邮箱明细。
#[derive(Clone, Debug, Hash, Serialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum SwitchSummary {
    Ready { accounts: usize, switches: usize },
    Incomplete,
    Unavailable,
}

// 审计记录里只取完成操作的账号键。标题、错误和未写完的行不能当成成功记录。
fn recorded_account(text: &str) -> Option<&str> {
    let (key, rest) = text.split_once(" (")?;
    let valid = key == crate::domain::identity::APIKEY_MODE_KEY
        || key
            .strip_prefix("acct_")
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit()));
    (valid && rest.ends_with(')')).then_some(key)
}

impl AuditLogger {
    pub fn dashboard_logs(&self) -> (Vec<String>, SwitchSummary) {
        self.dashboard_at(Local::now().naive_local())
    }

    fn dashboard_at(&self, now: NaiveDateTime) -> (Vec<String>, SwitchSummary) {
        const DISPLAY_LINES: usize = 80;
        let cutoff = now - TimeDelta::minutes(30);
        let prefix = cutoff.format("[%F %T]").to_string();
        let current = File::open(&self.log_file)
            .and_then(|mut file| tail_through(&mut file, DISPLAY_LINES, Some(&prefix)));
        let mut current = match current {
            Ok(lines) => lines,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return (vec![], SwitchSummary::Incomplete)
            }
            Err(_) => return (vec![], SwitchSummary::Unavailable),
        };
        let result = self.summarize(&current, cutoff, now, &prefix);
        if current.len() > DISPLAY_LINES {
            current.drain(..current.len() - DISPLAY_LINES);
        }
        (current, result.unwrap_or(SwitchSummary::Unavailable))
    }

    fn summarize(
        &self,
        current: &[String],
        cutoff: NaiveDateTime,
        now: NaiveDateTime,
        prefix: &str,
    ) -> io::Result<SwitchSummary> {
        // 本机日志轮转时，最近半小时的前半段可能还在上一卷。
        let mut older = Vec::new();
        if current.is_empty() {
            return Ok(SwitchSummary::Incomplete);
        }
        if !current
            .first()
            .is_some_and(|s| s.get(..21).is_some_and(|ts| ts <= prefix))
        {
            let mut old = self.log_file.as_os_str().to_owned();
            old.push(".old");
            match File::open(old) {
                Ok(mut file) => older = tail_through(&mut file, 1, Some(prefix))?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    return Ok(SwitchSummary::Incomplete)
                }
                Err(e) => return Err(e),
            }
        }
        let mut covered = false;
        let mut accounts = HashSet::new();
        let mut switches = 0;
        let mut last = None;
        let mut signed_out = None;
        for line in older.iter().chain(current) {
            let Some((stamp, body)) = line.split_once("] ") else {
                return Ok(SwitchSummary::Incomplete);
            };
            let Ok(at) = NaiveDateTime::parse_from_str(stamp, "[%F %T") else {
                return Ok(SwitchSummary::Incomplete);
            };
            if at > now {
                continue;
            }
            covered |= at <= cutoff;
            let Some(message) = body.strip_prefix("[INFO] ") else {
                continue;
            };
            if let Some(rest) = message.strip_prefix("[原生退出清洗] 旧号 ") {
                signed_out = rest.split_whitespace().next();
                continue;
            }
            let Some((mode, text)) = message.split_once("] ") else {
                continue;
            };
            let from_blank = mode.starts_with("[空白槽") || mode == "[原生登录认领新号";
            let (previous, target) = if let Some(tag) = mode.strip_prefix("[切号隔离-") {
                let Some((from, to)) = text.split_once("-> ") else {
                    return Ok(SwitchSummary::Incomplete);
                };
                let source = if tag.starts_with("首次切号") || tag.starts_with("空白槽") {
                    // 首次登录没有来源账号。仅在已知原生退出、随后切入其他账号时计数。
                    signed_out.take()
                } else {
                    signed_out = None;
                    Some(from.trim())
                };
                (source, to)
            } else if from_blank {
                (
                    signed_out.take(),
                    text.strip_prefix("账号 ").unwrap_or_default(),
                )
            } else {
                continue;
            };
            let Some(target) = recorded_account(target) else {
                return Ok(SwitchSummary::Incomplete);
            };
            // 以完成时间为准。边界之前的记录只用来辨别来源，不能加到计数里。
            if at > cutoff && previous.is_some() && previous != Some(target) && last != Some(target)
            {
                accounts.insert(target);
                switches += 1;
            }
            last = Some(target);
        }
        Ok(if covered {
            SwitchSummary::Ready {
                accounts: accounts.len(),
                switches,
            }
        } else {
            SwitchSummary::Incomplete
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use SwitchSummary::*;

    fn time(clock: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(&format!("2026-12-27 {clock}"), "%F %T").unwrap()
    }

    fn log(clock: &str, text: &str) -> String {
        format!("[2026-12-27 {clock}] [INFO] {text}\n")
    }

    #[test]
    fn counts_distinct_destinations_and_expires_each_event() {
        let dir = tempfile::tempdir().unwrap();
        let logger = AuditLogger::new(dir.path().join("activity.log"));
        let first = log("10:00:00", "[切号隔离-老号还原] acct_a -> acct_b (masked)");
        let lines = log("09:40:00", "启动")
            + &first
            + &first
            + &log("10:02:00", "[切号隔离-老号还原] acct_b -> acct_b (masked)")
            + &log("10:10:00", "[切号隔离-老号还原] -> acct_c (masked)")
            + &log("10:20:00", "[切号隔离-老号还原] acct_c -> acct_b (masked)");
        fs::write(&logger.log_file, lines).unwrap();
        for (at, accounts, switches) in [
            ("10:20:00", 2, 3),
            ("10:30:00", 2, 2),
            ("10:40:00", 1, 1),
            ("10:50:00", 0, 0),
        ] {
            assert_eq!(
                logger.dashboard_at(time(at)).1,
                Ready { accounts, switches }
            );
        }
    }

    #[test]
    fn reads_across_rotation_and_beyond_display_tail_without_counting_first_login() {
        let dir = tempfile::tempdir().unwrap();
        let logger = AuditLogger::new(dir.path().join("activity.log"));
        let before = log("09:20:00", "启动")
            + &log("10:01:00", "[切号隔离-首次切号启动新号] -> acct_a (masked)")
            + &log("10:02:00", "[切号隔离-老号还原] acct_a -> acct_b (masked)");
        fs::write(dir.path().join("activity.log.old"), before).unwrap();
        let after = log("10:03:00", "打开窗口").repeat(500)
            + &log("10:04:00", "[原生退出清洗] 旧号 acct_b (masked)")
            + &log("10:05:00", "[原生登录认领新号] 账号 acct_c (masked)")
            + &log("10:06:00", "[原生退出清洗] 旧号 acct_c (masked)")
            + &log("10:07:00", "[空白槽还原老号] 账号 acct_c (masked)")
            + "[2026-12-27 10:08:00] [ERROR] [切号隔离-失败] acct_c -> acct_d (masked)\n";
        fs::write(&logger.log_file, after).unwrap();
        let (visible, summary) = logger.dashboard_at(time("10:20:00"));
        assert_eq!(visible.len(), 80);
        assert_eq!(
            summary,
            Ready {
                accounts: 2,
                switches: 2
            }
        );
    }

    #[test]
    fn uses_completion_time_across_window_and_never_serializes_account_names() {
        let dir = tempfile::tempdir().unwrap();
        let logger = AuditLogger::new(dir.path().join("activity.log"));
        let lines = log("09:59:59", "[原生退出清洗] 旧号 acct_a (masked)")
            + &log("10:00:01", "[原生登录认领新号] 账号 acct_b (masked)")
            + &log("10:12:00", "打开窗口")
            + &log("10:31:00", "[切号隔离-老号还原] acct_b -> acct_c (masked)");
        fs::write(&logger.log_file, lines).unwrap();
        let summary = logger.dashboard_at(time("10:30:00")).1;
        assert_eq!(
            serde_json::to_value(summary).unwrap(),
            serde_json::json!({"status":"ready", "accounts":1, "switches":1})
        );
        assert_eq!(
            logger.dashboard_at(time("10:30:01")).1,
            Ready {
                accounts: 0,
                switches: 0
            }
        );
    }

    #[test]
    fn missing_timespan_and_unreadable_files_are_not_zero() {
        let dir = tempfile::tempdir().unwrap();
        let logger = AuditLogger::new(dir.path().join("activity.log"));
        fs::write(&logger.log_file, log("10:05:00", "启动")).unwrap();
        assert_eq!(logger.dashboard_at(time("10:10:00")).1, Incomplete);
        let damaged = log("09:20:00", "启动") + &log("10:05:00", "[切号隔离-老号还原] -> acct_");
        fs::write(&logger.log_file, damaged).unwrap();
        assert_eq!(logger.dashboard_at(time("10:10:00")).1, Incomplete);
        let logger = AuditLogger::new(dir.path().to_owned());
        assert_eq!(logger.dashboard_at(time("10:10:00")).1, Unavailable);
    }
}

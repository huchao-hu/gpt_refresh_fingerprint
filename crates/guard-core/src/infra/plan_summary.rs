//! 独立的只读套餐摘要。只接受 Cockpit Tools 的 Codex 摘要索引，不加载账号详情。
use chrono::DateTime;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Deserialize)]
struct Summary {
    id: String,
    email: String,
    plan_type: Option<String>,
    subscription_active_until: Option<String>,
}

#[derive(Deserialize)]
struct LegacyIndex {
    accounts: Vec<Summary>,
}

#[derive(Deserialize)]
struct IndexState {
    source: u8,
    complete: bool,
}

/// 仅使用已经展示在本应用卡片上的两个字段。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardIdentity {
    pub account_key: String,
    pub email: String,
}

pub struct PlanIndex {
    rows: Vec<Summary>,
    pub read_at: i64,
}

fn root() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("COCKPIT_TOOLS_DATA_DIR").filter(|v| !v.is_empty()) {
        let dir = PathBuf::from(dir);
        return dir.is_absolute().then_some(dir);
    }
    let home = dirs::home_dir()?;
    let current = home.join(".cockpit_tools");
    Some(if current.try_exists().ok()? {
        current
    } else {
        home.join(".antigravity_cockpit")
    })
}

// v1.6.4 的迁移在 complete 后切换来源。状态和摘要必须来自同一读事务。
// 活跃数据库读取失败时不能用旧 JSON 覆盖已知值。
fn read_index(dir: &Path) -> Option<Vec<Summary>> {
    let database = dir.join("codex_accounts.sqlite");
    if database.try_exists().ok()? {
        if !database.symlink_metadata().ok()?.is_file() {
            return None;
        }
        let mut db = Connection::open_with_flags(
            database,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .ok()?;
        db.busy_timeout(Duration::from_millis(250)).ok()?;
        db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")
            .ok()?;
        let tx = db.transaction().ok()?;
        let raw: Option<String> = tx
            .query_row(
                "SELECT state FROM account_index_state WHERE singleton=1",
                [],
                |row| row.get(0),
            )
            .optional()
            .ok()?;
        if let Some(raw) = raw {
            let state: IndexState = serde_json::from_str(&raw).ok()?;
            if state.complete {
                let mut query = tx
                    .prepare(
                        "SELECT account_id, email, plan_type, subscription_active_until
                         FROM summaries WHERE source=?1",
                    )
                    .ok()?;
                let rows = query
                    .query_map([state.source], |row| {
                        Ok(Summary {
                            id: row.get(0)?,
                            email: row.get(1)?,
                            plan_type: row.get(2)?,
                            subscription_active_until: row.get(3)?,
                        })
                    })
                    .ok()?;
                return rows.collect::<rusqlite::Result<Vec<_>>>().ok();
            }
        }
    }
    let legacy = dir.join("codex_accounts.json");
    if !legacy.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let file = fs::File::open(legacy).ok()?;
    let index: LegacyIndex = serde_json::from_reader(std::io::BufReader::new(file)).ok()?;
    Some(index.accounts)
}

fn email_key(email: &str) -> Option<String> {
    let value = email.trim();
    let (name, domain) = value.split_once('@')?;
    if name.is_empty() || domain.is_empty() || domain.contains('@') || value.contains('*') {
        return None;
    }
    Some(value.to_ascii_lowercase())
}

fn expiry_seconds(value: &str) -> Option<i64> {
    if let Ok(n) = value.trim().parse::<i64>() {
        return Some(if n >= 1_000_000_000_000 { n / 1000 } else { n });
    }
    DateTime::parse_from_rfc3339(value.trim())
        .ok()
        .map(|t| t.timestamp())
        .or_else(|| {
            let date = chrono::NaiveDate::parse_from_str(value.trim(), "%Y-%m-%d").ok()?;
            Some(date.and_hms_opt(0, 0, 0)?.and_utc().timestamp())
        })
}

fn label(row: &Summary, now: i64) -> Option<&'static str> {
    let value = row.plan_type.as_deref()?.trim().to_ascii_lowercase();
    let normalized = value
        .split([' ', '_', '-'])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let plan = match normalized.strip_prefix("chatgpt-").unwrap_or(&normalized) {
        "free" => "FREE",
        "go" => "GO",
        "plus" => "PLUS",
        "prolite" | "pro-lite" | "pro-5x" | "codex-pro-5x" | "pro-100" | "chatgptprolite" => {
            "PRO 100"
        }
        "pro" | "pro-20x" | "codex-pro-20x" | "pro-200" | "chatgptpro" => "PRO 200",
        "promax" | "pro-max" | "pro-500" | "chatgptpromax" => "PRO 500",
        "team" => "TEAM",
        "business" => "BUSINESS",
        "enterprise" => "ENTERPRISE",
        "edu" => "EDU",
        _ => return None,
    };
    // 与 Cockpit Tools 普通订阅的到期显示规则一致，缺少套餐不推断成免费。
    if row
        .subscription_active_until
        .as_deref()
        .and_then(expiry_seconds)
        .is_some_and(|end| (0..=now).contains(&end))
    {
        return Some("FREE");
    }
    Some(plan)
}

// 同一个邮箱出现两个不同标识后，始终标记为不唯一。
fn unique<K: Eq + std::hash::Hash, V: Eq>(map: &mut HashMap<K, Option<V>>, key: K, value: V) {
    map.entry(key)
        .and_modify(|current| {
            if current.as_ref() != Some(&value) {
                *current = None;
            }
        })
        .or_insert(Some(value));
}

impl PlanIndex {
    pub fn load() -> Option<Self> {
        let rows = read_index(&root()?)?;
        Some(Self {
            rows,
            read_at: chrono::Utc::now().timestamp(),
        })
    }

    /// 精确 ID 优先。邮箱只在索引和两页卡片中均唯一时用于匹配。
    pub fn badges(&self, cards: &[CardIdentity]) -> HashMap<String, &'static str> {
        let mut by_id = HashMap::new();
        let mut by_email = HashMap::new();
        for (i, row) in self.rows.iter().enumerate() {
            unique(&mut by_id, row.id.as_str(), i);
            if let Some(email) = email_key(&row.email) {
                unique(&mut by_email, email, i);
            }
        }
        let mut local_ids = HashMap::new();
        let mut local_emails = HashMap::new();
        let mut keys = HashSet::new();
        for card in cards {
            let key = card.account_key.as_str();
            if key.trim().is_empty() {
                continue;
            }
            keys.insert(key);
            if let Some(email) = email_key(&card.email) {
                unique(&mut local_ids, email.clone(), key);
                unique(&mut local_emails, key, email);
            }
        }
        let mut result = HashMap::new();
        for &key in &keys {
            let row = match by_id.get(key) {
                Some(Some(i)) => {
                    let row = &self.rows[*i];
                    if let (Some(known), Some(source)) =
                        (local_emails.get(key), email_key(&row.email))
                    {
                        if known.as_ref() != Some(&source) {
                            continue;
                        }
                    }
                    row
                }
                Some(None) => continue,
                None => {
                    let Some(Some(email)) = local_emails.get(key) else {
                        continue;
                    };
                    if local_ids.get(email) != Some(&Some(key)) {
                        continue;
                    }
                    let Some(Some(i)) = by_email.get(email) else {
                        continue;
                    };
                    let candidate = &self.rows[*i];
                    if candidate.id.trim().is_empty()
                        || keys.contains(candidate.id.as_str())
                        || by_id.get(candidate.id.as_str()) != Some(&Some(*i))
                    {
                        continue;
                    }
                    candidate
                }
            };
            if let Some(name) = label(row, self.read_at) {
                result.insert(key.to_owned(), name);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;
    const LEGACY: &str = r#"{"accounts":[{"id":"A","email":"a@example.org","plan_type":"plus"}]}"#;

    fn card(key: &str, email: &str) -> CardIdentity {
        CardIdentity {
            account_key: key.into(),
            email: email.into(),
        }
    }

    fn row(id: &str, email: &str, plan: &str) -> Summary {
        Summary {
            id: id.into(),
            email: email.into(),
            plan_type: Some(plan.into()),
            subscription_active_until: None,
        }
    }

    #[test]
    fn plans_and_expiry_require_an_identifiable_subscription() {
        for (raw, shown) in [
            ("free", "FREE"),
            ("Go", "GO"),
            ("plus", "PLUS"),
            ("pro_lite", "PRO 100"),
            ("codex-pro-5x", "PRO 100"),
            ("Pro 100", "PRO 100"),
            ("pro", "PRO 200"),
            ("codex-pro-20x", "PRO 200"),
            ("Pro 200", "PRO 200"),
            ("promax", "PRO 500"),
            ("pro-500", "PRO 500"),
            ("team", "TEAM"),
            ("business", "BUSINESS"),
            ("ENTERPRISE", "ENTERPRISE"),
            ("edu", "EDU"),
        ] {
            assert_eq!(label(&row("A", "", raw), NOW), Some(shown));
        }
        for raw in ["", "unknown", "pro-999", "api_key"] {
            assert_eq!(label(&row("A", "", raw), NOW), None);
        }
        let mut record = row("A", "", "TEAM");
        for end in [
            "2026-01-01T00:00:00Z",
            "2026-01-01",
            "1800000000",
            "1800000000000",
        ] {
            record.subscription_active_until = Some(end.into());
            assert_eq!(label(&record, NOW), Some("FREE"));
        }
        record.subscription_active_until = Some("1800000001000".into());
        assert_eq!(label(&record, NOW), Some("TEAM"));
        record.plan_type = None;
        assert_eq!(label(&record, NOW), None);
    }

    #[test]
    fn both_pages_share_one_result_per_key_and_upgrades_stay_local() {
        let cards = [
            card("A", "a@example.org"),
            card("B", "b@example.org"),
            card("A", "A@EXAMPLE.ORG"),
            card("A", ""),
        ];
        let mut index = PlanIndex {
            rows: vec![
                row("source-a", "a@example.org", "plus"),
                row("source-b", "b@example.org", "team"),
            ],
            read_at: NOW,
        };
        let first = index.badges(&cards);
        assert_eq!(first.len(), 2);
        assert_eq!(first["A"], "PLUS");
        assert_eq!(first["B"], "TEAM");
        index.rows[0].plan_type = Some("pro-lite".into());
        let second = index.badges(&cards);
        assert_eq!(second["A"], "PRO 100");
        assert_eq!(second["B"], "TEAM");
    }

    #[test]
    fn ambiguous_email_never_crosses_accounts() {
        let email = "same@example.org";
        let mut index = PlanIndex {
            rows: vec![row("A", email, "plus"), row("B", email, "team")],
            read_at: NOW,
        };
        let exact = index.badges(&[card("A", email), card("B", email)]);
        assert_eq!(exact["A"], "PLUS");
        assert_eq!(exact["B"], "TEAM");
        assert!(index.badges(&[card("X", email)]).is_empty());
        index.rows.pop();
        assert!(index
            .badges(&[card("X", email), card("Y", email), card("X", email)])
            .is_empty());
        assert!(index.badges(&[card("X", "s***@example.org")]).is_empty());
        assert!(index.badges(&[card("A", "other@example.org")]).is_empty());
        assert!(index
            .badges(&[card("X", email), card("X", "other@example.org")])
            .is_empty());
    }

    #[test]
    fn reads_only_existing_summary_and_never_creates_a_database() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        assert!(read_index(dir).is_none());
        assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
        fs::write(dir.join("codex_accounts.json"), LEGACY).unwrap();
        assert_eq!(label(&read_index(dir).unwrap()[0], NOW), Some("PLUS"));
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
        fs::write(dir.join("codex_accounts.sqlite"), "incompatible").unwrap();
        assert!(read_index(dir).is_none());
    }

    #[test]
    fn sqlite_uses_only_the_committed_source_and_preserves_both_files() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let legacy = dir.join("codex_accounts.json");
        let db_path = dir.join("codex_accounts.sqlite");
        fs::write(&legacy, LEGACY).unwrap();
        let db = Connection::open(&db_path).unwrap();
        db.execute_batch(r#"
            CREATE TABLE account_index_state(singleton INTEGER PRIMARY KEY, state TEXT);
            CREATE TABLE summaries(source INTEGER, account_id TEXT, email TEXT, plan_type TEXT, subscription_active_until TEXT);
            INSERT INTO account_index_state VALUES (1, '{"source":1,"complete":false}');
            INSERT INTO summaries VALUES (1,'A','a@example.org','free',NULL),(2,'A','a@example.org','pro_100',NULL);
        "#).unwrap();
        assert_eq!(label(&read_index(dir).unwrap()[0], NOW), Some("PLUS"));
        db.execute_batch(r#"UPDATE account_index_state SET state='{"source":2,"complete":true}'"#)
            .unwrap();
        let original = fs::read(&db_path).unwrap();
        let data = read_index(dir).unwrap();
        assert_eq!(data.len(), 1);
        assert_eq!(label(&data[0], NOW), Some("PRO 100"));
        assert_eq!(fs::read(&db_path).unwrap(), original);
        assert_eq!(fs::read_to_string(&legacy).unwrap(), LEGACY);
    }
}

//! 独立的只读套餐摘要。只接受 Cockpit Tools 的 Codex 摘要索引，不加载账号详情。
use chrono::DateTime;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::HashMap;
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
    rows: Vec<IndexedPlan>,
    by_email: Vec<usize>,
    pub read_at: i64,
}

struct IndexedPlan {
    id: Box<str>,
    email: Option<Box<str>>,
    badge: Option<&'static str>,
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

fn email_key(email: &str) -> Option<Cow<'_, str>> {
    let value = email.trim();
    let (name, domain) = value.split_once('@')?;
    if name.is_empty() || domain.is_empty() || domain.contains('@') || value.contains('*') {
        return None;
    }
    Some(if value.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(value.to_ascii_lowercase())
    } else {
        Cow::Borrowed(value)
    })
}

pub fn expiry_seconds(value: &str) -> Option<i64> {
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

pub fn subscription_expired(value: &str) -> bool {
    expiry_seconds(value).is_some_and(|t| t <= chrono::Utc::now().timestamp())
}

fn subscription_label(raw: &str) -> Option<&'static str> {
    let separator = |c: char| c.is_ascii_whitespace() || matches!(c, '_' | '-');
    let normalized = raw.trim_matches(separator).to_ascii_lowercase();
    // 摘要可能是 chatgptplusplan，也可能是 ChatGPT Plus Plan。
    let name = normalized.strip_prefix("chatgpt").unwrap_or(&normalized);
    let name = name.strip_suffix("plan").unwrap_or(name);
    let parts: Vec<_> = name.split(separator).filter(|s| !s.is_empty()).collect();
    if parts.contains(&"api") || parts.contains(&"apikey") {
        return None;
    }
    // 沿用 Cockpit Tools 的套餐优先级，避免把 self_serve_business_prolite 显示为个人 Pro。
    for (part, badge) in [
        ("enterprise", "ENTERPRISE"),
        ("business", "BUSINESS"),
        ("team", "TEAM"),
        ("edu", "EDU"),
        ("go", "GO"),
        ("plus", "PLUS"),
    ] {
        if parts.contains(&part) {
            return Some(badge);
        }
    }
    // Pro 只显示可确认的档位，未知档位保留上一次可靠结果。
    Some(match parts.as_slice() {
        ["free"] => "FREE",
        ["prolite"] | ["pro", "lite" | "5x" | "100"] | ["codex", "pro", "5x"] => "PRO 100",
        ["pro"] | ["pro", "20x" | "200"] | ["codex", "pro", "20x"] => "PRO 200",
        ["promax"] | ["pro", "max" | "500"] => "PRO 500",
        _ => return None,
    })
}

/// GPT 管理页只显示明确档位，不能把普通 Pro 当作特定价格的订阅。
pub fn explicit_plan(raw: &str) -> Option<&'static str> {
    let label = subscription_label(raw)?;
    if label == "PRO 200" && !raw.contains("200") && !raw.to_ascii_lowercase().contains("20x") {
        return Some("PRO");
    }
    Some(label)
}

fn label(row: &Summary, now: i64) -> Option<&'static str> {
    let plan = subscription_label(row.plan_type.as_deref()?)?;
    if plan == "FREE" {
        return Some(plan);
    }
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

// 同一个账号可能同时出现在房卡柜和档案库。缺失邮箱允许精确 ID 匹配，冲突则不能猜测。
enum CardEmail<'a> {
    Missing,
    Known(Cow<'a, str>),
    Conflict,
}

impl<'a> CardEmail<'a> {
    fn record(&mut self, email: Cow<'a, str>) {
        match self {
            Self::Missing => *self = Self::Known(email),
            Self::Known(previous) if *previous != email => *self = Self::Conflict,
            _ => {}
        }
    }
}

impl PlanIndex {
    pub fn load() -> Option<Self> {
        let rows = read_index(&root()?)?;
        Some(Self::new(rows, chrono::Utc::now().timestamp()))
    }

    // 同步间隔内只保留匹配所需的字段。卡片切换和托盘恢复复用同一份索引。
    fn new(rows: Vec<Summary>, read_at: i64) -> Self {
        let mut rows: Vec<_> = rows
            .into_iter()
            .map(|row| IndexedPlan {
                badge: label(&row, read_at),
                email: email_key(&row.email).map(Box::from),
                id: row.id.into_boxed_str(),
            })
            .collect();
        rows.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        // 重复 ID 不能确认归属，但仍需参与邮箱判重，不能让同名记录绕过检查。
        for i in 1..rows.len() {
            if rows[i - 1].id == rows[i].id {
                rows[i - 1].badge = None;
                rows[i].badge = None;
            }
        }
        let mut by_email: Vec<_> = (0..rows.len())
            .filter(|&i| rows[i].email.is_some())
            .collect();
        by_email.sort_unstable_by_key(|&i| rows[i].email.as_deref());
        Self {
            rows,
            by_email,
            read_at,
        }
    }

    fn unique_email(&self, email: &str) -> Option<&IndexedPlan> {
        let key = |&i: &usize| self.rows[i].email.as_deref();
        let pos = self.by_email.partition_point(|i| key(i) < Some(email));
        let row = &self.rows[*self.by_email.get(pos)?];
        if row.email.as_deref() != Some(email)
            || self.by_email.get(pos + 1).and_then(key) == Some(email)
        {
            return None;
        }
        Some(row)
    }

    /// 精确 ID 优先。邮箱只在索引和两页卡片中均唯一时用于匹配。
    pub fn badges(&self, cards: &[CardIdentity]) -> HashMap<String, &'static str> {
        if self.rows.is_empty() {
            return HashMap::new();
        }
        let mut owners = HashMap::with_capacity(cards.len());
        let mut emails = HashMap::with_capacity(cards.len());
        for card in cards {
            let key = card.account_key.as_str();
            if key.trim().is_empty() {
                continue;
            }
            let known = emails.entry(key).or_insert(CardEmail::Missing);
            if let Some(email) = email_key(&card.email) {
                let owner = owners.entry(email.clone()).or_insert(Some(key));
                if *owner != Some(key) {
                    *owner = None;
                }
                known.record(email);
            }
        }
        let mut result = HashMap::with_capacity(emails.len().min(self.rows.len()));
        for (&key, known) in &emails {
            let row = match self.rows.binary_search_by(|r| r.id.as_ref().cmp(key)) {
                Ok(i) => {
                    let row = &self.rows[i];
                    match (known, row.email.as_deref()) {
                        (CardEmail::Conflict, Some(_)) => continue,
                        (CardEmail::Known(email), Some(source)) if email != source => continue,
                        _ => row,
                    }
                }
                Err(_) => {
                    let CardEmail::Known(email) = known else {
                        continue;
                    };
                    if owners.get(email) != Some(&Some(key)) {
                        continue;
                    }
                    let Some(candidate) = self.unique_email(email) else {
                        continue;
                    };
                    if candidate.id.trim().is_empty() || emails.contains_key(candidate.id.as_ref())
                    {
                        continue;
                    }
                    candidate
                }
            };
            if let Some(name) = row.badge {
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
    fn explicit_gpt_plans_do_not_invent_a_price() {
        assert_eq!(explicit_plan("pro"), Some("PRO"));
        assert_eq!(explicit_plan("pro_200"), Some("PRO 200"));
        assert_eq!(explicit_plan("unrecognized"), None);
    }

    #[test]
    fn cockpit_composite_plans_prefer_workspace_over_personal_tier() {
        for (raw, shown) in [
            ("self_serve_business_prolite", "BUSINESS"),
            ("Self-Serve-Business-Pro", "BUSINESS"),
            ("team_business_pro", "BUSINESS"),
            ("enterprise_team_plus", "ENTERPRISE"),
            ("team_prolite", "TEAM"),
            ("chatgpteduplan", "EDU"),
            ("ChatGPT Go Plan", "GO"),
            ("chatgptplusplan", "PLUS"),
            ("chatgpt_pro_lite", "PRO 100"),
            ("chatgptproplan", "PRO 200"),
            ("chatgptpromaxplan", "PRO 500"),
            ("chatgptfreeplan", "FREE"),
        ] {
            assert_eq!(label(&row("A", "", raw), NOW), Some(shown), "{raw}");
        }
        for raw in [
            "api_key_business",
            "unknown",
            "profile",
            "pro-999",
            "google",
        ] {
            assert_eq!(label(&row("A", "", raw), NOW), None, "{raw}");
        }
    }

    #[test]
    fn composite_plans_match_unique_emails_and_honor_expiry() {
        let cards = [
            card("A", "a@example.org"),
            card("B", "b@example.org"),
            card("A", "A@example.org"),
        ];
        let index = |time| {
            let mut a = row("source-a", "a@example.org", "self_serve_business_prolite");
            a.subscription_active_until = Some((NOW + 1).to_string());
            PlanIndex::new(
                vec![a, row("source-b", "b@example.org", "chatgptplusplan")],
                time,
            )
        };
        let badges = index(NOW).badges(&cards);
        assert_eq!(badges.get("A"), Some(&"BUSINESS"));
        assert_eq!(badges.get("B"), Some(&"PLUS"));
        assert_eq!(index(NOW + 1).badges(&cards).get("A"), Some(&"FREE"));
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
        let index = |plan| {
            PlanIndex::new(
                vec![
                    row("source-a", "a@example.org", plan),
                    row("source-b", "b@example.org", "team"),
                ],
                NOW,
            )
        };
        let first = index("plus").badges(&cards);
        assert_eq!(first.len(), 2);
        assert_eq!(first["A"], "PLUS");
        assert_eq!(first["B"], "TEAM");
        let second = index("pro-lite").badges(&cards);
        assert_eq!(second["A"], "PRO 100");
        assert_eq!(second["B"], "TEAM");
    }

    #[test]
    fn ambiguous_email_never_crosses_accounts() {
        let email = "same@example.org";
        let index = PlanIndex::new(vec![row("A", email, "plus"), row("B", email, "team")], NOW);
        let exact = index.badges(&[card("A", email), card("B", email)]);
        assert_eq!(exact["A"], "PLUS");
        assert_eq!(exact["B"], "TEAM");
        assert!(index.badges(&[card("X", email)]).is_empty());
        let index = PlanIndex::new(vec![row("A", email, "plus")], NOW);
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
    fn repeated_source_ids_and_claimed_addresses_never_fall_back_to_another_card() {
        let index = PlanIndex::new(
            vec![
                row("B", "other@example.org", "enterprise"),
                row("A", "third@example.org", "plus"),
                row("A", "one@example.org", "business"),
                row("A", "two@example.org", "free"),
                row("C", "c@example.org", "team"),
            ],
            NOW,
        );
        let cards = [
            card("A", "one@example.org"),
            card("X", "two@example.org"),
            card("Y", "third@example.org"),
            card("B", ""),
            card("Z", "other@example.org"),
            card("E", "C@EXAMPLE.ORG"),
        ];
        for _ in 0..2 {
            let result = index.badges(&cards);
            assert_eq!(result.len(), 2);
            assert_eq!(result["B"], "ENTERPRISE");
            assert_eq!(result["E"], "TEAM");
        }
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

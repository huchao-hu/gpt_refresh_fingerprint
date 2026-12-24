use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use uuid::Uuid;

use crate::domain::paths::GuardPaths;
use crate::infra::storage;

/// 最多扫描最近 14 份 codex-api.log*，确保高命中率且耗时始终 <5ms
const MAX_COCKPIT_LOG_FILES: usize = 14;

/// 只读对齐 Cockpit 健康 installation_id 的判定结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CockpitAlignResult {
    /// 命中健康且未作废、无他号冲突的 Cockpit 专属 ID，可直接对齐复用实现 1 号 1 机
    Aligned {
        installation_id: String,
        source: &'static str,
    },
    /// 命中已在 _retired/ 历史作废库中记录过的降智旧 ID，坚决拦截并回退全新指纹
    RejectedRetired { installation_id: String },
    /// 命中已被本机其他账号占用的 ID，拦截防跨号撞车并回退全新指纹
    RejectedOccupied {
        installation_id: String,
        owner_key: String,
    },
    /// 该账号从未在 Cockpit 跑过测速/直连（无 DirectIdentity 记录），自动回退全新指纹
    NotFound,
}

/// 双通道只读查找目标账号在 Cockpit 中使用的健康 installation_id：
/// - 渠道 A（Cockpit 切号）：优先只读 ~/.codex/.cockpit_codex_auth.json
/// - 渠道 B（Codex App 直登兜底）：只读 ~/.antigravity_cockpit/codex_accounts.sqlite (summaries 表)
/// - 绝对只读，绝不修改任何 Cockpit 文件与数据库
pub fn resolve_aligned_cockpit_installation_id(
    paths: &GuardPaths,
    target_account_key: &str,
    email: &str,
) -> CockpitAlignResult {
    let Some((cockpit_account_id, source)) = resolve_cockpit_account_id(paths, email) else {
        return CockpitAlignResult::NotFound;
    };

    let Some(candidate_id) = find_latest_direct_identity_uuid(paths, &cockpit_account_id) else {
        return CockpitAlignResult::NotFound;
    };

    // 闸门 1：校验合法 UUID 格式并统一小写规范化
    let Ok(parsed_uuid) = Uuid::parse_str(candidate_id.trim()) else {
        return CockpitAlignResult::NotFound;
    };
    let normalized = parsed_uuid.to_string();

    // 闸门 2：拦截曾在 _retired/ 中作废过的降智旧指纹（防止共用 ID 作废后重登被误复用）
    let retired_ids = storage::collect_retired_installation_ids(paths);
    if retired_ids.contains(&normalized) {
        return CockpitAlignResult::RejectedRetired {
            installation_id: normalized,
        };
    }

    // 闸门 3：拦截已被本机其他活跃账号占用的指纹（杜绝跨账号连坐）
    if let Some(owner_key) =
        storage::find_installation_id_conflict(paths, &normalized, target_account_key)
    {
        return CockpitAlignResult::RejectedOccupied {
            installation_id: normalized,
            owner_key,
        };
    }

    CockpitAlignResult::Aligned {
        installation_id: normalized,
        source,
    }
}

/// 解析目标账号对应的 Cockpit account_id（形如 codex_xxxx）
fn resolve_cockpit_account_id(paths: &GuardPaths, email: &str) -> Option<(String, &'static str)> {
    if let Some(id) = read_cockpit_id_from_auth_marker(paths, email) {
        return Some((id, "cockpit_auth_marker"));
    }
    if let Some(id) = read_cockpit_id_from_accounts_db(paths, email) {
        return Some((id, "cockpit_accounts_db"));
    }
    None
}

/// 渠道 A：从 ~/.codex/.cockpit_codex_auth.json 读取（严格校验邮箱一致，避免串用旧切号标记）
fn read_cockpit_id_from_auth_marker(paths: &GuardPaths, email: &str) -> Option<String> {
    let raw = fs::read_to_string(paths.cockpit_auth_marker()).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;

    let marker_email = val
        .get("credential_email")
        .or_else(|| val.get("email"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();

    // 若当前已知登录邮箱，则严格要求与 marker 邮箱一致，防止 Codex 直登其他号时误读旧 marker
    let target_email = email.trim();
    if !target_email.is_empty()
        && !marker_email.is_empty()
        && !marker_email.eq_ignore_ascii_case(target_email)
    {
        return None;
    }

    val.get("credential_account_id")
        .or_else(|| val.get("account_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 渠道 B：以纯只读 SQLite 模式查询 ~/.antigravity_cockpit/codex_accounts.sqlite 的 summaries 表
fn read_cockpit_id_from_accounts_db(paths: &GuardPaths, email: &str) -> Option<String> {
    let target_email = email.trim();
    if target_email.is_empty() {
        return None;
    }
    let db_path = paths.cockpit_accounts_db();
    if !db_path.is_file() {
        return None;
    }
    let conn = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(1200));
    conn.query_row(
        "SELECT account_id FROM summaries WHERE lower(email) = lower(?1) ORDER BY last_used DESC LIMIT 1",
        [target_email],
        |row| row.get::<_, String>(0),
    )
    .ok()
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty())
}

/// 倒序扫描最近若干份 codex-api.log*，提取目标 Cockpit account_id 最新一次 DirectIdentity 分配的 installation_id
fn find_latest_direct_identity_uuid(
    paths: &GuardPaths,
    cockpit_account_id: &str,
) -> Option<String> {
    let logs_dir = paths.cockpit_logs_dir();
    let entries = fs::read_dir(&logs_dir).ok()?;

    let mut log_files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|name| name.starts_with("codex-api.log"))
                    .unwrap_or(false)
        })
        .collect();

    // 按文件名倒序（codex-api.log.2026-12-24 优先于旧日期）
    log_files.sort_by(|a, b| b.file_name().cmp(&a.file_name()));

    let account_token = format!("account_id={cockpit_account_id}");
    for path in log_files.into_iter().take(MAX_COCKPIT_LOG_FILES) {
        if let Some(found) = scan_single_log_for_latest_id(&path, &account_token) {
            return Some(found);
        }
    }
    None
}

/// 单日志流式扫描（零全文件加载内存峰值），返回该文件中匹配目标账号的最后一条 installation_id
fn scan_single_log_for_latest_id(path: &PathBuf, account_token: &str) -> Option<String> {
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);
    let mut latest: Option<String> = None;

    for line in reader.lines().map_while(Result::ok) {
        if !line.contains("[DirectIdentity]") || !line.contains(account_token) {
            continue;
        }
        if let Some(uuid) = extract_installation_id_from_line(&line, account_token) {
            latest = Some(uuid);
        }
    }
    latest
}

/// 严格按空白边界校验 account_id 并提取 installation_id 字段
fn extract_installation_id_from_line(line: &str, account_token: &str) -> Option<String> {
    let mut matched_account = false;
    let mut found_install_id = None;

    for token in line.split_whitespace() {
        if token == account_token {
            matched_account = true;
        } else if let Some(val) = token.strip_prefix("installation_id=") {
            found_install_id = Some(val.trim_matches(|c| c == ',' || c == ';' || c == '"'));
        }
    }

    if matched_account {
        found_install_id
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    } else {
        None
    }
}

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use chrono::Local;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use uuid::Uuid;

use crate::domain::identity::{extract_auth_identity, mask_email_hint, AuthReadResult};
use crate::domain::paths::GuardPaths;
use crate::domain::state::SlotOwner;

/// .codex-global-state 中需要清理的精确键集合（覆盖 Codex 26.1218+ 跨号远控/移动端标记）
const GLOBAL_STATE_EXACT_KEYS: &[&str] = &[
    "electron-local-remote-control-installation-id",
    "electron-local-remote-control-environment-id",
    "client-session-checkpoint",
    "environment-catalog-cache-v1",
    "environment-catalog-cache-v2",
    "electron-renderer-content-owner",
    "codex-mobile-has-connected-device",
    "electron-remote-control-catalog-ready",
    "electron-remote-control-config-migration-completed",
];

/// .codex-global-state 中需要清理的跨账号键前缀集合
const GLOBAL_STATE_KEY_PREFIXES: &[&str] = &[
    "electron-account-remote-preference:",
    "electron-owner-atoms:",
    "electron-owner-value:",
];

/// ~/.codex/sqlite/codex.db 中仅清理跨账号云端同步与活跃轮次残留的 SQL 列表（绝不动本地会话目录）
const CODEX_SQLITE_CLEANUP_SQLS: &[&str] = &[
    "DELETE FROM active_chat_turns",
    "DELETE FROM local_thread_catalog_hosts WHERE host_id LIKE 'chatgpt:%'",
    "DELETE FROM local_thread_catalog_sync_state WHERE host_id LIKE 'chatgpt:%'",
    "DELETE FROM local_thread_catalog_history_coverage WHERE host_id LIKE 'chatgpt:%'",
    "DELETE FROM local_thread_catalog_scan_checkpoints WHERE host_id LIKE 'chatgpt:%'",
    "DELETE FROM local_thread_catalog_scan_entries WHERE host_id LIKE 'chatgpt:%'",
];

/// 判断 global-state 键是否属于跨账号共享残留键
fn is_cross_account_global_state_key(key: &str) -> bool {
    GLOBAL_STATE_EXACT_KEYS.contains(&key)
        || GLOBAL_STATE_KEY_PREFIXES
            .iter()
            .any(|prefix| key.starts_with(prefix))
}

/// ~/.codex/cache 下按账号哈希沉淀的缓存子目录
const ACCOUNT_HASH_CACHE_DIRS: &[&str] = &[
    "codex_apps_server_info",
    "codex_apps_tools",
    "codex_app_directory",
    "remote_plugin_catalog",
];

/// 存储层统一错误类型
#[derive(Debug, Error)]
pub enum StorageError {
    #[error("IO 操作失败: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON 序列化/反序列化失败: {0}")]
    Json(#[from] serde_json::Error),
    #[error("SQLite 操作失败: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("业务操作失败: {0}")]
    Business(String),
}

pub type StorageResult<T> = Result<T, StorageError>;

/// 归档目录中的 profile_meta.json 结构（与现有 Python 脚本 100% 兼容）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProfileMeta {
    #[serde(default)]
    pub account_key: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub masked_email: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub archived_at: Option<String>,
    #[serde(default)]
    pub retired_at: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub installation_id: Option<String>,
    #[serde(default)]
    pub statsig_stable_id: Option<String>,
}

/// 当前活跃槽位元数据（.active_fingerprint_meta.json）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ActiveMeta {
    #[serde(default)]
    pub account_key: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub masked_email: String,
    #[serde(default)]
    pub updated_at: String,
}

/// 前端展示的账号房卡卡片 DTO（在线或已归档）
#[derive(Debug, Clone, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountCardDto {
    pub account_key: String,
    pub email: String,
    pub masked_email: String,
    pub is_online: bool,
    pub installation_id: String,
    pub statsig_stable_id: String,
    pub archived_at: String,
}

/// 前端展示的已作废降智指纹 DTO（_retired 目录）
#[derive(Debug, Clone, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetiredCardDto {
    pub folder_name: String,
    pub account_key: String,
    pub email: String,
    pub masked_email: String,
    pub installation_id: String,
    pub retired_at: String,
    pub reason: String,
}

/// 环境健康自检条目 DTO
#[derive(Debug, Clone, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvCheckItem {
    pub id: String,
    pub title: String,
    pub status: String, // "ok" | "warn"
    pub detail: String,
    pub fixable: bool,
}

/// 最近一次确认的账号切换，只用于房卡柜排序。重复快照携带同一个标识。
#[derive(Debug, Clone, Hash, Serialize, Deserialize, PartialEq, Eq)]
pub struct AccountTransition {
    pub id: String,
    pub previous: String,
    pub current: String,
}

/// 仪表盘全量实时快照 DTO
#[derive(Debug, Clone, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSnapshot {
    pub app_version: String,
    pub watcher_running: bool,
    pub singleton_conflict: bool,
    pub legacy_python_pid: Option<u32>,
    pub codex_running: bool,
    pub active_slot: String,
    pub observed_auth: String,
    pub current_email: String,
    pub current_masked_email: String,
    pub current_installation_id: String,
    pub current_statsig_id: String,
    pub accounts: Vec<AccountCardDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_transition: Option<AccountTransition>,
    pub retired: Vec<RetiredCardDto>,
    pub env_checks: Vec<EnvCheckItem>,
    pub recent_logs: Vec<String>,
    pub switch_summary: super::logger::SwitchSummary,
    pub codex_dir_display: String,
}

/// 读取当前槽位归属标记
pub fn read_slot_owner(paths: &GuardPaths) -> SlotOwner {
    match fs::read_to_string(paths.active_account_file()) {
        Ok(val) => SlotOwner::from_marker(&val),
        Err(_) => SlotOwner::FreshPending,
    }
}

/// 原子更新当前槽位归属标记
pub fn write_slot_owner(paths: &GuardPaths, owner: &SlotOwner) -> StorageResult<()> {
    fs::create_dir_all(paths.profile_data())?;
    let target = paths.active_account_file();
    let tmp = paths.profile_data().join(".active_fingerprint_account.tmp");
    fs::write(&tmp, owner.as_marker().as_bytes())?;
    fs::rename(&tmp, &target)?;
    Ok(())
}

/// 读取当前活跃槽位本机元数据
pub fn read_active_meta(paths: &GuardPaths) -> ActiveMeta {
    fs::read_to_string(paths.active_meta_file())
        .ok()
        .and_then(|s| serde_json::from_str::<ActiveMeta>(&s).ok())
        .unwrap_or_default()
}

/// 原子写入当前活跃槽位本机元数据
pub fn write_active_meta(paths: &GuardPaths, account_key: &str, email: &str) -> StorageResult<()> {
    fs::create_dir_all(paths.profile_data())?;
    let payload = ActiveMeta {
        account_key: account_key.to_string(),
        email: email.to_string(),
        masked_email: mask_email_hint(email),
        updated_at: Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
    };
    let tmp = paths
        .profile_data()
        .join(".active_fingerprint_meta.json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(&payload)?)?;
    fs::rename(&tmp, paths.active_meta_file())?;
    Ok(())
}

/// 清理当前活跃槽位元数据
pub fn clear_active_meta(paths: &GuardPaths) {
    let _ = fs::remove_file(paths.active_meta_file());
}

/// 精准获取当前在线账号邮箱（优先实时读 auth.json，严格校验 account_key 一致，绝不串显旧邮箱）
pub fn resolve_current_online_email(paths: &GuardPaths, active_key: &str) -> (String, String) {
    if let AuthReadResult::LoggedIn(identity) = extract_auth_identity(&paths.auth_file()) {
        if identity.account_key == active_key && !identity.email.is_empty() {
            return (identity.email, identity.masked_email);
        }
    }
    let meta = read_active_meta(paths);
    if meta.account_key == active_key {
        let email = if !meta.email.is_empty() {
            meta.email
        } else {
            meta.masked_email.clone()
        };
        let masked = if !meta.masked_email.is_empty() {
            meta.masked_email
        } else {
            mask_email_hint(&email)
        };
        return (email, masked);
    }
    (String::new(), String::new())
}

/// 读取当前生效的 installation_id
pub fn read_installation_id(paths: &GuardPaths) -> String {
    fs::read_to_string(paths.installation_id_file())
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "<missing>".to_string())
}

/// 读取指定 web/Codex 目录下的 statsig-stable-id
pub fn read_statsig_stable_id(web_dir: &Path) -> String {
    let statsig_path = web_dir.join("statsig-state.json");
    let Ok(raw) = fs::read_to_string(statsig_path) else {
        return "<pending-init>".to_string();
    };
    serde_json::from_str::<Value>(&raw)
        .ok()
        .and_then(|v| {
            v.get("statsig-stable-id")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| "<unknown>".to_string())
}

/// 递归复制目录（跨卷移动时的安全回退）
fn copy_dir_recursive(src: &Path, dst: &Path) -> StorageResult<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let dst_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &dst_path)?;
        } else {
            fs::copy(entry.path(), dst_path)?;
        }
    }
    Ok(())
}

/// 带重试与跨卷回退的安全目录移动（兼容 Windows 短暂句柄占用）
pub fn safe_move_dir(src: &Path, dst: &Path) -> StorageResult<()> {
    if !src.exists() {
        return Ok(());
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    if dst.exists() {
        let _ = fs::remove_dir_all(dst);
    }
    for _ in 0..5 {
        if fs::rename(src, dst).is_ok() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(350));
    }
    copy_dir_recursive(src, dst)?;
    let _ = fs::remove_dir_all(src);
    Ok(())
}

/// 判断目录名是否为内部作废目录或历史备份目录（屏蔽 _retired、_prev_* 及旧版脚本残留的 *_prev_*）
fn is_internal_or_backup_profile_dir(name: &str) -> bool {
    name.starts_with('_') || name.contains("_prev_")
}

/// 检查目标账号是否已存在归档专属指纹（正常账号永不过期）
pub fn has_saved_profile(paths: &GuardPaths, account_key: &str) -> bool {
    if account_key.is_empty() || is_internal_or_backup_profile_dir(account_key) {
        return false;
    }
    paths
        .profiles_root()
        .join(account_key)
        .join("installation_id")
        .exists()
}

/// 列出全部活跃归档账号键（自动过滤 _retired 与 *_prev_* 历史备份目录）
pub fn list_archived_profile_keys(paths: &GuardPaths) -> Vec<String> {
    let root = paths.profiles_root();
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut keys: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if is_internal_or_backup_profile_dir(&name) {
                return None;
            }
            let p = e.path();
            if p.is_dir() && p.join("installation_id").exists() {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    keys.sort();
    keys
}

/// 清理跨账号共享状态（绝对不动 threads / projects / sessions / memories / local_thread_catalog 等用户数据）
pub fn clean_shared_cross_account_state(paths: &GuardPaths) {
    // 1. 清理 .codex-global-state.sqlite（覆盖 scope='electron-owner-atoms:*' 与 scope='global' 下全部历史账号键）
    let gs_db = paths.global_state_db();
    if gs_db.exists() {
        for _ in 0..3 {
            if let Ok(conn) = Connection::open(&gs_db) {
                let _ = conn.busy_timeout(Duration::from_secs(5));
                let _ = conn.execute(
                    "DELETE FROM settings
                     WHERE scope LIKE 'electron-owner-atoms:%'
                        OR key IN (
                             'electron-local-remote-control-installation-id',
                             'electron-local-remote-control-environment-id',
                             'client-session-checkpoint',
                             'environment-catalog-cache-v1',
                             'environment-catalog-cache-v2',
                             'electron-renderer-content-owner',
                             'codex-mobile-has-connected-device',
                             'electron-remote-control-catalog-ready',
                             'electron-remote-control-config-migration-completed'
                           )
                        OR key LIKE 'electron-account-remote-preference:%'
                        OR key LIKE 'electron-owner-atoms:%'
                        OR key LIKE 'electron-owner-value:%'",
                    [],
                );
                break;
            }
            thread::sleep(Duration::from_millis(300));
        }
    }

    // 2. 清理 .codex-global-state.json（同步清理 electron-owner-value:* 与 electron-renderer-content-owner）
    let gs_json = paths.global_state_json();
    if gs_json.exists() {
        if let Ok(raw) = fs::read_to_string(&gs_json) {
            if let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(&raw) {
                map.retain(|k, _| !is_cross_account_global_state_key(k));
                if let Ok(pretty) = serde_json::to_string_pretty(&Value::Object(map)) {
                    let _ = fs::write(&gs_json, pretty);
                }
            }
        }
    }

    // 3. 仅清理 state_5.sqlite 的 remote_control_enrollments 表
    let state_db = paths.state_db();
    if state_db.exists() {
        for _ in 0..3 {
            if let Ok(conn) = Connection::open(&state_db) {
                let _ = conn.busy_timeout(Duration::from_secs(5));
                let _ = conn.execute("DELETE FROM remote_control_enrollments", []);
                break;
            }
            thread::sleep(Duration::from_millis(300));
        }
    }

    // 4. 清理 sqlite/codex.db 中的跨账号 active_chat_turns 与 chatgpt:* 同步宿主残留（保留 local 本地会话目录）
    let codex_db = paths.codex_sqlite_db();
    if codex_db.exists() {
        for _ in 0..3 {
            if let Ok(conn) = Connection::open(&codex_db) {
                let _ = conn.busy_timeout(Duration::from_secs(5));
                for sql in CODEX_SQLITE_CLEANUP_SQLS {
                    let _ = conn.execute(sql, []);
                }
                break;
            }
            thread::sleep(Duration::from_millis(300));
        }
    }

    // 5. 清理多账号哈希缓存子目录
    for sub in ACCOUNT_HASH_CACHE_DIRS {
        let sub_path = paths.cache_dir().join(sub);
        if sub_path.is_dir() {
            let _ = fs::remove_dir_all(sub_path);
        }
    }
}

/// 归档当前活跃账号专属指纹至 account_profiles/<account_key>/
pub fn archive_active_profile(paths: &GuardPaths, account_key: &str) -> StorageResult<ProfileMeta> {
    let profile_dir = paths.profiles_root().join(account_key);
    fs::create_dir_all(&profile_dir)?;

    if paths.installation_id_file().exists() {
        fs::copy(
            paths.installation_id_file(),
            profile_dir.join("installation_id"),
        )?;
    }
    if paths.models_cache_file().exists() {
        fs::copy(
            paths.models_cache_file(),
            profile_dir.join("models_cache.json"),
        )?;
    }

    let web_dst = profile_dir.join("web_Codex");
    if paths.roaming_web_dir.exists() {
        safe_move_dir(&paths.roaming_web_dir, &web_dst)?;
    }

    let meta_path = profile_dir.join("profile_meta.json");
    let mut meta = fs::read_to_string(&meta_path)
        .ok()
        .and_then(|s| serde_json::from_str::<ProfileMeta>(&s).ok())
        .unwrap_or_default();

    let (email, masked) = resolve_current_online_email(paths, account_key);
    if !email.is_empty() {
        meta.email = Some(email);
        meta.masked_email = Some(masked);
    }

    let now_iso = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
    if meta.created_at.is_none() {
        meta.created_at = Some(now_iso.clone());
    }
    meta.account_key = Some(account_key.to_string());
    meta.archived_at = Some(now_iso);
    meta.installation_id = Some(read_installation_id(paths));
    meta.statsig_stable_id = Some(read_statsig_stable_id(&web_dst));

    fs::write(&meta_path, serde_json::to_string_pretty(&meta)?)?;
    Ok(meta)
}

/// 使用指定 installation_id 初始化一套干净独立的设备/Statsig/浏览器环境
pub fn initialize_fingerprint_with_id(
    paths: &GuardPaths,
    installation_id: &str,
) -> StorageResult<String> {
    fs::create_dir_all(&paths.codex_dir)?;
    let normalized = installation_id.trim().to_string();
    fs::write(paths.installation_id_file(), normalized.as_bytes())?;

    if paths.roaming_web_dir.exists() {
        let _ = fs::remove_dir_all(&paths.roaming_web_dir);
    }
    if paths.models_cache_file().exists() {
        let _ = fs::remove_file(paths.models_cache_file());
    }
    clean_shared_cross_account_state(paths);
    Ok(normalized)
}

/// 初始化一套 100% 全新独立的设备/Statsig/浏览器指纹
pub fn initialize_fresh_fingerprint(paths: &GuardPaths) -> StorageResult<String> {
    let new_uuid = Uuid::new_v4().to_string();
    initialize_fingerprint_with_id(paths, &new_uuid)
}

/// 收集 _retired/ 历史作废目录中曾被作废的全部 installation_id（统一小写，用于防误复用拦截）
pub fn collect_retired_installation_ids(paths: &GuardPaths) -> HashSet<String> {
    let mut ids = HashSet::new();
    let Ok(entries) = fs::read_dir(paths.retired_root()) else {
        return ids;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(dir.join("installation_id")) {
            let trimmed = raw.trim().to_ascii_lowercase();
            if !trimmed.is_empty() {
                ids.insert(trimmed);
            }
        }
        if let Some(meta_id) = fs::read_to_string(dir.join("profile_meta.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<ProfileMeta>(&s).ok())
            .and_then(|m| m.installation_id)
        {
            let trimmed = meta_id.trim().to_ascii_lowercase();
            if !trimmed.is_empty() && !trimmed.starts_with('<') {
                ids.insert(trimmed);
            }
        }
    }
    ids
}

/// 检查候选 installation_id 是否已被本机其他活跃账号（在线或已归档）占用，若冲突则返回占用者 account_key
pub fn find_installation_id_conflict(
    paths: &GuardPaths,
    candidate_id: &str,
    self_account_key: &str,
) -> Option<String> {
    let target = candidate_id.trim();
    if target.is_empty() {
        return None;
    }

    if let SlotOwner::Account(active_key) = read_slot_owner(paths) {
        if active_key != self_account_key
            && read_installation_id(paths).eq_ignore_ascii_case(target)
        {
            return Some(active_key);
        }
    }

    for key in list_archived_profile_keys(paths) {
        if key == self_account_key {
            continue;
        }
        let dir = paths.profiles_root().join(&key);
        let saved = fs::read_to_string(dir.join("installation_id"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if saved
            .as_deref()
            .map(|s| s.eq_ignore_ascii_case(target))
            .unwrap_or(false)
        {
            return Some(key);
        }
    }
    None
}

/// 原子还原老账号自己的专属指纹（稳定老设备、零跨号污染）
pub fn restore_account_profile(paths: &GuardPaths, account_key: &str) -> StorageResult<String> {
    let profile_dir = paths.profiles_root().join(account_key);
    let saved_install = profile_dir.join("installation_id");
    if !saved_install.exists() {
        return initialize_fresh_fingerprint(paths);
    }

    fs::create_dir_all(&paths.codex_dir)?;
    fs::copy(&saved_install, paths.installation_id_file())?;

    if paths.roaming_web_dir.exists() {
        let _ = fs::remove_dir_all(&paths.roaming_web_dir);
    }
    let saved_web = profile_dir.join("web_Codex");
    if saved_web.exists() {
        safe_move_dir(&saved_web, &paths.roaming_web_dir)?;
    }

    let saved_models = profile_dir.join("models_cache.json");
    if saved_models.exists() {
        let _ = fs::copy(&saved_models, paths.models_cache_file());
    } else if paths.models_cache_file().exists() {
        let _ = fs::remove_file(paths.models_cache_file());
    }

    clean_shared_cross_account_state(paths);
    Ok(read_installation_id(paths))
}

/// 生成防同秒重名冲突的作废归档目标路径
fn build_retired_dir(paths: &GuardPaths, account_key: &str) -> PathBuf {
    let ts = Local::now().format("%Y%m%d_%H%M%S");
    let rand_suffix = &Uuid::new_v4().simple().to_string()[..6];
    paths
        .retired_root()
        .join(format!("{account_key}_{ts}_{rand_suffix}"))
}

/// 定点作废已归档账号的旧指纹（移入 _retired/，零影响其他正常账号）
pub fn retire_archived_profile(
    paths: &GuardPaths,
    account_key: &str,
    reason: &str,
) -> StorageResult<Option<(String, PathBuf)>> {
    let src_dir = paths.profiles_root().join(account_key);
    if !src_dir.is_dir() || is_internal_or_backup_profile_dir(account_key) {
        return Ok(None);
    }
    fs::create_dir_all(paths.retired_root())?;
    let dst_dir = build_retired_dir(paths, account_key);

    let meta_path = src_dir.join("profile_meta.json");
    let mut meta = fs::read_to_string(&meta_path)
        .ok()
        .and_then(|s| serde_json::from_str::<ProfileMeta>(&s).ok())
        .unwrap_or_default();
    meta.account_key = Some(account_key.to_string());
    meta.retired_at = Some(Local::now().format("%Y-%m-%dT%H:%M:%S").to_string());
    meta.reason = Some(reason.to_string());
    let _ = fs::write(&meta_path, serde_json::to_string_pretty(&meta)?);

    let old_id = meta
        .installation_id
        .unwrap_or_else(|| "<unknown>".to_string());
    safe_move_dir(&src_dir, &dst_dir)?;
    Ok(Some((old_id, dst_dir)))
}

/// 将当前在线降智账号的旧指纹直接移入 _retired/ 并清空登录态与重置空白新指纹
pub fn retire_online_snapshot(
    paths: &GuardPaths,
    active_key: &str,
    reason: &str,
) -> StorageResult<(String, String, PathBuf)> {
    fs::create_dir_all(paths.retired_root())?;
    let retired_dir = build_retired_dir(paths, active_key);
    fs::create_dir_all(&retired_dir)?;

    let old_id = read_installation_id(paths);
    let (email, masked) = resolve_current_online_email(paths, active_key);

    if paths.installation_id_file().exists() {
        let _ = fs::copy(
            paths.installation_id_file(),
            retired_dir.join("installation_id"),
        );
    }
    if paths.models_cache_file().exists() {
        let _ = fs::copy(
            paths.models_cache_file(),
            retired_dir.join("models_cache.json"),
        );
    }
    if paths.roaming_web_dir.exists() {
        safe_move_dir(&paths.roaming_web_dir, &retired_dir.join("web_Codex"))?;
    }

    let meta = ProfileMeta {
        account_key: Some(active_key.to_string()),
        email: (!email.is_empty()).then_some(email),
        masked_email: (!masked.is_empty()).then_some(masked),
        installation_id: Some(old_id.clone()),
        statsig_stable_id: Some(read_statsig_stable_id(&retired_dir.join("web_Codex"))),
        retired_at: Some(Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()),
        reason: Some(reason.to_string()),
        ..Default::default()
    };
    let _ = fs::write(
        retired_dir.join("profile_meta.json"),
        serde_json::to_string_pretty(&meta)?,
    );

    // 若档案库中曾残留同名旧档，一并作废确保房卡柜清空
    if has_saved_profile(paths, active_key) {
        let _ = retire_archived_profile(paths, active_key, &format!("{reason}_dup"));
    }

    let _ = fs::remove_file(paths.auth_file());
    let _ = fs::remove_file(paths.cockpit_auth_marker());
    let new_uuid = initialize_fresh_fingerprint(paths)?;
    write_slot_owner(paths, &SlotOwner::FreshPending)?;
    clear_active_meta(paths);
    Ok((old_id, new_uuid, retired_dir))
}

/// 列出 _retired 目录中的历史作废记录
pub fn list_retired_cards(paths: &GuardPaths) -> Vec<RetiredCardDto> {
    let root = paths.retired_root();
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut cards: Vec<RetiredCardDto> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|entry| {
            let folder_name = entry.file_name().to_string_lossy().to_string();
            let meta = fs::read_to_string(entry.path().join("profile_meta.json"))
                .ok()
                .and_then(|s| serde_json::from_str::<ProfileMeta>(&s).ok())
                .unwrap_or_default();
            let email = meta
                .email
                .clone()
                .or(meta.masked_email.clone())
                .unwrap_or_else(|| "未知邮箱".to_string());
            let masked = meta.masked_email.unwrap_or_else(|| mask_email_hint(&email));
            RetiredCardDto {
                folder_name: folder_name.clone(),
                account_key: meta.account_key.unwrap_or(folder_name),
                email,
                masked_email: masked,
                installation_id: meta
                    .installation_id
                    .unwrap_or_else(|| "<unknown>".to_string()),
                retired_at: meta
                    .retired_at
                    .or(meta.archived_at)
                    .unwrap_or_else(|| "-".to_string()),
                reason: meta.reason.unwrap_or_else(|| "manual_retire".to_string()),
            }
        })
        .collect();
    cards.sort_by(|a, b| b.retired_at.cmp(&a.retired_at));
    cards
}

/// 组装当前全部活跃账号卡片（在线账号排首位 + 已去重的离线归档账号，严格 1 账号 1 卡）
pub fn list_account_cards(paths: &GuardPaths) -> Vec<AccountCardDto> {
    let mut cards = Vec::new();
    let owner = read_slot_owner(paths);
    let active_key_opt = match &owner {
        SlotOwner::Account(key) => Some(key.as_str()),
        SlotOwner::FreshPending | SlotOwner::FreshForced => None,
    };

    if let Some(active_key) = active_key_opt {
        let (mut email, mut masked) = resolve_current_online_email(paths, active_key);
        if email.is_empty() {
            let meta_path = paths
                .profiles_root()
                .join(active_key)
                .join("profile_meta.json");
            if let Some(meta) = fs::read_to_string(meta_path)
                .ok()
                .and_then(|s| serde_json::from_str::<ProfileMeta>(&s).ok())
            {
                email = meta
                    .email
                    .clone()
                    .or(meta.masked_email.clone())
                    .unwrap_or_default();
                masked = meta.masked_email.unwrap_or_else(|| mask_email_hint(&email));
            }
        }
        cards.push(AccountCardDto {
            account_key: active_key.to_string(),
            email: if email.is_empty() {
                "未知邮箱".to_string()
            } else {
                email
            },
            masked_email: if masked.is_empty() {
                "未知邮箱".to_string()
            } else {
                masked
            },
            is_online: true,
            installation_id: read_installation_id(paths),
            statsig_stable_id: read_statsig_stable_id(&paths.roaming_web_dir),
            archived_at: "当前使用中".to_string(),
        });
    }

    for key in list_archived_profile_keys(paths) {
        // 严格按 account_key 去重：当前在线账号只展示首张绿色在线卡，不再重复展示同名归档快照
        if active_key_opt == Some(key.as_str()) {
            continue;
        }
        let dir = paths.profiles_root().join(&key);
        let meta = fs::read_to_string(dir.join("profile_meta.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<ProfileMeta>(&s).ok())
            .unwrap_or_default();
        let email = meta
            .email
            .clone()
            .or(meta.masked_email.clone())
            .unwrap_or_else(|| "未记录邮箱".to_string());
        let masked = meta.masked_email.unwrap_or_else(|| mask_email_hint(&email));
        let inst_id = meta.installation_id.unwrap_or_else(|| {
            fs::read_to_string(dir.join("installation_id"))
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| "<unknown>".to_string())
        });
        let statsig_id = meta
            .statsig_stable_id
            .unwrap_or_else(|| read_statsig_stable_id(&dir.join("web_Codex")));

        cards.push(AccountCardDto {
            account_key: key,
            email,
            masked_email: masked,
            is_online: false,
            installation_id: inst_id,
            statsig_stable_id: statsig_id,
            archived_at: meta.archived_at.unwrap_or_else(|| "-".to_string()),
        });
    }

    cards
}

/// 只读环境健康自检（检测 Cockpit 防抢跑开关、config.toml 废弃项与 remote_control_enrollments）
pub fn inspect_environment(paths: &GuardPaths) -> Vec<EnvCheckItem> {
    let mut items = Vec::new();

    // 1. 检查 Cockpit codex_launch_on_switch 防抢跑开关
    let cockpit_item = match fs::read_to_string(&paths.cockpit_config_file)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    {
        Some(cfg) => {
            let launch_on_switch = cfg
                .get("codex_launch_on_switch")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if launch_on_switch {
                EnvCheckItem {
                    id: "cockpit_switch".to_string(),
                    title: "Cockpit 切号防抢跑开关".to_string(),
                    status: "warn".to_string(),
                    detail:
                        "当前 codex_launch_on_switch=true，切号时会直接拉起原生 Codex 绕过指纹隔离"
                            .to_string(),
                    fixable: true,
                }
            } else {
                EnvCheckItem {
                    id: "cockpit_switch".to_string(),
                    title: "Cockpit 切号防抢跑开关".to_string(),
                    status: "ok".to_string(),
                    detail: "codex_launch_on_switch=false，已由指纹隔离守护接管启动（零竞态）"
                        .to_string(),
                    fixable: false,
                }
            }
        }
        None => EnvCheckItem {
            id: "cockpit_switch".to_string(),
            title: "Cockpit 切号防抢跑开关".to_string(),
            status: "ok".to_string(),
            detail: "未检测到 Cockpit 配置文件（纯原生 Codex App 模式）".to_string(),
            fixable: false,
        },
    };
    items.push(cockpit_item);

    // 2. 检查 config.toml 废弃键
    let cfg_txt = fs::read_to_string(paths.config_toml_file()).unwrap_or_default();
    let has_deprecated =
        cfg_txt.contains("network_access") || cfg_txt.contains("windows_wsl_setup_acknowledged");
    items.push(EnvCheckItem {
        id: "config_toml".to_string(),
        title: "Codex config.toml 配置健康度".to_string(),
        status: if has_deprecated { "warn" } else { "ok" }.to_string(),
        detail: if has_deprecated {
            "检测到已废弃报错项（network_access / windows_wsl_setup_acknowledged）".to_string()
        } else {
            "配置项干净，无已废弃报错字段".to_string()
        },
        fixable: false,
    });

    // 3. 检查 state_5.sqlite 的 remote_control_enrollments 残留
    let rce_count = if paths.state_db().exists() {
        Connection::open_with_flags(paths.state_db(), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .ok()
            .and_then(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM remote_control_enrollments",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .ok()
            })
            .unwrap_or(0)
    } else {
        0
    };
    items.push(EnvCheckItem {
        id: "remote_control".to_string(),
        title: "远程控制多账号注册残留".to_string(),
        status: if rce_count > 1 { "warn" } else { "ok" }.to_string(),
        detail: format!("当前 remote_control_enrollments 记录数：{rce_count}"),
        fixable: false,
    });

    items
}

/// 一键安全关闭 Cockpit config.json 的 codex_launch_on_switch 开关（仅改 1 个字段）
pub fn fix_cockpit_launch_switch(paths: &GuardPaths) -> StorageResult<()> {
    let raw = fs::read_to_string(&paths.cockpit_config_file)
        .map_err(|e| StorageError::Business(format!("读取 Cockpit 配置失败: {e}")))?;
    let mut cfg: Value = serde_json::from_str(&raw)?;
    let obj = cfg
        .as_object_mut()
        .ok_or_else(|| StorageError::Business("Cockpit 配置不是有效 JSON 对象".to_string()))?;
    obj.insert("codex_launch_on_switch".to_string(), Value::Bool(false));

    let tmp = paths.cockpit_config_file.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(&cfg)?)?;
    fs::rename(&tmp, &paths.cockpit_config_file)?;
    Ok(())
}

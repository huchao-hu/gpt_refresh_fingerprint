use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::Local;

use crate::domain::identity::{extract_auth_identity, AuthReadResult, UserIdentity};
use crate::domain::paths::GuardPaths;
use crate::domain::state::{classify_transition, ObservedAuth, SlotOwner, TransitionDecision};
use crate::infra::logger::AuditLogger;
use crate::infra::process::ProcessController;
use crate::infra::storage::{self, DashboardSnapshot};

/// 业务核心引擎：通过泛型注入 ProcessController，保障 100% 离线单元测试与并发安全
pub struct FingerprintGuardEngine<P: ProcessController> {
    paths: GuardPaths,
    process: P,
    logger: Arc<AuditLogger>,
    /// 串行化所有指纹迁移与作废操作，杜绝后台守护与前端按钮并发竞态
    op_lock: Mutex<()>,
}

impl<P: ProcessController> FingerprintGuardEngine<P> {
    pub fn new(paths: GuardPaths, process: P) -> Self {
        let logger = Arc::new(AuditLogger::new(paths.log_file()));
        Self {
            paths,
            process,
            logger,
            op_lock: Mutex::new(()),
        }
    }

    pub fn paths(&self) -> &GuardPaths {
        &self.paths
    }

    pub fn logger(&self) -> &Arc<AuditLogger> {
        &self.logger
    }

    /// 响应 auth.json 监测到的变化，按强类型状态机执行双通道隔离
    pub fn process_observed_auth(
        &self,
        observed: &AuthReadResult,
    ) -> Result<Option<String>, String> {
        let _guard = self
            .op_lock
            .lock()
            .map_err(|e| format!("获取操作锁失败: {e}"))?;

        let (observed_auth, identity_opt): (ObservedAuth, Option<&UserIdentity>) = match observed {
            AuthReadResult::HalfWrittenRetry => return Ok(None),
            AuthReadResult::SignedOut => (ObservedAuth::SignedOut, None),
            AuthReadResult::LoggedIn(id) => {
                (ObservedAuth::Account(id.account_key.clone()), Some(id))
            }
        };

        let active_owner = storage::read_slot_owner(&self.paths);
        let decision = classify_transition(&active_owner, &observed_auth);

        match decision {
            TransitionDecision::Noop => Ok(None),
            TransitionDecision::ClaimFresh { target } => {
                let email = identity_opt.map(|i| i.email.as_str()).unwrap_or_default();
                self.handle_claim_fresh(&target, email)
            }
            TransitionDecision::ManualLogout { previous } => self.handle_manual_logout(&previous),
            TransitionDecision::SwitchAccount { previous, target } => {
                let email = identity_opt.map(|i| i.email.as_str()).unwrap_or_default();
                self.handle_switch_account(&previous, &target, email)
            }
        }
    }

    /// 空白新指纹认领（同时兼容 App 原生登录无缝认领与 Cockpit 首次切号自动拉起）
    fn handle_claim_fresh(&self, target: &str, email: &str) -> Result<Option<String>, String> {
        if self.process.is_codex_running() {
            // 原生登录页刚完成 OAuth 登录：不打断窗口，直接永久认领当前全新指纹
            if storage::has_saved_profile(&self.paths, target) {
                let old_dir = self.paths.profiles_root().join(target);
                let bak_dir = self.paths.profiles_root().join(format!(
                    "_prev_{target}_{}",
                    Local::now().format("%Y%m%d_%H%M%S")
                ));
                let _ = storage::safe_move_dir(&old_dir, &bak_dir);
            }
            storage::write_slot_owner(&self.paths, &SlotOwner::Account(target.to_string()))
                .map_err(|e| e.to_string())?;
            storage::write_active_meta(&self.paths, target, email).map_err(|e| e.to_string())?;
            let inst_id = storage::read_installation_id(&self.paths);
            self.logger.info(&format!(
                "[原生登录认领] 账号 {target} ({email}) 已无缝绑定全新指纹 (installation_id={inst_id})"
            ));
            return Ok(Some("claim_fresh_live".to_string()));
        }

        // Codex 未运行（Cockpit 首次切号）：老号还原专属档案，新号沿用空白新指纹，随后自动启动
        if storage::has_saved_profile(&self.paths, target) {
            storage::restore_account_profile(&self.paths, target).map_err(|e| e.to_string())?;
        }
        storage::write_slot_owner(&self.paths, &SlotOwner::Account(target.to_string()))
            .map_err(|e| e.to_string())?;
        storage::write_active_meta(&self.paths, target, email).map_err(|e| e.to_string())?;
        let launched = self.process.launch_codex_app()?;
        let inst_id = storage::read_installation_id(&self.paths);
        self.logger.info(&format!(
            "[首次切号启动] 账号 {target} ({email}) 就绪并自动拉起 Codex App (installation_id={inst_id}, path={launched})"
        ));
        Ok(Some("claim_fresh_launch".to_string()))
    }

    /// 通道 B：Codex App 内点击退出登录 -> 关旧进程 -> 归档旧号 -> 初始化空白新指纹 -> 重开干净登录页
    fn handle_manual_logout(&self, previous: &str) -> Result<Option<String>, String> {
        let was_running = self.process.is_codex_running();
        self.process.stop_codex_processes()?;
        let meta =
            storage::archive_active_profile(&self.paths, previous).map_err(|e| e.to_string())?;
        let new_uuid =
            storage::initialize_fresh_fingerprint(&self.paths).map_err(|e| e.to_string())?;
        storage::write_slot_owner(&self.paths, &SlotOwner::FreshPending)
            .map_err(|e| e.to_string())?;
        storage::clear_active_meta(&self.paths);

        if was_running {
            let _ = self.process.launch_codex_app();
        }
        self.logger.info(&format!(
            "[原生退出清洗] 旧号 {previous} ({}) 已归档并重置为 fresh_pending (new_id={new_uuid}, relaunched={was_running})",
            meta.email.as_deref().unwrap_or("未知邮箱")
        ));
        Ok(Some("manual_logout_reset".to_string()))
    }

    /// 通道 A / 兜底：从旧号切换至目标号 -> 停进程 -> 归档旧号 -> 新号初始化 / 老号永久稳定还原 -> 拉起 Codex
    fn handle_switch_account(
        &self,
        previous: &str,
        target: &str,
        email: &str,
    ) -> Result<Option<String>, String> {
        self.process.stop_codex_processes()?;
        let _ =
            storage::archive_active_profile(&self.paths, previous).map_err(|e| e.to_string())?;

        let (target_uuid, mode_tag, action_code) =
            if storage::has_saved_profile(&self.paths, target) {
                let id = storage::restore_account_profile(&self.paths, target)
                    .map_err(|e| e.to_string())?;
                (id, "老号还原", "switch_restore")
            } else {
                let id = storage::initialize_fresh_fingerprint(&self.paths)
                    .map_err(|e| e.to_string())?;
                (id, "新号初始化", "switch_fresh")
            };

        storage::write_slot_owner(&self.paths, &SlotOwner::Account(target.to_string()))
            .map_err(|e| e.to_string())?;
        storage::write_active_meta(&self.paths, target, email).map_err(|e| e.to_string())?;
        let _ = self.process.launch_codex_app()?;
        self.logger.info(&format!(
            "[切号隔离-{mode_tag}] {previous} -> {target} ({email}) (installation_id={target_uuid})"
        ));
        Ok(Some(action_code.to_string()))
    }

    /// 手动强制归档当前号并初始化全新空白指纹，随后启动干净的 Codex 登录页
    pub fn force_fresh_and_launch(&self) -> Result<String, String> {
        let _guard = self
            .op_lock
            .lock()
            .map_err(|e| format!("获取操作锁失败: {e}"))?;
        self.process.stop_codex_processes()?;

        if let SlotOwner::Account(prev) = storage::read_slot_owner(&self.paths) {
            let _ = storage::archive_active_profile(&self.paths, &prev);
        }
        let _ = fs::remove_file(self.paths.auth_file());
        let _ = fs::remove_file(self.paths.cockpit_auth_marker());

        let new_uuid =
            storage::initialize_fresh_fingerprint(&self.paths).map_err(|e| e.to_string())?;
        storage::write_slot_owner(&self.paths, &SlotOwner::FreshPending)
            .map_err(|e| e.to_string())?;
        storage::clear_active_meta(&self.paths);
        let _ = self.process.launch_codex_app()?;

        self.logger.info(&format!(
            "[手动强制新指纹] 已归档原账号并初始化全新空白指纹 ({new_uuid})，已拉起干净登录页"
        ));
        Ok(new_uuid)
    }

    /// 定点作废指定降智账号旧指纹（自动识别该账号当前在线还是已归档，零误伤其他正常账号）
    pub fn retire_account(&self, account_key: &str) -> Result<String, String> {
        let _guard = self
            .op_lock
            .lock()
            .map_err(|e| format!("获取操作锁失败: {e}"))?;
        let key = account_key.trim();
        if key.is_empty() || key.contains("..") || key.contains('\\') || key.contains('/') {
            return Err("非法的账号标识".to_string());
        }

        if let SlotOwner::Account(ref active_key) = storage::read_slot_owner(&self.paths) {
            if active_key == key {
                self.process.stop_codex_processes()?;
                let (old_id, new_uuid, dst) =
                    storage::retire_online_snapshot(&self.paths, key, "manual_retire_online")
                        .map_err(|e| e.to_string())?;
                self.logger.info(&format!(
                    "[定点作废当前在线指纹] account={key} old_id={old_id} -> {} | 新空白指纹={new_uuid}",
                    dst.display()
                ));
                return Ok(format!(
                    "已作废当前在线账号 {key} 的旧指纹，已重置全新空白指纹（{}...），可直接切换其他健康账号。",
                    &new_uuid[..8]
                ));
            }
        }

        match storage::retire_archived_profile(&self.paths, key, "manual_retire_archived")
            .map_err(|e| e.to_string())?
        {
            Some((old_id, dst)) => {
                self.logger.info(&format!(
                    "[定点作废已归档指纹] account={key} old_id={old_id} -> {}",
                    dst.display()
                ));
                Ok(format!(
                    "已作废已归档账号 {key} 的旧指纹（移入 _retired/），下次登录该号时将自动生成全新指纹。"
                ))
            }
            None => Err(format!("未找到账号 {key} 的在线或归档指纹档案")),
        }
    }

    /// 彻底清理 _retired 中的单条历史作废目录
    pub fn delete_retired_folder(&self, folder_name: &str) -> Result<(), String> {
        let _guard = self
            .op_lock
            .lock()
            .map_err(|e| format!("获取操作锁失败: {e}"))?;
        if folder_name.is_empty()
            || folder_name.contains("..")
            || folder_name.contains('\\')
            || folder_name.contains('/')
        {
            return Err("非法的目录名".to_string());
        }
        let target = self.paths.retired_root().join(folder_name);
        if !target.is_dir() {
            return Err("目标作废目录不存在".to_string());
        }
        fs::remove_dir_all(&target).map_err(|e| format!("删除作废目录失败: {e}"))?;
        self.logger.info(&format!(
            "[清理历史作废档案] 已彻底删除 _retired/{folder_name}"
        ));
        Ok(())
    }

    /// 手动启动最新版 Codex App
    pub fn launch_codex_manually(&self) -> Result<String, String> {
        let launched = self.process.launch_codex_app()?;
        self.logger
            .info(&format!("[手动启动] 已拉起最新版 Codex App: {launched}"));
        Ok(launched)
    }

    /// 一键修复 Cockpit 防抢跑开关
    pub fn fix_cockpit_switch(&self) -> Result<(), String> {
        let _guard = self
            .op_lock
            .lock()
            .map_err(|e| format!("获取操作锁失败: {e}"))?;
        storage::fix_cockpit_launch_switch(&self.paths).map_err(|e| e.to_string())?;
        self.logger
            .info("[环境修复] 已将 Cockpit config.json 中的 codex_launch_on_switch 设为 false");
        Ok(())
    }

    /// 在文件管理器中打开指定目录
    pub fn open_directory(&self, dir: &Path) -> Result<(), String> {
        self.process.open_folder(dir)
    }

    /// 生成供前端一次性渲染的仪表盘全量快照
    pub fn build_snapshot(
        &self,
        watcher_running: bool,
        singleton_conflict: bool,
        legacy_python_pid: Option<u32>,
    ) -> DashboardSnapshot {
        let owner = storage::read_slot_owner(&self.paths);
        let observed = extract_auth_identity(&self.paths.auth_file());
        let observed_str = match &observed {
            AuthReadResult::SignedOut => "signed_out".to_string(),
            AuthReadResult::HalfWrittenRetry => "updating...".to_string(),
            AuthReadResult::LoggedIn(id) => id.account_key.clone(),
        };

        let (current_email, current_masked_email) = match &owner {
            SlotOwner::Account(key) => storage::resolve_current_online_email(&self.paths, key),
            SlotOwner::FreshPending => (String::new(), String::new()),
        };

        DashboardSnapshot {
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            watcher_running,
            singleton_conflict,
            legacy_python_pid,
            codex_running: self.process.is_codex_running(),
            active_slot: owner.as_marker().to_string(),
            observed_auth: observed_str,
            current_email,
            current_masked_email,
            current_installation_id: storage::read_installation_id(&self.paths),
            current_statsig_id: storage::read_statsig_stable_id(&self.paths.roaming_web_dir),
            accounts: storage::list_account_cards(&self.paths),
            retired: storage::list_retired_cards(&self.paths),
            env_checks: storage::inspect_environment(&self.paths),
            recent_logs: self.logger.read_recent_lines(80),
            codex_dir_display: self.paths.codex_dir.display().to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    use rusqlite::Connection;
    use tempfile::TempDir;

    use crate::domain::identity::{hash_identity_key, mask_email_hint};
    use crate::infra::singleton::{acquire_named_mutex, SingletonAcquire};

    /// 纯内存 Mock 进程控制器：确保所有单元测试零真实进程操作、绝不干扰本机运行中的任何程序
    #[derive(Default)]
    struct MockProcessController {
        running: AtomicBool,
        stops: AtomicUsize,
        launches: AtomicUsize,
    }

    impl ProcessController for MockProcessController {
        fn is_codex_running(&self) -> bool {
            self.running.load(Ordering::SeqCst)
        }

        fn stop_codex_processes(&self) -> Result<(), String> {
            self.stops.fetch_add(1, Ordering::SeqCst);
            self.running.store(false, Ordering::SeqCst);
            Ok(())
        }

        fn resolve_codex_exe(&self) -> Option<PathBuf> {
            Some(PathBuf::from("mock://ChatGPT.exe"))
        }

        fn launch_codex_app(&self) -> Result<String, String> {
            self.launches.fetch_add(1, Ordering::SeqCst);
            self.running.store(true, Ordering::SeqCst);
            Ok("mock://ChatGPT.exe".to_string())
        }

        fn open_folder(&self, _dir: &Path) -> Result<(), String> {
            Ok(())
        }
    }

    fn make_jwt(user_id: &str, account_id: &str, email: &str) -> String {
        let hdr = URL_SAFE_NO_PAD.encode(r#"{"alg":"none"}"#);
        let payload = serde_json::json!({
            "sub": format!("auth0|{user_id}"),
            "email": email,
            "https://api.openai.com/auth": {
                "chatgpt_user_id": user_id,
                "chatgpt_account_id": account_id
            }
        });
        let pl = URL_SAFE_NO_PAD.encode(payload.to_string().as_bytes());
        format!("{hdr}.{pl}.sig")
    }

    fn write_fake_auth(path: &Path, user_id: &str, account_id: &str, email: &str) {
        let tok = make_jwt(user_id, account_id, email);
        let payload = serde_json::json!({
            "auth_mode": "chatgpt",
            "tokens": {
                "access_token": tok,
                "id_token": tok,
                "account_id": account_id
            }
        });
        fs::write(path, payload.to_string()).unwrap();
    }

    fn build_sandbox() -> (TempDir, GuardPaths) {
        let tmp = TempDir::new().unwrap();
        let codex_dir = tmp.path().join("dot_codex");
        let web_dir = tmp.path().join("roaming_web_Codex");
        let cockpit_cfg = tmp.path().join("cockpit_config.json");
        fs::create_dir_all(&codex_dir).unwrap();
        let paths = GuardPaths::custom(codex_dir, web_dir, cockpit_cfg);
        (tmp, paths)
    }

    #[test]
    fn test_hash_and_mask_compatibility_with_python() {
        // 与 Python 版测试完全同输入，确保账号目录键字节级一致
        assert_eq!(hash_identity_key("user-AAA"), "acct_d0838ae23944");
        assert_eq!(
            mask_email_hint("alice.smith@example.com"),
            "al***h@e***e.com"
        );
        assert_eq!(mask_email_hint("ab@xy.io"), "a***@x***.io");
    }

    #[test]
    fn test_dual_channel_lifecycle_and_30d_normal_persistence() {
        let (_tmp, paths) = build_sandbox();
        // 准备带 threads 与 remote_control_enrollments 的沙箱 SQLite，验证数据零丢失
        {
            let conn = Connection::open(paths.state_db()).unwrap();
            conn.execute("CREATE TABLE threads (id TEXT)", []).unwrap();
            conn.execute("INSERT INTO threads VALUES ('keep-thread-1')", [])
                .unwrap();
            conn.execute("CREATE TABLE remote_control_enrollments (id TEXT)", [])
                .unwrap();
            conn.execute(
                "INSERT INTO remote_control_enrollments VALUES ('stale-rce')",
                [],
            )
            .unwrap();
        }

        let init_uuid = storage::initialize_fresh_fingerprint(&paths).unwrap();
        storage::write_slot_owner(&paths, &SlotOwner::FreshPending).unwrap();

        let engine = FingerprintGuardEngine::new(paths.clone(), MockProcessController::default());

        // 1. 同用户切换不同工作区保持同一隔离键
        write_fake_auth(&paths.auth_file(), "user-AAA", "ws-1", "gooduser@gmail.com");
        let auth_a1 = extract_auth_identity(&paths.auth_file());
        write_fake_auth(&paths.auth_file(), "user-AAA", "ws-2", "gooduser@gmail.com");
        let auth_a2 = extract_auth_identity(&paths.auth_file());
        assert_eq!(auth_a1, auth_a2);

        // 2. 首次 Cockpit 切号（Codex 未运行）-> 认领空白新指纹并拉起 Codex
        let act = engine.process_observed_auth(&auth_a1).unwrap();
        assert_eq!(act.as_deref(), Some("claim_fresh_launch"));
        assert_eq!(storage::read_installation_id(&paths), init_uuid);
        fs::create_dir_all(&paths.roaming_web_dir).unwrap();
        fs::write(
            paths.roaming_web_dir.join("statsig-state.json"),
            r#"{"statsig-stable-id":"statsig-AAA"}"#,
        )
        .unwrap();

        // 3. 通道 A：Cockpit 切到新号 B -> 归档 A，B 获得全新独立指纹
        write_fake_auth(&paths.auth_file(), "user-BBB", "ws-b", "second@icloud.com");
        let auth_b = extract_auth_identity(&paths.auth_file());
        let act = engine.process_observed_auth(&auth_b).unwrap();
        assert_eq!(act.as_deref(), Some("switch_fresh"));
        let uuid_b = storage::read_installation_id(&paths);
        assert_ne!(uuid_b, init_uuid);
        assert!(!paths.roaming_web_dir.exists());

        // 4. 切回老号 A（永不过期）-> 精准还原 A 的 UUID 与 statsig
        write_fake_auth(&paths.auth_file(), "user-AAA", "ws-1", "gooduser@gmail.com");
        let act = engine.process_observed_auth(&auth_a1).unwrap();
        assert_eq!(act.as_deref(), Some("switch_restore"));
        assert_eq!(storage::read_installation_id(&paths), init_uuid);
        assert_eq!(
            storage::read_statsig_stable_id(&paths.roaming_web_dir),
            "statsig-AAA"
        );

        // 5. 通道 B：Codex App 内手动退出 -> 重置全新指纹 -> 登录新号 C 无缝认领且不二次重启
        fs::remove_file(paths.auth_file()).unwrap();
        let act = engine
            .process_observed_auth(&AuthReadResult::SignedOut)
            .unwrap();
        assert_eq!(act.as_deref(), Some("manual_logout_reset"));
        let uuid_c = storage::read_installation_id(&paths);
        assert_ne!(uuid_c, init_uuid);
        assert_ne!(uuid_c, uuid_b);

        let launches_before_c = engine.process.launches.load(Ordering::SeqCst);
        write_fake_auth(&paths.auth_file(), "user-CCC", "ws-c", "third@icloud.com");
        let auth_c = extract_auth_identity(&paths.auth_file());
        let act = engine.process_observed_auth(&auth_c).unwrap();
        assert_eq!(act.as_deref(), Some("claim_fresh_live"));
        assert_eq!(
            engine.process.launches.load(Ordering::SeqCst),
            launches_before_c
        );

        // 6. 验证 state_5.sqlite 的 threads 完整保留且 remote_control_enrollments 为 0
        let conn = Connection::open(paths.state_db()).unwrap();
        let t_cnt: i64 = conn
            .query_row("SELECT COUNT(*) FROM threads", [], |r| r.get(0))
            .unwrap();
        let rce_cnt: i64 = conn
            .query_row("SELECT COUNT(*) FROM remote_control_enrollments", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(t_cnt, 1);
        assert_eq!(rce_cnt, 0);
    }

    #[test]
    fn test_surgical_retire_and_no_stale_email_leak() {
        let (_tmp, paths) = build_sandbox();
        storage::initialize_fresh_fingerprint(&paths).unwrap();
        storage::write_slot_owner(&paths, &SlotOwner::FreshPending).unwrap();

        let engine = FingerprintGuardEngine::new(paths.clone(), MockProcessController::default());

        // 登录健康号 A
        write_fake_auth(&paths.auth_file(), "user-GOOD", "ws-g", "good@icloud.com");
        let auth_g = extract_auth_identity(&paths.auth_file());
        let key_g = hash_identity_key("user-GOOD");
        engine.process_observed_auth(&auth_g).unwrap();
        let uuid_g = storage::read_installation_id(&paths);

        // 切到降智号 X
        write_fake_auth(&paths.auth_file(), "user-BAD", "ws-b", "bad@icloud.com");
        let auth_b = extract_auth_identity(&paths.auth_file());
        let key_b = hash_identity_key("user-BAD");
        engine.process_observed_auth(&auth_b).unwrap();
        let uuid_b = storage::read_installation_id(&paths);

        // 回归验证：即使故意写入旧账号的脏 .active_fingerprint_meta.json，也绝不串显旧邮箱
        storage::write_active_meta(&paths, "acct_stale_other", "stale@wrong.com").unwrap();
        let (live_email, _) = storage::resolve_current_online_email(&paths, &key_b);
        assert_eq!(live_email, "bad@icloud.com");

        // 定点作废【当前在线】降智号 X -> 直接移入 _retired，不污染健康号 A
        engine.retire_account(&key_b).unwrap();
        assert!(!storage::has_saved_profile(&paths, &key_b));
        assert!(storage::has_saved_profile(&paths, &key_g));
        assert_eq!(storage::list_retired_cards(&paths).len(), 1);

        // 模拟 X 冷静后重新登录 -> 必须获得全新 UUID（不再是 uuid_b）
        write_fake_auth(&paths.auth_file(), "user-BAD", "ws-b", "bad@icloud.com");
        engine.process_observed_auth(&auth_b).unwrap();
        let uuid_b_new = storage::read_installation_id(&paths);
        assert_ne!(uuid_b_new, uuid_b);
        assert_ne!(uuid_b_new, uuid_g);

        // 再作废【已归档】账号 G（测试同秒/多次作废不重名）
        engine.retire_account(&key_g).unwrap();
        assert_eq!(storage::list_retired_cards(&paths).len(), 2);
    }

    #[test]
    fn test_isolated_random_named_mutex() {
        // 使用随机测试互斥锁名，绝对不碰线上运行中的 Local\CodexFingerprintGuard_Singleton_V1
        let test_mutex = format!(
            "Local\\CodexFingerprintGuard_UnitTest_{}",
            uuid::Uuid::new_v4().simple()
        );
        let first = acquire_named_mutex(&test_mutex, None);
        assert!(matches!(first, SingletonAcquire::Acquired(_)));

        let second = acquire_named_mutex(&test_mutex, None);
        assert!(matches!(second, SingletonAcquire::AlreadyRunning { .. }));

        drop(first);
        let third = acquire_named_mutex(&test_mutex, None);
        assert!(matches!(third, SingletonAcquire::Acquired(_)));
    }
}

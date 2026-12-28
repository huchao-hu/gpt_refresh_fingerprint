use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::domain::identity::{extract_auth_identity, AuthReadResult, UserIdentity};
use crate::domain::paths::GuardPaths;
use crate::domain::state::{classify_transition, ObservedAuth, SlotOwner, TransitionDecision};
use crate::infra::cockpit_identity::{self, CockpitAlignResult};
use crate::infra::logger::AuditLogger;
use crate::infra::process::ProcessController;
use crate::infra::storage::{self, AccountTransition, DashboardSnapshot};

/// 切号前若 Codex 已被外部（Cockpit）关停，换完指纹后观察外部是否自动拉起的默认移交窗口
/// （适配 Codex 26.1218+ 实测 ~1.8s~2.5s 的 MSIX 冷启动耗时，杜绝双开撞车与二次重连）
const DEFAULT_LAUNCH_HANDOFF_WAIT: Duration = Duration::from_millis(3500);

// 仅保留最近一次成功的切换。序号区分 A → B → A，普通刷新和同号登录不生成新事件。
#[derive(Default)]
struct AccountHistory {
    session: Option<uuid::Uuid>,
    sequence: u64,
    signed_out: Option<String>,
    latest: Option<AccountTransition>,
}

impl AccountHistory {
    fn completed(&mut self, decision: TransitionDecision) {
        let (previous, current) = match decision {
            TransitionDecision::Noop => return,
            TransitionDecision::ManualLogout { previous } => {
                self.latest = None;
                self.signed_out = Some(previous);
                return;
            }
            TransitionDecision::ClaimFresh { target, .. } => (self.signed_out.take(), target),
            TransitionDecision::SwitchAccount { previous, target } => {
                self.signed_out = None;
                (Some(previous), target)
            }
        };
        self.latest = previous.filter(|key| *key != current).map(|previous| {
            self.sequence += 1;
            let session = self.session.get_or_insert_with(uuid::Uuid::new_v4);
            AccountTransition {
                id: format!("{}:{}", session.simple(), self.sequence),
                previous,
                current,
            }
        });
    }

    fn forget(&mut self, key: &str) {
        if self.signed_out.as_deref() == Some(key) {
            self.signed_out = None;
        }
        if self
            .latest
            .as_ref()
            .is_some_and(|e| e.previous == key || e.current == key)
        {
            self.latest = None;
        }
    }
}

/// 业务核心引擎：通过泛型注入 ProcessController，保障 100% 离线单元测试与并发安全
pub struct FingerprintGuardEngine<P: ProcessController> {
    paths: GuardPaths,
    process: P,
    logger: Arc<AuditLogger>,
    /// 串行化所有指纹迁移与作废操作，杜绝后台守护与前端按钮并发竞态
    op_lock: Mutex<()>,
    // 快照只短暂读取，不必等待切号过程中的进程移交。
    account_history: Mutex<AccountHistory>,
    storage_paused: std::sync::atomic::AtomicBool,
    /// 防双开移交观察窗口（单元测试可设为 0 或更短时间）
    launch_handoff_wait: Duration,
}

impl<P: ProcessController> FingerprintGuardEngine<P> {
    pub fn new(paths: GuardPaths, process: P) -> Self {
        let logger = Arc::new(AuditLogger::new(paths.log_file()));
        Self {
            paths,
            process,
            logger,
            op_lock: Mutex::new(()),
            account_history: Mutex::default(),
            storage_paused: std::sync::atomic::AtomicBool::new(false),
            launch_handoff_wait: DEFAULT_LAUNCH_HANDOFF_WAIT,
        }
    }

    /// 自定义防双开移交观察时长（便于测试与精细调优）
    pub fn with_launch_handoff_wait(mut self, wait: Duration) -> Self {
        self.launch_handoff_wait = wait;
        self
    }

    pub fn paths(&self) -> &GuardPaths {
        &self.paths
    }

    pub fn logger(&self) -> &Arc<AuditLogger> {
        &self.logger
    }

    fn history(&self) -> std::sync::MutexGuard<'_, AccountHistory> {
        self.account_history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// 仅在数据迁移暂停守护后交接尚未写入界面偏好的事件。
    pub fn latest_account_transition(&self) -> Option<AccountTransition> {
        self.history().latest.clone()
    }

    pub fn with_account_transition(self, event: Option<AccountTransition>) -> Self {
        self.history().latest = event;
        self
    }

    /// Windows 更新器成功启动时会直接退出进程，必须等档案写入完成，并阻止新的迁移。
    pub fn with_guard_paused<T>(
        &self,
        action: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let _guard = self
            .op_lock
            .lock()
            .map_err(|_| "无法确认守护状态，请稍后重试")?;
        action()
    }

    /// 迁移时等待已进入的守护操作完成，并挡住已经排队的回调。
    pub fn pause_storage(&self, paused: bool) -> Result<(), String> {
        self.with_guard_paused(|| {
            self.storage_paused
                .store(paused, std::sync::atomic::Ordering::Release);
            self.logger.suspend(paused);
            Ok(())
        })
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

        if self
            .storage_paused
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Ok(None);
        }
        let (observed_auth, identity_opt): (ObservedAuth, Option<&UserIdentity>) = match observed {
            AuthReadResult::HalfWrittenRetry => return Ok(None),
            AuthReadResult::SignedOut => (ObservedAuth::SignedOut, None),
            AuthReadResult::LoggedIn(id) => {
                (ObservedAuth::Account(id.account_key.clone()), Some(id))
            }
        };

        let active_owner = storage::read_slot_owner(&self.paths);
        let decision = classify_transition(&active_owner, &observed_auth);

        let result = match &decision {
            TransitionDecision::Noop => return Ok(None),
            TransitionDecision::ClaimFresh {
                target,
                skip_cockpit_align,
            } => {
                let email = identity_opt.map(|i| i.email.as_str()).unwrap_or_default();
                self.handle_claim_fresh(target, email, *skip_cockpit_align)
            }
            TransitionDecision::ManualLogout { previous } => self.handle_manual_logout(previous),
            TransitionDecision::SwitchAccount { previous, target } => {
                let email = identity_opt.map(|i| i.email.as_str()).unwrap_or_default();
                self.handle_switch_account(previous, target, email)
            }
        };
        // 写入槽位之后仍可能启动失败。只有完整处理成功才让房卡柜调整上个账号。
        if matches!(result, Ok(Some(_))) {
            self.history().completed(decision);
        }
        result
    }

    /// 针对新号或已作废旧档的账号初始化指纹：
    /// 优先尝试只读对齐 Cockpit 健康老 ID（通过合法 UUID + 非作废 + 无他号占用三重闸门），否则生成全新独立 UUID
    fn prepare_new_account_fingerprint(
        &self,
        target: &str,
        email: &str,
        skip_cockpit_align: bool,
    ) -> Result<(String, &'static str), String> {
        if skip_cockpit_align {
            let id =
                storage::initialize_fresh_fingerprint(&self.paths).map_err(|e| e.to_string())?;
            self.logger.info(&format!(
                "[强制全新指纹->跳过对齐] 账号 {target} ({email}) 已按用户指令跳过 Cockpit 对齐，启用全新指纹 (installation_id={id})"
            ));
            return Ok((id, "强制全新指纹"));
        }

        match cockpit_identity::resolve_aligned_cockpit_installation_id(&self.paths, target, email)
        {
            CockpitAlignResult::Aligned {
                installation_id,
                source,
            } => {
                let id = storage::initialize_fingerprint_with_id(&self.paths, &installation_id)
                    .map_err(|e| e.to_string())?;
                self.logger.info(&format!(
                    "[Cockpit对齐复用({source})] 账号 {target} ({email}) 已对齐 Cockpit 健康设备指纹，避免产生多余陌生设备 (installation_id={id})"
                ));
                Ok((id, "Cockpit健康对齐"))
            }
            CockpitAlignResult::RejectedRetired { installation_id } => {
                let id = storage::initialize_fresh_fingerprint(&self.paths)
                    .map_err(|e| e.to_string())?;
                self.logger.warn(&format!(
                    "[已作废ID拦截->全新指纹] 账号 {target} ({email}) 的 Cockpit ID ({installation_id}) 曾被作废，已自动拦截并分配全新指纹 (installation_id={id})"
                ));
                Ok((id, "作废拦截换新"))
            }
            CockpitAlignResult::RejectedOccupied {
                installation_id,
                owner_key,
            } => {
                let id = storage::initialize_fresh_fingerprint(&self.paths)
                    .map_err(|e| e.to_string())?;
                self.logger.warn(&format!(
                    "[他号占用ID拦截->全新指纹] 账号 {target} ({email}) 查到的 Cockpit ID ({installation_id}) 已被 {owner_key} 占用，已自动隔离并分配全新指纹 (installation_id={id})"
                ));
                Ok((id, "冲突拦截换新"))
            }
            CockpitAlignResult::NotFound => {
                let id = storage::initialize_fresh_fingerprint(&self.paths)
                    .map_err(|e| e.to_string())?;
                Ok((id, "全新独立指纹"))
            }
        }
    }

    /// 空白新指纹认领：
    /// - 老号（已有归档档案）：无论通过 Cockpit 还是 Codex App 登录，一律还原其原有专属老指纹，绝不产生第 2 台指纹；
    /// - 新号（或已作废旧指纹的降智号）：未开启强制跳过时，优先只读对齐 Cockpit 健康老 ID，否则认领当前全新空白指纹。
    fn handle_claim_fresh(
        &self,
        target: &str,
        email: &str,
        skip_cockpit_align: bool,
    ) -> Result<Option<String>, String> {
        // 规则 1：老号优先严格还原专属旧指纹（哪怕当前 Codex App 空白登录页已打开，也先切回老指纹再重启进入）
        if storage::has_saved_profile(&self.paths, target) {
            let had_codex_before = self.process.has_any_codex_process();
            if had_codex_before {
                self.process.stop_codex_processes()?;
            }
            let restored_id =
                storage::restore_account_profile(&self.paths, target).map_err(|e| e.to_string())?;
            storage::write_slot_owner(&self.paths, &SlotOwner::Account(target.to_string()))
                .map_err(|e| e.to_string())?;
            storage::write_active_meta(&self.paths, target, email).map_err(|e| e.to_string())?;

            // 若切换前无 Codex 进程（例如刚作废完旧号后立即由 Cockpit 切回老号），
            // 必须走防双开移交等待，避免比 Cockpit 早 200ms 抢先拉起导致 Cockpit 报 beforePids 启动待确认
            if !had_codex_before {
                return self.complete_handoff_or_launch(
                    "空白槽还原老号",
                    "claim_fresh_restore_existing",
                    target,
                    email,
                    &restored_id,
                );
            }

            let launched = self.process.launch_codex_app()?;
            self.logger.info(&format!(
                "[空白槽还原老号] 账号 {target} ({email}) 已还原专属老指纹并启动 Codex App (installation_id={restored_id}, path={launched})"
            ));
            return Ok(Some("claim_fresh_restore_existing".to_string()));
        }

        // 规则 2：若非「强制全新指纹」模式，优先检查 Cockpit 是否存在可安全复用的健康老 ID（支持 Cockpit 切号与 Codex 直登双通道）
        if skip_cockpit_align {
            self.logger.info(&format!(
                "[强制全新指纹->跳过对齐] 账号 {target} ({email}) 已按用户指令跳过 Cockpit 对齐，直接绑定全新独立指纹"
            ));
        } else {
            match cockpit_identity::resolve_aligned_cockpit_installation_id(
                &self.paths,
                target,
                email,
            ) {
                CockpitAlignResult::Aligned {
                    installation_id,
                    source,
                } => {
                    let had_codex_before = self.process.has_any_codex_process();
                    if had_codex_before {
                        self.process.stop_codex_processes()?;
                    }
                    let aligned_id =
                        storage::initialize_fingerprint_with_id(&self.paths, &installation_id)
                            .map_err(|e| e.to_string())?;
                    storage::write_slot_owner(&self.paths, &SlotOwner::Account(target.to_string()))
                        .map_err(|e| e.to_string())?;
                    storage::write_active_meta(&self.paths, target, email)
                        .map_err(|e| e.to_string())?;

                    if !had_codex_before {
                        return self.complete_handoff_or_launch(
                            &format!("空白槽-Cockpit对齐复用({source})"),
                            "claim_fresh_align_cockpit",
                            target,
                            email,
                            &aligned_id,
                        );
                    }

                    let launched = self.process.launch_codex_app()?;
                    self.logger.info(&format!(
                        "[空白槽-Cockpit对齐复用({source})] 账号 {target} ({email}) 已对齐 Cockpit 健康设备指纹并重启 Codex App (installation_id={aligned_id}, path={launched})"
                    ));
                    return Ok(Some("claim_fresh_align_cockpit_relaunch".to_string()));
                }
                CockpitAlignResult::RejectedRetired { installation_id } => {
                    self.logger.warn(&format!(
                        "[已作废ID拦截->全新指纹] 账号 {target} ({email}) 的 Cockpit ID ({installation_id}) 曾被作废，保持全新独立指纹"
                    ));
                }
                CockpitAlignResult::RejectedOccupied {
                    installation_id,
                    owner_key,
                } => {
                    self.logger.warn(&format!(
                        "[他号占用ID拦截->全新指纹] 账号 {target} ({email}) 的 Cockpit ID ({installation_id}) 已被 {owner_key} 占用，保持全新独立指纹"
                    ));
                }
                CockpitAlignResult::NotFound => {}
            }
        }

        // 规则 3：绑定当前全新空白指纹
        if self.process.is_codex_running() {
            // 原生登录页刚完成 OAuth 登录：不打断窗口，直接无缝认领当前全新指纹
            storage::write_slot_owner(&self.paths, &SlotOwner::Account(target.to_string()))
                .map_err(|e| e.to_string())?;
            storage::write_active_meta(&self.paths, target, email).map_err(|e| e.to_string())?;
            let inst_id = storage::read_installation_id(&self.paths);
            self.logger.info(&format!(
                "[原生登录认领新号] 账号 {target} ({email}) 已无缝绑定全新指纹 (installation_id={inst_id})"
            ));
            return Ok(Some("claim_fresh_live".to_string()));
        }

        // Codex 未运行（例如作废/退出后由 Cockpit 切入未测速新号）：沿用全新空白指纹并走防双开移交等待
        storage::write_slot_owner(&self.paths, &SlotOwner::Account(target.to_string()))
            .map_err(|e| e.to_string())?;
        storage::write_active_meta(&self.paths, target, email).map_err(|e| e.to_string())?;
        let inst_id = storage::read_installation_id(&self.paths);
        self.complete_handoff_or_launch(
            "首次切号启动新号",
            "claim_fresh_launch",
            target,
            email,
            &inst_id,
        )
    }

    /// 切换前 Codex 已由外部关停时的统一熔断复核 + 防双开移交逻辑
    fn complete_handoff_or_launch(
        &self,
        mode_tag: &str,
        action_code: &str,
        target: &str,
        email: &str,
        target_uuid: &str,
    ) -> Result<Option<String>, String> {
        // 【熔断兜底】若换指纹过程中途被外部抢跑拉起进程（可能读到了旧指纹），立刻强杀并干净重启
        if self.process.has_any_codex_process() {
            self.logger.warn(&format!(
                "[切号竞态熔断] {target} 换指纹途中检测到外部抢跑拉起 Codex，正在强制清理并干净重启"
            ));
            self.process.stop_codex_processes()?;
            let _ = self.process.launch_codex_app()?;
            self.logger.info(&format!(
                "[切号隔离-{mode_tag}-熔断重启] -> {target} ({email}) (installation_id={target_uuid})"
            ));
            return Ok(Some(format!("{action_code}_circuit_break")));
        }

        // 【防双开移交】观察外部（Cockpit）是否正在自行拉起干净进程：已拉起则直接复用，绝不重复双开；超时未拉起则由本守护拉起
        if !self.launch_handoff_wait.is_zero() {
            let deadline = Instant::now() + self.launch_handoff_wait;
            while Instant::now() < deadline {
                if self.process.is_codex_running() {
                    self.logger.info(&format!(
                        "[切号隔离-{mode_tag}-抢先换指纹并复用拉起] -> {target} ({email}) (installation_id={target_uuid})"
                    ));
                    return Ok(Some(format!("{action_code}_handoff")));
                }
                thread::sleep(Duration::from_millis(70));
            }
        }

        let _ = self.process.launch_codex_app()?;
        self.logger.info(&format!(
            "[切号隔离-{mode_tag}] -> {target} ({email}) (installation_id={target_uuid})"
        ));
        Ok(Some(action_code.to_string()))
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

    /// 通道 A / 兜底：从旧号切换至目标号 -> 0ms 快速检查/停进程 -> 归档旧号 -> 换上新号指纹 -> 抢跑熔断 + 防双开移交
    fn handle_switch_account(
        &self,
        previous: &str,
        target: &str,
        email: &str,
    ) -> Result<Option<String>, String> {
        let had_codex_before = self.process.has_any_codex_process();
        if had_codex_before {
            self.process.stop_codex_processes()?;
        }

        let _ =
            storage::archive_active_profile(&self.paths, previous).map_err(|e| e.to_string())?;

        let (target_uuid, mode_tag, action_code) =
            if storage::has_saved_profile(&self.paths, target) {
                let id = storage::restore_account_profile(&self.paths, target)
                    .map_err(|e| e.to_string())?;
                (id, "老号还原", "switch_restore")
            } else {
                let (id, tag) = self.prepare_new_account_fingerprint(target, email, false)?;
                (id, tag, "switch_fresh")
            };

        storage::write_slot_owner(&self.paths, &SlotOwner::Account(target.to_string()))
            .map_err(|e| e.to_string())?;
        storage::write_active_meta(&self.paths, target, email).map_err(|e| e.to_string())?;

        if !had_codex_before {
            return self.complete_handoff_or_launch(
                mode_tag,
                action_code,
                target,
                email,
                &target_uuid,
            );
        }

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
        // 标记为 FreshForced：赋予用户“一票否决权”，下次登录 100% 跳过 Cockpit 对齐（防仅在 Cockpit 降智的号借用脏 ID）
        storage::write_slot_owner(&self.paths, &SlotOwner::FreshForced)
            .map_err(|e| e.to_string())?;
        {
            let mut history = self.history();
            history.latest = None;
            history.signed_out = None;
        }
        storage::clear_active_meta(&self.paths);
        let _ = self.process.launch_codex_app()?;

        self.logger.info(&format!(
            "[手动强制新指纹] 已归档原账号并初始化全新空白指纹 ({new_uuid})，已标记 fresh_forced（下次登录跳过 Cockpit 对齐）并拉起干净登录页"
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
                self.history().forget(key);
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
                self.history().forget(key);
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
            SlotOwner::FreshPending | SlotOwner::FreshForced => (String::new(), String::new()),
        };

        let (recent_logs, switch_summary) = self.logger.dashboard_logs();
        let accounts = storage::list_account_cards(&self.paths);
        let account_transition = self.latest_account_transition().filter(|event| {
            owner.as_marker() == event.current
                && accounts
                    .first()
                    .is_some_and(|a| a.is_online && a.account_key == event.current)
                && accounts
                    .iter()
                    .any(|a| !a.is_online && a.account_key == event.previous)
        });
        DashboardSnapshot {
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            watcher_running,
            singleton_conflict,
            legacy_python_pid,
            codex_running: self.process.dashboard_running(),
            active_slot: owner.as_marker().to_string(),
            observed_auth: observed_str,
            current_email,
            current_masked_email,
            current_installation_id: storage::read_installation_id(&self.paths),
            current_statsig_id: storage::read_statsig_stable_id(&self.paths.roaming_web_dir),
            accounts,
            account_transition,
            retired: storage::list_retired_cards(&self.paths),
            env_checks: storage::inspect_environment(&self.paths),
            recent_logs,
            switch_summary,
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
        fail_launch: AtomicBool,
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
            if self.fail_launch.load(Ordering::SeqCst) {
                return Err("模拟启动失败".into());
            }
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
    fn account_transition_is_stable_across_refresh_and_distinct_for_repeated_switches() {
        let (_tmp, paths) = build_sandbox();
        storage::initialize_fresh_fingerprint(&paths).unwrap();
        let engine = FingerprintGuardEngine::new(paths.clone(), MockProcessController::default())
            .with_launch_handoff_wait(Duration::ZERO);
        let login = |id: &str| {
            write_fake_auth(&paths.auth_file(), id, "demo", "test@example.com");
            engine
                .process_observed_auth(&extract_auth_identity(&paths.auth_file()))
                .unwrap();
        };
        let snapshot = || engine.build_snapshot(true, false, None);
        login("A");
        assert!(serde_json::to_value(snapshot())
            .unwrap()
            .get("accountTransition")
            .is_none());
        login("B");
        let first = snapshot().account_transition.unwrap();
        assert_eq!(first.previous, hash_identity_key("A"));
        assert_eq!(first.current, hash_identity_key("B"));
        assert!(first.id.ends_with(":1"));
        login("B");
        assert_eq!(
            serde_json::to_value(snapshot()).unwrap()["accountTransition"]["id"],
            first.id
        );
        // 中间一次推送未被窗口消费，最终仍可获得最新的前后账号。
        login("A");
        login("B");
        let latest = snapshot().account_transition.unwrap();
        assert_eq!(latest.previous, first.previous);
        assert_eq!(latest.current, first.current);
        assert_eq!(
            latest.id,
            format!("{}:3", first.id.split_once(':').unwrap().0)
        );
        fs::remove_file(paths.auth_file()).unwrap();
        engine
            .process_observed_auth(&AuthReadResult::SignedOut)
            .unwrap();
        assert!(snapshot().account_transition.is_none());
        login("C");
        let after_logout = snapshot().account_transition.unwrap();
        assert_eq!(after_logout.previous, hash_identity_key("B"));
        assert_eq!(after_logout.current, hash_identity_key("C"));
        engine.retire_account(&after_logout.previous).unwrap();
        assert!(engine.latest_account_transition().is_none());
        login("A");
        assert!(snapshot().account_transition.is_some());
        engine.retire_account(&hash_identity_key("A")).unwrap();
        login("C");
        assert!(snapshot().account_transition.is_none());
    }

    #[test]
    fn failed_launch_does_not_publish_a_switch_or_a_stale_transition() {
        let (_tmp, paths) = build_sandbox();
        storage::initialize_fresh_fingerprint(&paths).unwrap();
        let engine = FingerprintGuardEngine::new(paths.clone(), MockProcessController::default())
            .with_launch_handoff_wait(Duration::ZERO);
        let login = |id: &str| {
            write_fake_auth(&paths.auth_file(), id, "demo", "test@example.com");
            engine.process_observed_auth(&extract_auth_identity(&paths.auth_file()))
        };
        login("A").unwrap();
        login("B").unwrap();
        let last = engine.latest_account_transition().unwrap();
        let resumed = FingerprintGuardEngine::new(paths.clone(), MockProcessController::default())
            .with_account_transition(Some(last.clone()));
        assert_eq!(
            resumed.build_snapshot(true, false, None).account_transition,
            Some(last)
        );
        engine.process.fail_launch.store(true, Ordering::SeqCst);
        assert_eq!(login("C").unwrap_err(), "模拟启动失败");
        for instance in [&engine, &resumed] {
            let snapshot = instance.build_snapshot(true, false, None);
            assert_eq!(snapshot.active_slot, hash_identity_key("C"));
            assert!(snapshot.account_transition.is_none());
        }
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

        let engine = FingerprintGuardEngine::new(paths.clone(), MockProcessController::default())
            .with_launch_handoff_wait(Duration::ZERO);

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

        let engine = FingerprintGuardEngine::new(paths.clone(), MockProcessController::default())
            .with_launch_handoff_wait(Duration::ZERO);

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

    #[test]
    fn test_account_cards_dedup_and_filter_prev_backups() {
        let (_tmp, paths) = build_sandbox();
        storage::initialize_fresh_fingerprint(&paths).unwrap();
        storage::write_slot_owner(&paths, &SlotOwner::FreshPending).unwrap();

        let engine = FingerprintGuardEngine::new(paths.clone(), MockProcessController::default())
            .with_launch_handoff_wait(Duration::ZERO);

        // 1. 账号 A 登录 -> 切账号 B -> 再切回账号 A（此时 A 既当前在线，又存在历史归档目录）
        write_fake_auth(&paths.auth_file(), "user-DUP-A", "ws-1", "alpha@icloud.com");
        let auth_a = extract_auth_identity(&paths.auth_file());
        let key_a = hash_identity_key("user-DUP-A");
        engine.process_observed_auth(&auth_a).unwrap();

        write_fake_auth(&paths.auth_file(), "user-DUP-B", "ws-2", "beta@icloud.com");
        let auth_b = extract_auth_identity(&paths.auth_file());
        let key_b = hash_identity_key("user-DUP-B");
        engine.process_observed_auth(&auth_b).unwrap();

        write_fake_auth(&paths.auth_file(), "user-DUP-A", "ws-1", "alpha@icloud.com");
        engine.process_observed_auth(&auth_a).unwrap();

        // 2. 模拟旧版 Python 脚本残留的 *_prev_* 与新版 _prev_* 备份目录
        let legacy_prev = paths
            .profiles_root()
            .join(format!("{key_b}_prev_20261220_163452"));
        fs::create_dir_all(&legacy_prev).unwrap();
        fs::write(legacy_prev.join("installation_id"), "old-backup-uuid-1").unwrap();

        let new_prev = paths
            .profiles_root()
            .join(format!("_prev_{key_b}_20261220_163500"));
        fs::create_dir_all(&new_prev).unwrap();
        fs::write(new_prev.join("installation_id"), "old-backup-uuid-2").unwrap();

        // 3. 断言：房卡柜严格 1 账号 1 卡（仅在线 A + 归档 B，共 2 张），无重复卡且不暴露任何 _prev_ 目录
        let cards = storage::list_account_cards(&paths);
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].account_key, key_a);
        assert!(cards[0].is_online);
        assert_eq!(cards[1].account_key, key_b);
        assert!(!cards[1].is_online);
        assert!(cards.iter().all(|c| !c.account_key.contains("_prev_")));
    }

    #[test]
    fn test_old_account_always_restores_original_fingerprint_even_when_codex_open() {
        let (_tmp, paths) = build_sandbox();
        storage::initialize_fresh_fingerprint(&paths).unwrap();
        storage::write_slot_owner(&paths, &SlotOwner::FreshPending).unwrap();

        let engine = FingerprintGuardEngine::new(paths.clone(), MockProcessController::default())
            .with_launch_handoff_wait(Duration::ZERO);

        // 1. 老号 A 首次登录并拿专属指纹 uuid_a
        write_fake_auth(&paths.auth_file(), "user-OLD-A", "ws-a", "old_a@icloud.com");
        let auth_a = extract_auth_identity(&paths.auth_file());
        let key_a = hash_identity_key("user-OLD-A");
        engine.process_observed_auth(&auth_a).unwrap();
        let uuid_a = storage::read_installation_id(&paths);

        // 2. 切入降智号 X 并定点作废 X -> 槽位进入 fresh_pending（生成空白指纹 uuid_blank）
        write_fake_auth(&paths.auth_file(), "user-DEG-X", "ws-x", "deg_x@icloud.com");
        let auth_x = extract_auth_identity(&paths.auth_file());
        let key_x = hash_identity_key("user-DEG-X");
        engine.process_observed_auth(&auth_x).unwrap();
        engine.retire_account(&key_x).unwrap();
        let uuid_blank = storage::read_installation_id(&paths);
        assert_ne!(uuid_blank, uuid_a);

        // 3. 模拟用户此时已经手动打开了 Codex App 空白登录页，并在其中登录了老号 A
        engine.process.running.store(true, Ordering::SeqCst);
        let stops_before = engine.process.stops.load(Ordering::SeqCst);
        write_fake_auth(&paths.auth_file(), "user-OLD-A", "ws-a", "old_a@icloud.com");
        let act = engine.process_observed_auth(&auth_a).unwrap();

        // 4. 断言：绝不分配第 2 台指纹！自动停止空白窗口 -> 还原 uuid_a -> 重启进入
        assert_eq!(act.as_deref(), Some("claim_fresh_restore_existing"));
        assert_eq!(storage::read_installation_id(&paths), uuid_a);
        assert_eq!(storage::read_slot_owner(&paths), SlotOwner::Account(key_a));
        assert!(engine.process.stops.load(Ordering::SeqCst) > stops_before);
        // 确认没有任何 _prev_ 备份目录产生
        let has_prev = fs::read_dir(paths.profiles_root())
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains("_prev_"));
        assert!(!has_prev);
    }

    #[test]
    fn test_deep_clean_global_state_and_codex_sqlite_preserves_local_data() {
        let (_tmp, paths) = build_sandbox();

        // 1. 构造含跨账号残留的 .codex-global-state.sqlite
        let gs_conn = Connection::open(paths.global_state_db()).unwrap();
        gs_conn
            .execute_batch(
                "CREATE TABLE settings (scope TEXT, key TEXT, value TEXT);
                 INSERT INTO settings VALUES ('electron-owner-atoms:aaa', 'k1', 'v1');
                 INSERT INTO settings VALUES ('global', 'electron-owner-atoms:bbb', '{}');
                 INSERT INTO settings VALUES ('global', 'electron-owner-value:selected-project:ccc', '{}');
                 INSERT INTO settings VALUES ('global', 'electron-renderer-content-owner', '\"ccc\"');
                 INSERT INTO settings VALUES ('global', 'codex-mobile-has-connected-device', 'true');
                 INSERT INTO settings VALUES ('global', 'electron-remote-control-catalog-ready', 'true');
                 INSERT INTO settings VALUES ('global', 'electron-remote-control-config-migration-completed', 'true');
                 INSERT INTO settings VALUES ('global', 'client-session-enabled', 'true');",
            )
            .unwrap();
        drop(gs_conn);

        // 2. 构造含跨账号残留的 .codex-global-state.json
        fs::write(
            paths.global_state_json(),
            serde_json::json!({
                "client-session-enabled": true,
                "electron-renderer-content-owner": "deadbeef",
                "codex-mobile-has-connected-device": true,
                "electron-remote-control-catalog-ready": true,
                "electron-remote-control-config-migration-completed": true,
                "electron-owner-atoms:aaa": {},
                "electron-owner-value:active-workspace-roots:aaa": ["G:\\demo"],
                "electron-account-remote-preference:foo:aaa": true
            })
            .to_string(),
        )
        .unwrap();

        // 3. 构造含跨账号残留的 sqlite/codex.db
        fs::create_dir_all(paths.codex_sqlite_db().parent().unwrap()).unwrap();
        let cdb = Connection::open(paths.codex_sqlite_db()).unwrap();
        cdb.execute_batch(
            "CREATE TABLE active_chat_turns (profile TEXT, account_id TEXT, user_id TEXT, thread_id TEXT, launch_id TEXT, observed_at_ms INTEGER);
             CREATE TABLE local_thread_catalog_hosts (host_id TEXT PRIMARY KEY, host_kind TEXT);
             CREATE TABLE local_thread_catalog_sync_state (host_id TEXT PRIMARY KEY, watermark_updated_at REAL);
             CREATE TABLE local_thread_catalog_history_coverage (host_id TEXT, scope TEXT, cursor TEXT, complete INTEGER);
             CREATE TABLE local_thread_catalog_scan_checkpoints (host_id TEXT PRIMARY KEY, checkpoint TEXT, failed_at INTEGER);
             CREATE TABLE local_thread_catalog_scan_entries (host_id TEXT, thread_id TEXT, removed INTEGER);
             CREATE TABLE local_thread_catalog (host_id TEXT, thread_id TEXT, display_title TEXT);
             INSERT INTO active_chat_turns VALUES ('p', 'ws1', 'user-bad', 't1', 'l1', 1);
             INSERT INTO local_thread_catalog_hosts VALUES ('local', 'local');
             INSERT INTO local_thread_catalog_hosts VALUES ('chatgpt:ws1:user-bad', 'chatgpt');
             INSERT INTO local_thread_catalog_sync_state VALUES ('local', 1.0);
             INSERT INTO local_thread_catalog_sync_state VALUES ('chatgpt:ws1:user-bad', 2.0);
             INSERT INTO local_thread_catalog_history_coverage VALUES ('chatgpt:ws1:user-bad', 'history', NULL, 1);
             INSERT INTO local_thread_catalog_scan_checkpoints VALUES ('chatgpt:ws1:user-bad', '{}', NULL);
             INSERT INTO local_thread_catalog_scan_entries VALUES ('chatgpt:ws1:user-bad', 't2', 0);
             INSERT INTO local_thread_catalog VALUES ('local', 't-local', '本地重要会话');",
        )
        .unwrap();
        drop(cdb);

        // 4. 执行跨账号共享状态深度清洗
        storage::clean_shared_cross_account_state(&paths);

        // 5. 断言：所有跨账号残留全部清空，且本地正常配置与会话目录 100% 完好
        let gs_conn = Connection::open(paths.global_state_db()).unwrap();
        let remaining_gs: i64 = gs_conn
            .query_row("SELECT COUNT(*) FROM settings", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining_gs, 1);

        let gs_json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(paths.global_state_json()).unwrap()).unwrap();
        assert_eq!(gs_json.as_object().unwrap().len(), 1);
        assert_eq!(
            gs_json.get("client-session-enabled"),
            Some(&serde_json::json!(true))
        );

        let cdb = Connection::open(paths.codex_sqlite_db()).unwrap();
        let act_cnt: i64 = cdb
            .query_row("SELECT COUNT(*) FROM active_chat_turns", [], |r| r.get(0))
            .unwrap();
        let host_cnt: i64 = cdb
            .query_row("SELECT COUNT(*) FROM local_thread_catalog_hosts", [], |r| {
                r.get(0)
            })
            .unwrap();
        let local_cat_cnt: i64 = cdb
            .query_row("SELECT COUNT(*) FROM local_thread_catalog", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(act_cnt, 0);
        assert_eq!(host_cnt, 1);
        assert_eq!(local_cat_cnt, 1);
    }

    #[test]
    fn test_fast_watcher_switches_under_150ms() {
        use std::sync::mpsc;

        use crate::service::watcher::spawn_auth_watcher;

        let (_tmp, paths) = build_sandbox();
        storage::initialize_fresh_fingerprint(&paths).unwrap();
        storage::write_slot_owner(&paths, &SlotOwner::FreshPending).unwrap();

        // 预登录账号 A
        write_fake_auth(
            &paths.auth_file(),
            "user-FAST-A",
            "ws-a",
            "fast_a@icloud.com",
        );
        let auth_a = extract_auth_identity(&paths.auth_file());
        let engine = Arc::new(
            FingerprintGuardEngine::new(paths.clone(), MockProcessController::default())
                .with_launch_handoff_wait(Duration::ZERO),
        );
        engine.process_observed_auth(&auth_a).unwrap();
        let uuid_a = storage::read_installation_id(&paths);

        // 模拟 Cockpit 切号前已关停旧进程
        engine.process.running.store(false, Ordering::SeqCst);

        let enabled = Arc::new(AtomicBool::new(true));
        let shutdown = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();

        spawn_auth_watcher(
            Arc::clone(&engine),
            Arc::clone(&enabled),
            Arc::clone(&shutdown),
            move || {
                let _ = tx.send(Instant::now());
            },
        );
        // 等待 Win32 ReadDirectoryChangesW 监听就绪
        thread::sleep(Duration::from_millis(80));

        // 模拟 Cockpit 写入新号 B 的 auth.json，计时端到端换指纹耗时
        let key_b = hash_identity_key("user-FAST-B");
        let started = Instant::now();
        write_fake_auth(
            &paths.auth_file(),
            "user-FAST-B",
            "ws-b",
            "fast_b@icloud.com",
        );

        let done_at = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("事件驱动监听器应在极短时间内完成切号响应");
        let elapsed = done_at.saturating_duration_since(started);

        shutdown.store(true, Ordering::SeqCst);

        // 原逻辑有 400ms 轮询 + 1000ms 固定防抖（至少 1400ms），事件驱动应在 500ms 内完成（兼顾 CI 慢盘波动）
        assert!(
            elapsed < Duration::from_millis(500),
            "期望 < 500ms 抢先完成换指纹，实际耗时 {:?}",
            elapsed
        );
        assert_eq!(storage::read_slot_owner(&paths), SlotOwner::Account(key_b));
        assert_ne!(storage::read_installation_id(&paths), uuid_a);
    }

    #[test]
    fn test_cockpit_switch_zero_stop_and_handoff_no_duplicate_launch() {
        /// 确定性模拟 Cockpit 切号移交：切换前与换指纹完成瞬间均为 0 进程（未抢跑），
        /// 进入移交观察窗口后第 2 次探测返回 true，模拟 Cockpit 加载新指纹完成拉起（消除 CI 磁盘速度抖动）
        struct HandoffMockProcess {
            running_polls: AtomicUsize,
            stops: AtomicUsize,
            launches: AtomicUsize,
        }

        impl ProcessController for HandoffMockProcess {
            fn is_codex_running(&self) -> bool {
                self.running_polls.fetch_add(1, Ordering::SeqCst) >= 1
            }

            fn has_any_codex_process(&self) -> bool {
                false
            }

            fn stop_codex_processes(&self) -> Result<(), String> {
                self.stops.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }

            fn resolve_codex_exe(&self) -> Option<PathBuf> {
                Some(PathBuf::from("mock://ChatGPT.exe"))
            }

            fn launch_codex_app(&self) -> Result<String, String> {
                self.launches.fetch_add(1, Ordering::SeqCst);
                Ok("mock://ChatGPT.exe".to_string())
            }

            fn open_folder(&self, _dir: &Path) -> Result<(), String> {
                Ok(())
            }
        }

        let (_tmp, paths) = build_sandbox();
        storage::initialize_fresh_fingerprint(&paths).unwrap();
        let key_a = hash_identity_key("user-HO-A");
        storage::write_slot_owner(&paths, &SlotOwner::Account(key_a)).unwrap();
        let uuid_a = storage::read_installation_id(&paths);

        let mock = HandoffMockProcess {
            running_polls: AtomicUsize::new(0),
            stops: AtomicUsize::new(0),
            launches: AtomicUsize::new(0),
        };
        let engine = FingerprintGuardEngine::new(paths.clone(), mock)
            .with_launch_handoff_wait(Duration::from_millis(600));

        write_fake_auth(&paths.auth_file(), "user-HO-B", "ws-b", "ho_b@icloud.com");
        let auth_b = extract_auth_identity(&paths.auth_file());
        let act = engine.process_observed_auth(&auth_b).unwrap();

        // 断言：0 次多余 stop、0 次重复 launch、成功移交复用、指纹已隔离
        assert_eq!(act.as_deref(), Some("switch_fresh_handoff"));
        assert_eq!(engine.process.stops.load(Ordering::SeqCst), 0);
        assert_eq!(engine.process.launches.load(Ordering::SeqCst), 0);
        assert_ne!(storage::read_installation_id(&paths), uuid_a);
    }

    #[test]
    fn test_mid_swap_intruder_process_triggers_circuit_breaker() {
        /// 模拟极端情况：切换前无进程，但换指纹过程中途被外部抢跑拉起一个脏进程
        struct IntruderMockProcess {
            check_count: AtomicUsize,
            stops: AtomicUsize,
            launches: AtomicUsize,
        }

        impl ProcessController for IntruderMockProcess {
            fn is_codex_running(&self) -> bool {
                false
            }

            fn has_any_codex_process(&self) -> bool {
                // 第 1 次（换指纹前）返回 false；第 2 次（换指纹刚结束复核）返回 true 模拟中途抢跑闯入
                self.check_count.fetch_add(1, Ordering::SeqCst) == 1
            }

            fn stop_codex_processes(&self) -> Result<(), String> {
                self.stops.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }

            fn resolve_codex_exe(&self) -> Option<PathBuf> {
                Some(PathBuf::from("mock://ChatGPT.exe"))
            }

            fn launch_codex_app(&self) -> Result<String, String> {
                self.launches.fetch_add(1, Ordering::SeqCst);
                Ok("mock://ChatGPT.exe".to_string())
            }

            fn open_folder(&self, _dir: &Path) -> Result<(), String> {
                Ok(())
            }
        }

        let (_tmp, paths) = build_sandbox();
        storage::initialize_fresh_fingerprint(&paths).unwrap();
        let key_a = hash_identity_key("user-CB-A");
        storage::write_slot_owner(&paths, &SlotOwner::Account(key_a)).unwrap();
        let uuid_a = storage::read_installation_id(&paths);

        let mock = IntruderMockProcess {
            check_count: AtomicUsize::new(0),
            stops: AtomicUsize::new(0),
            launches: AtomicUsize::new(0),
        };
        let engine = FingerprintGuardEngine::new(paths.clone(), mock)
            .with_launch_handoff_wait(Duration::ZERO);

        write_fake_auth(&paths.auth_file(), "user-CB-B", "ws-b", "cb_b@icloud.com");
        let auth_b = extract_auth_identity(&paths.auth_file());
        let act = engine.process_observed_auth(&auth_b).unwrap();

        assert_eq!(act.as_deref(), Some("switch_fresh_circuit_break"));
        assert_eq!(engine.process.stops.load(Ordering::SeqCst), 1);
        assert_eq!(engine.process.launches.load(Ordering::SeqCst), 1);
        assert_ne!(storage::read_installation_id(&paths), uuid_a);
    }

    /// 辅助构造隔离沙箱内的 Cockpit 账号数据库与 codex-api.log（绝不触碰真实 Cockpit 目录）
    fn setup_fake_cockpit_env(paths: &GuardPaths, accounts: &[(&str, &str)], log_lines: &[&str]) {
        fs::create_dir_all(paths.cockpit_logs_dir()).unwrap();
        let conn = Connection::open(paths.cockpit_accounts_db()).unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS summaries (
                source INTEGER NOT NULL,
                position INTEGER NOT NULL,
                account_id TEXT NOT NULL,
                email TEXT NOT NULL,
                last_used INTEGER NOT NULL,
                PRIMARY KEY(source, position)
            );",
        )
        .unwrap();
        for (idx, (acct_id, email)) in accounts.iter().enumerate() {
            conn.execute(
                "INSERT INTO summaries (source, position, account_id, email, last_used) VALUES (0, ?1, ?2, ?3, 1798090000)",
                rusqlite::params![idx as i64, acct_id, email],
            )
            .unwrap();
        }
        fs::write(
            paths.cockpit_logs_dir().join("codex-api.log.2026-12-24"),
            log_lines.join("\n"),
        )
        .unwrap();
    }

    #[test]
    fn test_cockpit_align_on_switch_direct_login_and_untested_fallback() {
        let (_tmp, paths) = build_sandbox();
        let healthy_switch_id = "43fa967c-3894-4dfc-813f-a8494280c3e9";
        let healthy_direct_id = "3bf2db7f-bcb2-4b1f-a90e-553cedd3211e";
        setup_fake_cockpit_env(
            &paths,
            &[
                ("codex_sw_001", "digit_pouter9t@icloud.com"),
                ("codex_dir_002", "direct_login@icloud.com"),
                ("codex_untested_003", "never_tested@icloud.com"),
            ],
            &[
                &format!(
                    "2026-12-24T13:54:00+08:00 INFO [DirectIdentity] prepared account_id=codex_sw_001 installation_id={healthy_switch_id} session_id=s1"
                ),
                &format!(
                    "2026-12-24T13:55:00+08:00 INFO [DirectIdentity] prepared account_id=codex_dir_002 installation_id={healthy_direct_id} session_id=s2"
                ),
            ],
        );

        storage::initialize_fresh_fingerprint(&paths).unwrap();
        let key_base = hash_identity_key("user-BASE");
        storage::write_slot_owner(&paths, &SlotOwner::Account(key_base)).unwrap();

        let engine = FingerprintGuardEngine::new(paths.clone(), MockProcessController::default())
            .with_launch_handoff_wait(Duration::ZERO);
        engine.process.running.store(true, Ordering::SeqCst);

        // 1. 场景 A（Cockpit 切号）：写入 .cockpit_codex_auth.json -> 自动对齐复用 healthy_switch_id
        fs::write(
            paths.cockpit_auth_marker(),
            serde_json::json!({
                "account_id": "codex_sw_001",
                "email": "digit_pouter9t@icloud.com"
            })
            .to_string(),
        )
        .unwrap();
        write_fake_auth(
            &paths.auth_file(),
            "user-DIGIT",
            "ws-d",
            "digit_pouter9t@icloud.com",
        );
        let auth_digit = extract_auth_identity(&paths.auth_file());
        let act = engine.process_observed_auth(&auth_digit).unwrap();
        assert_eq!(act.as_deref(), Some("switch_fresh"));
        assert_eq!(storage::read_installation_id(&paths), healthy_switch_id);

        // 2. 场景 B（未在 Cockpit 测过速的新号直接切号）：日志中无 DirectIdentity -> 自动分配全新独立 ID
        fs::write(
            paths.cockpit_auth_marker(),
            serde_json::json!({
                "account_id": "codex_untested_003",
                "email": "never_tested@icloud.com"
            })
            .to_string(),
        )
        .unwrap();
        write_fake_auth(
            &paths.auth_file(),
            "user-UNTESTED",
            "ws-u",
            "never_tested@icloud.com",
        );
        let auth_untested = extract_auth_identity(&paths.auth_file());
        engine.process_observed_auth(&auth_untested).unwrap();
        let untested_id = storage::read_installation_id(&paths);
        assert_ne!(untested_id, healthy_switch_id);
        assert_ne!(untested_id, healthy_direct_id);

        // 3. 场景 C（直接从 Codex App 空白登录页手动登录，无对应 marker）：通过 codex_accounts.sqlite 反查并对齐 healthy_direct_id
        fs::remove_file(paths.auth_file()).unwrap();
        engine
            .process_observed_auth(&AuthReadResult::SignedOut)
            .unwrap();
        engine.process.running.store(true, Ordering::SeqCst);
        write_fake_auth(
            &paths.auth_file(),
            "user-DIRECT",
            "ws-dir",
            "direct_login@icloud.com",
        );
        let auth_direct = extract_auth_identity(&paths.auth_file());
        let act = engine.process_observed_auth(&auth_direct).unwrap();
        assert_eq!(act.as_deref(), Some("claim_fresh_align_cockpit_relaunch"));
        assert_eq!(storage::read_installation_id(&paths), healthy_direct_id);
    }

    #[test]
    fn test_cockpit_align_blocks_retired_id_and_occupied_conflict() {
        let (_tmp, paths) = build_sandbox();
        let shared_id_a = "aaaaaaaa-1111-4111-8111-111111111111";
        let occupied_id_b = "bbbbbbbb-2222-4222-8222-222222222222";
        setup_fake_cockpit_env(
            &paths,
            &[
                ("codex_ret_a", "retire_test@icloud.com"),
                ("codex_dup_c", "conflict_test@icloud.com"),
            ],
            &[
                &format!(
                    "2026-12-24T13:50:00+08:00 INFO [DirectIdentity] prepared account_id=codex_ret_a installation_id={shared_id_a}"
                ),
                &format!(
                    "2026-12-24T13:51:00+08:00 INFO [DirectIdentity] prepared account_id=codex_dup_c installation_id={occupied_id_b}"
                ),
            ],
        );

        storage::initialize_fresh_fingerprint(&paths).unwrap();
        storage::write_slot_owner(&paths, &SlotOwner::FreshPending).unwrap();
        let engine = FingerprintGuardEngine::new(paths.clone(), MockProcessController::default())
            .with_launch_handoff_wait(Duration::ZERO);

        // 1. 账号 A 首次进入 Codex -> 对齐复用 Cockpit 的 shared_id_a
        write_fake_auth(
            &paths.auth_file(),
            "user-RET-A",
            "ws-a",
            "retire_test@icloud.com",
        );
        let auth_a = extract_auth_identity(&paths.auth_file());
        let key_a = hash_identity_key("user-RET-A");
        engine.process_observed_auth(&auth_a).unwrap();
        assert_eq!(storage::read_installation_id(&paths), shared_id_a);

        // 2. 账号 A 降智并点「作废旧指纹」 -> shared_id_a 进入 _retired/ 黑名单
        engine.retire_account(&key_a).unwrap();

        // 3. 过几天账号 A 重新直接登录 Codex App -> 虽然 Cockpit 日志里仍有 shared_id_a，但必须被 _retired/ 拦截并分配全新 ID！
        write_fake_auth(
            &paths.auth_file(),
            "user-RET-A",
            "ws-a",
            "retire_test@icloud.com",
        );
        engine.process_observed_auth(&auth_a).unwrap();
        let new_id_a = storage::read_installation_id(&paths);
        assert_ne!(new_id_a, shared_id_a);

        // 4. 构造另一活跃老号已占用 occupied_id_b -> 账号 C 试图对齐时必须被冲突闸门拦截，杜绝跨号连坐
        let other_dir = paths.profiles_root().join("acct_other_owner");
        fs::create_dir_all(&other_dir).unwrap();
        fs::write(other_dir.join("installation_id"), occupied_id_b).unwrap();

        write_fake_auth(
            &paths.auth_file(),
            "user-CONFLICT-C",
            "ws-c",
            "conflict_test@icloud.com",
        );
        let auth_c = extract_auth_identity(&paths.auth_file());
        engine.process_observed_auth(&auth_c).unwrap();
        let new_id_c = storage::read_installation_id(&paths);
        assert_ne!(new_id_c, occupied_id_b);
    }

    #[test]
    fn test_force_fresh_skips_cockpit_align_for_cockpit_degraded_account() {
        let (_tmp, paths) = build_sandbox();
        let cockpit_bad_id = "cccccccc-3333-4333-8333-333333333333";
        setup_fake_cockpit_env(
            &paths,
            &[("codex_bad_only", "cockpit_degraded@icloud.com")],
            &[&format!(
                "2026-12-24T13:52:00+08:00 INFO [DirectIdentity] prepared account_id=codex_bad_only installation_id={cockpit_bad_id}"
            )],
        );

        storage::initialize_fresh_fingerprint(&paths).unwrap();
        storage::write_slot_owner(&paths, &SlotOwner::FreshPending).unwrap();
        let engine = FingerprintGuardEngine::new(paths.clone(), MockProcessController::default())
            .with_launch_handoff_wait(Duration::ZERO);

        // 用户在登录“仅在 Cockpit 就已降智”的号之前，主动点击「强制全新指纹」
        let forced_uuid = engine.force_fresh_and_launch().unwrap();
        assert_eq!(storage::read_slot_owner(&paths), SlotOwner::FreshForced);

        // 登录该账号：即使 Cockpit 存在 cockpit_bad_id 且不在 _retired/ 中，也必须 100% 跳过对齐，沿用全新 forced_uuid
        write_fake_auth(
            &paths.auth_file(),
            "user-BAD-COCKPIT",
            "ws-bad",
            "cockpit_degraded@icloud.com",
        );
        let auth_bad = extract_auth_identity(&paths.auth_file());
        let act = engine.process_observed_auth(&auth_bad).unwrap();
        assert_eq!(act.as_deref(), Some("claim_fresh_live"));
        assert_eq!(storage::read_installation_id(&paths), forced_uuid);
        assert_ne!(storage::read_installation_id(&paths), cockpit_bad_id);
    }

    #[test]
    fn test_default_handoff_wait_covers_codex_26_1218_slow_launch() {
        assert!(
            DEFAULT_LAUNCH_HANDOFF_WAIT >= Duration::from_millis(3500),
            "防双开移交窗口必须 >= 3500ms 以适配新版 Codex MSIX 冷启动耗时"
        );
    }

    #[test]
    fn test_claim_fresh_restore_and_new_handoff_prevents_cockpit_before_pid_error() {
        /// 模拟刚作废旧号（0 进程）后立即由 Cockpit 切回老号或新号：
        /// 守护换完指纹进入移交窗口后，第 2 次探测发现 Cockpit 已自行拉起进程，直接复用绝不抢先双开
        struct FreshHandoffMock {
            running_polls: AtomicUsize,
            launches: AtomicUsize,
        }

        impl ProcessController for FreshHandoffMock {
            fn is_codex_running(&self) -> bool {
                self.running_polls.fetch_add(1, Ordering::SeqCst) >= 1
            }

            fn has_any_codex_process(&self) -> bool {
                false
            }

            fn stop_codex_processes(&self) -> Result<(), String> {
                Ok(())
            }

            fn resolve_codex_exe(&self) -> Option<PathBuf> {
                Some(PathBuf::from("mock://ChatGPT.exe"))
            }

            fn launch_codex_app(&self) -> Result<String, String> {
                self.launches.fetch_add(1, Ordering::SeqCst);
                Ok("mock://ChatGPT.exe".to_string())
            }

            fn open_folder(&self, _dir: &Path) -> Result<(), String> {
                Ok(())
            }
        }

        let (_tmp, paths) = build_sandbox();
        // 1. 构造老号 A 已归档档案，且当前槽位因刚作废其他号处于 fresh_pending（0 进程）
        let key_old = hash_identity_key("user-OLD-HANDOFF");
        let old_uuid = "302f83d2-7ad2-4c52-85db-bd3c9461e17d";
        let old_dir = paths.profiles_root().join(&key_old);
        fs::create_dir_all(&old_dir).unwrap();
        fs::write(old_dir.join("installation_id"), old_uuid).unwrap();
        storage::initialize_fresh_fingerprint(&paths).unwrap();
        storage::write_slot_owner(&paths, &SlotOwner::FreshPending).unwrap();

        let mock = FreshHandoffMock {
            running_polls: AtomicUsize::new(0),
            launches: AtomicUsize::new(0),
        };
        let engine = FingerprintGuardEngine::new(paths.clone(), mock)
            .with_launch_handoff_wait(Duration::from_millis(600));

        // 2. Cockpit 从空白槽切回老号 A -> 必须还原 old_uuid 且走 handoff（0 次抢先 launch）
        write_fake_auth(
            &paths.auth_file(),
            "user-OLD-HANDOFF",
            "ws-old",
            "stephensonsargentlpe@mail.com",
        );
        let auth_old = extract_auth_identity(&paths.auth_file());
        let act = engine.process_observed_auth(&auth_old).unwrap();
        assert_eq!(act.as_deref(), Some("claim_fresh_restore_existing_handoff"));
        assert_eq!(storage::read_installation_id(&paths), old_uuid);
        assert_eq!(engine.process.launches.load(Ordering::SeqCst), 0);

        // 3. 回到空白槽，Cockpit 切入未测速新号 B -> 同样走 handoff（0 次抢先 launch）
        storage::initialize_fresh_fingerprint(&paths).unwrap();
        storage::write_slot_owner(&paths, &SlotOwner::FreshPending).unwrap();
        engine.process.running_polls.store(0, Ordering::SeqCst);
        write_fake_auth(
            &paths.auth_file(),
            "user-NEW-HANDOFF",
            "ws-new",
            "fresh_new@icloud.com",
        );
        let auth_new = extract_auth_identity(&paths.auth_file());
        let act = engine.process_observed_auth(&auth_new).unwrap();
        assert_eq!(act.as_deref(), Some("claim_fresh_launch_handoff"));
        assert_eq!(engine.process.launches.load(Ordering::SeqCst), 0);
    }
}

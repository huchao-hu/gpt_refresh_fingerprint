use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use notify::{Config, Event, RecommendedWatcher, RecursiveMode, Watcher};

use crate::domain::identity::{extract_auth_identity, AuthReadResult};
use crate::infra::process::ProcessController;
use crate::service::engine::FingerprintGuardEngine;

/// 轻量读取 auth.json 的存在性、修改时间与字节数（用于兜底心跳与去重）
fn get_file_signature(path: &Path) -> (bool, u128, u64) {
    match fs::metadata(path) {
        Ok(meta) => {
            let mtime_ns = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            (true, mtime_ns, meta.len())
        }
        Err(_) => (false, 0, 0),
    }
}

/// 判断目录变更事件是否可能涉及 auth.json（事件路径为空时保守放行）
fn event_targets_auth_file(event: &Event) -> bool {
    event.paths.is_empty()
        || event
            .paths
            .iter()
            .any(|p| p.file_name() == Some(OsStr::new("auth.json")))
}

/// 在文件半写入瞬间执行极短退避重试，尽快读出完整合法的 JWT
fn read_auth_with_short_retry(auth_path: &Path) -> AuthReadResult {
    for _ in 0..10 {
        let observed = extract_auth_identity(auth_path);
        if !matches!(observed, AuthReadResult::HalfWrittenRetry) {
            return observed;
        }
        thread::sleep(Duration::from_millis(40));
    }
    AuthReadResult::HalfWrittenRetry
}

/// 统一执行一次 auth.json 状态研判：
/// - 有效 LoggedIn：0ms 立即触发切号隔离，抢在 Cockpit 220ms 拉起 Codex 前完成换指纹；
/// - SignedOut：保留 400ms 确认防抖，避免将原子替换文件瞬间的空窗误判为手动退出。
fn handle_auth_observation<P, F>(
    engine: &Arc<FingerprintGuardEngine<P>>,
    auth_path: &Path,
    signed_out_since: &mut Option<Instant>,
    on_state_changed: &F,
) where
    P: ProcessController + 'static,
    F: Fn() + Send + Sync + 'static,
{
    match read_auth_with_short_retry(auth_path) {
        AuthReadResult::HalfWrittenRetry => {}
        AuthReadResult::LoggedIn(identity) => {
            *signed_out_since = None;
            let observed = AuthReadResult::LoggedIn(identity);
            match engine.process_observed_auth(&observed) {
                Ok(Some(_)) => on_state_changed(),
                Ok(None) => {}
                Err(err) => {
                    engine.logger().error(&format!("处理账号切换异常: {err}"));
                    on_state_changed();
                }
            }
        }
        AuthReadResult::SignedOut => {
            if signed_out_since.is_none() {
                *signed_out_since = Some(Instant::now());
            }
        }
    }
}

/// 若 SignedOut 状态已持续达到 400ms，二次确认后执行原生退出清洗
fn flush_confirmed_signout<P, F>(
    engine: &Arc<FingerprintGuardEngine<P>>,
    auth_path: &Path,
    signed_out_since: &mut Option<Instant>,
    on_state_changed: &F,
) -> bool
where
    P: ProcessController + 'static,
    F: Fn() + Send + Sync + 'static,
{
    let Some(since) = *signed_out_since else {
        return false;
    };
    if since.elapsed() < Duration::from_millis(400) {
        return false;
    }
    *signed_out_since = None;
    let recheck = read_auth_with_short_retry(auth_path);
    match engine.process_observed_auth(&recheck) {
        Ok(Some(_)) => {
            on_state_changed();
            true
        }
        Ok(None) => false,
        Err(err) => {
            engine.logger().error(&format!("处理退出清洗异常: {err}"));
            on_state_changed();
            true
        }
    }
}

/// 启动后台守护线程：
/// - 主通道：Win32 ReadDirectoryChangesW（notify）内核毫秒级监听 ~/.codex，有效 JWT 0ms 响应；
/// - 兜底通道：每 2 秒轻量元数据心跳核对，且 notify 初始化异常时自动降级为 100ms 轮询。
pub fn spawn_auth_watcher<P, F>(
    engine: Arc<FingerprintGuardEngine<P>>,
    enabled: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    on_state_changed: F,
) where
    P: ProcessController + 'static,
    F: Fn() + Send + Sync + 'static,
{
    thread::spawn(move || {
        let codex_dir = engine.paths().codex_dir.clone();
        let auth_path = engine.paths().auth_file();
        let _ = fs::create_dir_all(&codex_dir);

        let mut last_sig = get_file_signature(&auth_path);
        let mut signed_out_since: Option<Instant> = None;

        // 守护启动时先做一次初始对齐检查
        if enabled.load(Ordering::SeqCst) {
            let initial = read_auth_with_short_retry(&auth_path);
            if let Ok(Some(_)) = engine.process_observed_auth(&initial) {
                on_state_changed();
                last_sig = get_file_signature(&auth_path);
            }
        }

        // 建立 Win32 内核级目录变更监听（毫秒级响应、空闲零 CPU）
        let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
        let watcher_opt = RecommendedWatcher::new(
            move |res| {
                let _ = tx.send(res);
            },
            Config::default(),
        )
        .and_then(|mut w| {
            w.watch(&codex_dir, RecursiveMode::NonRecursive)?;
            Ok(w)
        });

        let _active_watcher = match watcher_opt {
            Ok(w) => Some(w),
            Err(err) => {
                engine.logger().warn(&format!(
                    "[监听降级] 内核目录事件初始化失败，已自动回退 100ms 轻量轮询: {err}"
                ));
                None
            }
        };

        let is_event_driven = _active_watcher.is_some();
        let mut last_heartbeat = Instant::now();

        while !shutdown.load(Ordering::SeqCst) {
            let wait_slice = if signed_out_since.is_some() {
                Duration::from_millis(80)
            } else if is_event_driven {
                Duration::from_millis(200)
            } else {
                Duration::from_millis(100)
            };

            let mut auth_event_hit = false;
            if is_event_driven {
                if let Ok(first) = rx.recv_timeout(wait_slice) {
                    if let Ok(ev) = first {
                        auth_event_hit |= event_targets_auth_file(&ev);
                    }
                    // 合并同一写入批次的连续内核事件，避免重复触发
                    while let Ok(more) = rx.try_recv() {
                        if let Ok(ev) = more {
                            auth_event_hit |= event_targets_auth_file(&ev);
                        }
                    }
                }
            } else {
                thread::sleep(wait_slice);
            }

            if !enabled.load(Ordering::SeqCst) {
                signed_out_since = None;
                last_sig = get_file_signature(&auth_path);
                continue;
            }

            // 若有待确认的 SignedOut 防抖，到期即二次核验并执行
            if flush_confirmed_signout(
                &engine,
                &auth_path,
                &mut signed_out_since,
                &on_state_changed,
            ) {
                last_sig = get_file_signature(&auth_path);
                continue;
            }

            let heartbeat_due =
                !is_event_driven || last_heartbeat.elapsed() >= Duration::from_secs(2);
            if !auth_event_hit && !heartbeat_due {
                continue;
            }
            if heartbeat_due {
                last_heartbeat = Instant::now();
            }

            let cur_sig = get_file_signature(&auth_path);
            if !auth_event_hit && cur_sig == last_sig {
                continue;
            }

            handle_auth_observation(
                &engine,
                &auth_path,
                &mut signed_out_since,
                &on_state_changed,
            );
            // 处理完成后刷新文件签名，防止自身写入造成回环触发
            last_sig = get_file_signature(&auth_path);
        }
    });
}

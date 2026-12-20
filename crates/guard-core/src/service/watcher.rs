use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::domain::identity::extract_auth_identity;
use crate::infra::process::ProcessController;
use crate::service::engine::FingerprintGuardEngine;

/// 轻量读取 auth.json 的存在性、修改时间与字节数（空闲期避免频繁解析 JSON）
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

/// 启动后台守护线程：0.4s 轻量轮询 + 1.0s 防抖，支持实时暂停/恢复与变更事件回调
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
        let auth_path = engine.paths().auth_file();
        let mut last_sig = get_file_signature(&auth_path);
        let mut pending_since: Option<Instant> = None;

        // 守护开启时先检查一次是否存在“程序启动前已被切号但尚未同步指纹”的情况
        if enabled.load(Ordering::SeqCst) {
            let initial = extract_auth_identity(&auth_path);
            if let Ok(Some(_)) = engine.process_observed_auth(&initial) {
                on_state_changed();
                last_sig = get_file_signature(&auth_path);
            }
        }

        while !shutdown.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(400));

            if !enabled.load(Ordering::SeqCst) {
                pending_since = None;
                last_sig = get_file_signature(&auth_path);
                continue;
            }

            let cur_sig = get_file_signature(&auth_path);
            if cur_sig != last_sig {
                last_sig = cur_sig;
                pending_since = Some(Instant::now());
                continue;
            }

            if let Some(since) = pending_since {
                if since.elapsed() >= Duration::from_secs(1) {
                    let observed = extract_auth_identity(&auth_path);
                    if matches!(
                        observed,
                        crate::domain::identity::AuthReadResult::HalfWrittenRetry
                    ) {
                        // 文件仍在写入中，延迟重新防抖
                        pending_since = Some(Instant::now());
                        continue;
                    }
                    pending_since = None;
                    match engine.process_observed_auth(&observed) {
                        Ok(Some(_)) => on_state_changed(),
                        Ok(None) => {}
                        Err(err) => {
                            engine.logger().error(&format!("处理账号切换异常: {err}"));
                            on_state_changed();
                        }
                    }
                    // 状态处理可能修改了文件，刷新签名防止回环触发
                    last_sig = get_file_signature(&auth_path);
                }
            }
        }
    });
}

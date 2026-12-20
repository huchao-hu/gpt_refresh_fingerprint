use std::fs;
use std::path::Path;

/// 默认全局单实例互斥锁名（与旧版 Python 守护保持一致，自动防双守护冲突）
pub const DEFAULT_MUTEX_NAME: &str = "Local\\CodexFingerprintGuard_Singleton_V1";

/// 单实例互斥锁获取结果
pub enum SingletonAcquire {
    /// 成功抢占，持有期间其他守护实例无法同时接管
    Acquired(SingletonGuard),
    /// 已有另一实例在运行（可能是另一个 Rust 窗口，也可能是旧版 Python 守护）
    AlreadyRunning { legacy_python_pid: Option<u32> },
}

/// RAII 单实例互斥锁句柄，析构时自动释放
pub struct SingletonGuard {
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
}

// Windows Mutex HANDLE 可安全跨线程所有权传递（仅在主实例析构时关闭）
unsafe impl Send for SingletonGuard {}
unsafe impl Sync for SingletonGuard {}

impl Drop for SingletonGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            if !self.handle.is_null() {
                windows_sys::Win32::Foundation::CloseHandle(self.handle);
            }
        }
    }
}

/// 尝试抢占指定名称的 Windows Named Mutex（单元测试可传入随机锁名，绝不干扰线上守护）
pub fn acquire_named_mutex(mutex_name: &str, legacy_pid_file: Option<&Path>) -> SingletonAcquire {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;

        let wide: Vec<u16> = OsStr::new(mutex_name)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, wide.as_ptr());
            if handle.is_null() {
                return SingletonAcquire::AlreadyRunning {
                    legacy_python_pid: read_legacy_pid(legacy_pid_file),
                };
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                return SingletonAcquire::AlreadyRunning {
                    legacy_python_pid: read_legacy_pid(legacy_pid_file),
                };
            }
            SingletonAcquire::Acquired(SingletonGuard { handle })
        }
    }

    #[cfg(not(windows))]
    {
        let _ = (mutex_name, legacy_pid_file);
        SingletonAcquire::Acquired(SingletonGuard {})
    }
}

/// 读取旧版 Python 守护留下的 PID 文件（用于友好提示或一键接管）
pub fn read_legacy_pid(pid_file: Option<&Path>) -> Option<u32> {
    let path = pid_file?;
    let raw = fs::read_to_string(path).ok()?;
    raw.trim().parse::<u32>().ok()
}

/// 根据旧 PID 文件温和停止旧版 Python 守护，便于 Rust 版接管（仅由用户主动点击触发）
pub fn stop_legacy_python_guard(pid_file: &Path) -> bool {
    let Some(pid) = read_legacy_pid(Some(pid_file)) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let ok = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        let _ = fs::remove_file(pid_file);
        ok
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        false
    }
}

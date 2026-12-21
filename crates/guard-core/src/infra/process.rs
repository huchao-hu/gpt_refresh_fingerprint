use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// 需要停止的 Codex App 进程清单（严格排除 cockpit-tools.exe 与系统沙箱服务）
pub const CODEX_PROCESS_NAMES: &[&str] = &[
    "ChatGPT.exe",
    "codex.exe",
    "codex-code-mode-host.exe",
    "codex-computer-use.exe",
    "codex-computer-use-swift.exe",
];

/// 进程控制抽象（通过 Trait 注入，保障单元测试 100% 离线 Mock、零真实进程副作用）
pub trait ProcessController: Send + Sync {
    /// 检测 Codex App 主进程（ChatGPT.exe）是否正在运行
    fn is_codex_running(&self) -> bool;
    /// 检测任意 Codex App 相关进程是否正在运行（用于切号前 0ms 快速跳过无效 taskkill）
    fn has_any_codex_process(&self) -> bool {
        self.is_codex_running()
    }
    /// 面板刷新时只读取状态，默认沿用已有检测方式。
    fn dashboard_running(&self) -> bool {
        self.is_codex_running()
    }
    /// 停止全部 Codex App 进程并等待文件锁释放
    fn stop_codex_processes(&self) -> Result<(), String>;
    /// 动态解析当前系统中最新安装的 OpenAI.Codex ChatGPT.exe 路径
    fn resolve_codex_exe(&self) -> Option<PathBuf>;
    /// 脱离父进程启动最新版 Codex App
    fn launch_codex_app(&self) -> Result<String, String>;
    /// 在系统文件管理器中打开指定目录
    fn open_folder(&self, dir: &Path) -> Result<(), String>;
}

/// Windows 原生进程控制器实现
#[derive(Debug, Default)]
pub struct WindowsProcessController;

impl WindowsProcessController {
    /// 纯 Win32 进程快照遍历：零子进程开销（<0.5ms）精确查找当前存活的 Codex 相关进程
    #[cfg(windows)]
    fn find_running_codex_processes() -> Vec<(u32, String)> {
        use std::mem::size_of;
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        };

        let mut matched = Vec::new();
        // SAFETY: 使用系统返回的进程快照句柄，按 Win32 API 要求设置 dwSize 并在结束后关闭句柄。
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
                return matched;
            }

            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;

            if Process32FirstW(snapshot, &mut entry) != 0 {
                loop {
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let exe_name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                    if CODEX_PROCESS_NAMES
                        .iter()
                        .any(|target| target.eq_ignore_ascii_case(&exe_name))
                    {
                        matched.push((entry.th32ProcessID, exe_name));
                    }
                    if Process32NextW(snapshot, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snapshot);
        }
        matched
    }

    #[cfg(not(windows))]
    fn find_running_codex_processes() -> Vec<(u32, String)> {
        Vec::new()
    }

    /// 直接扫描 WindowsApps 寻找最新版 OpenAI.Codex（速度快且不依赖 PowerShell）
    fn scan_windows_apps_dir() -> Option<PathBuf> {
        let base = Path::new(r"C:\Program Files\WindowsApps");
        let entries = fs::read_dir(base).ok()?;
        let mut candidates: Vec<PathBuf> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with("OpenAI.Codex_") {
                    let exe = entry.path().join("app").join("ChatGPT.exe");
                    exe.exists().then_some(exe)
                } else {
                    None
                }
            })
            .collect();
        candidates.sort();
        candidates.pop()
    }

    /// 回退通过 PowerShell Get-AppxPackage 查询安装位置
    fn query_appx_package_location() -> Option<PathBuf> {
        let mut cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-Command",
            "(Get-AppxPackage OpenAI.Codex | Select-Object -First 1).InstallLocation",
        ]);
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let output = cmd.output().ok()?;
        let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if text.is_empty() {
            return None;
        }
        let exe = PathBuf::from(text).join("app").join("ChatGPT.exe");
        exe.exists().then_some(exe)
    }
}

impl ProcessController for WindowsProcessController {
    #[cfg(windows)]
    fn dashboard_running(&self) -> bool {
        use windows_sys::Win32::Foundation::{
            CloseHandle, GetLastError, ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE,
        };
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        };

        // 面板轮询不再每次启动 tasklist。快照创建或遍历失败则沿用原有查询。
        // SAFETY: 仅使用有效快照句柄，结构体大小按 Win32 要求填写，遍历结束后释放句柄。
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return self.is_codex_running();
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut ok = Process32FirstW(snapshot, &mut entry);
            while ok != 0 {
                if entry
                    .szExeFile
                    .iter()
                    .zip(b"ChatGPT.exe\0")
                    .all(|(&a, &b)| a == u16::from(b))
                {
                    break;
                }
                ok = Process32NextW(snapshot, &mut entry);
            }
            let failed = ok == 0 && GetLastError() != ERROR_NO_MORE_FILES;
            CloseHandle(snapshot);
            ok != 0 || (failed && self.is_codex_running())
        }
    }

    fn is_codex_running(&self) -> bool {
        Self::find_running_codex_processes()
            .iter()
            .any(|(_, name)| name.eq_ignore_ascii_case("ChatGPT.exe"))
    }

    fn has_any_codex_process(&self) -> bool {
        !Self::find_running_codex_processes().is_empty()
    }

    fn stop_codex_processes(&self) -> Result<(), String> {
        let running = Self::find_running_codex_processes();
        // 快速路径：若 Cockpit 切号前已将 Codex 彻底关停，0ms 直接跳过 taskkill 与硬睡眠（省 ~800ms）
        if running.is_empty() {
            return Ok(());
        }

        // 仅对实际存活的进程 PID 精确终止，避免顺序空跑 5 次 taskkill.exe
        for (pid, _) in &running {
            let mut cmd = Command::new("taskkill");
            cmd.args(["/PID", &pid.to_string(), "/F"]);
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);
            let _ = cmd.output();
        }

        // 最多等待 6 秒，使用 <0.5ms 纯 Win32 快照确认所有目标进程退出
        let deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < deadline {
            if Self::find_running_codex_processes().is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        // 短暂等待 Windows 回收 SQLite / Chromium 文件句柄
        thread::sleep(Duration::from_millis(150));
        Ok(())
    }

    fn resolve_codex_exe(&self) -> Option<PathBuf> {
        Self::scan_windows_apps_dir().or_else(Self::query_appx_package_location)
    }

    fn launch_codex_app(&self) -> Result<String, String> {
        if let Some(exe_path) = self.resolve_codex_exe() {
            let mut cmd = Command::new(&exe_path);
            if let Some(parent) = exe_path.parent() {
                cmd.current_dir(parent);
            }
            #[cfg(windows)]
            cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);

            if cmd.spawn().is_ok() {
                return Ok(exe_path.display().to_string());
            }
        }

        // 兜底通过 Windows AppsFolder 协议激活
        let mut fallback = Command::new("explorer.exe");
        fallback.arg(r"shell:AppsFolder\OpenAI.Codex_2p2nqsd0c76g0!App");
        #[cfg(windows)]
        fallback.creation_flags(DETACHED_PROCESS);
        fallback
            .spawn()
            .map_err(|e| format!("启动 Codex App 失败: {e}"))?;
        Ok("shell:AppsFolder\\OpenAI.Codex_2p2nqsd0c76g0!App".to_string())
    }

    fn open_folder(&self, dir: &Path) -> Result<(), String> {
        if !dir.exists() {
            fs::create_dir_all(dir).map_err(|e| format!("创建目录失败: {e}"))?;
        }
        Command::new("explorer.exe")
            .arg(dir)
            .spawn()
            .map_err(|e| format!("打开资源管理器失败: {e}"))?;
        Ok(())
    }
}

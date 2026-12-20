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
    fn is_codex_running(&self) -> bool {
        let mut cmd = Command::new("tasklist");
        cmd.args(["/FI", "IMAGENAME eq ChatGPT.exe", "/NH"]);
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        match cmd.output() {
            Ok(out) => String::from_utf8_lossy(&out.stdout).contains("ChatGPT.exe"),
            Err(_) => false,
        }
    }

    fn stop_codex_processes(&self) -> Result<(), String> {
        for pname in CODEX_PROCESS_NAMES {
            let mut cmd = Command::new("taskkill");
            cmd.args(["/IM", pname, "/F"]);
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);
            let _ = cmd.output();
        }

        // 最多等待 6 秒确保进程与文件句柄完全释放
        let deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < deadline {
            if !self.is_codex_running() {
                break;
            }
            thread::sleep(Duration::from_millis(250));
        }
        thread::sleep(Duration::from_millis(400));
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

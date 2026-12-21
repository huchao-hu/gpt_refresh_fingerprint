use super::{DesktopApp, Outcome, Presence};
use std::{mem::size_of, path::PathBuf, thread, time::Duration};
use windows::{
    core::{Error, Owned, Result as WinResult, BOOL, HSTRING, PWSTR},
    ApplicationModel::{Core::AppListEntry, Package},
    Management::Deployment::{PackageManager, PackageTypes},
    Win32::{
        Foundation::{ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, HWND, LPARAM},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
                TH32CS_SNAPPROCESS,
            },
            RemoteDesktop::ProcessIdToSessionId,
            Threading::{
                OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION,
            },
            WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GetForegroundWindow, GetWindow, GetWindowLongW, GetWindowTextLengthW,
            GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow,
            ShowWindowAsync, GWL_EXSTYLE, GW_OWNER, SW_RESTORE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        },
    },
};
use windows_future::{AsyncStatus, IAsyncOperation};

pub(super) struct Apartment;

impl Apartment {
    pub(super) fn init() -> Result<Self, String> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }
            .map_err(|e| format!("无法初始化 Windows 应用服务。{e}"))?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

pub(super) struct Desktop {
    package: Package,
    executable: String,
    session: u32,
    pending: Option<IAsyncOperation<bool>>,
}

fn codex_package() -> WinResult<Option<Package>> {
    let packages = PackageManager::new()?
        .FindPackagesByUserSecurityIdWithPackageTypes(&HSTRING::new(), PackageTypes::Main)?;
    Ok(packages
        .First()?
        .filter_map(|package| {
            let id = package.Id().ok()?;
            if id.Name().ok()? != "OpenAI.Codex" {
                return None;
            }
            let v = id.Version().ok()?;
            Some(((v.Major, v.Minor, v.Build, v.Revision), package))
        })
        .max_by_key(|(version, _)| *version)
        .map(|(_, package)| package))
}

fn main_entry(package: &Package) -> WinResult<Option<AppListEntry>> {
    let entries = package.GetAppListEntries()?;
    for index in 0..entries.Size()? {
        let entry = entries.GetAt(index)?;
        // 同一个包还有辅助程序，只使用主应用在开始菜单注册的入口。
        if entry.AppUserModelId()?.to_string().ends_with("!App") {
            return Ok(Some(entry));
        }
    }
    Ok(None)
}

fn session_id(pid: u32) -> WinResult<u32> {
    let mut session = 0;
    unsafe { ProcessIdToSessionId(pid, &mut session)? };
    Ok(session)
}

fn launch_error(error: Error) -> String {
    format!("Windows 无法打开 Codex App。{error}")
}

impl Desktop {
    pub(super) fn discover() -> Result<Self, String> {
        let package = codex_package()
            .map_err(|e| format!("无法查询 Codex App 的安装信息。{e}"))?
            .ok_or("未找到当前 Windows 用户安装的 Codex App。")?;
        let root = package.InstalledPath().map_err(launch_error)?;
        let executable = PathBuf::from(root.to_string())
            .join("app")
            .join("ChatGPT.exe");
        Ok(Self {
            package,
            executable: executable.to_string_lossy().into_owned(),
            session: session_id(std::process::id()).map_err(launch_error)?,
            pending: None,
        })
    }

    fn matches(&self, pid: u32) -> WinResult<bool> {
        if session_id(pid)? != self.session {
            return Ok(false);
        }
        // 只核对进程映像路径，避免误唤起同名的其他应用或命令行程序。
        let handle =
            unsafe { Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?) };
        let mut buffer = vec![0u16; 32768];
        let mut size = buffer.len() as u32;
        unsafe {
            QueryFullProcessImageNameW(
                *handle,
                PROCESS_NAME_WIN32,
                PWSTR(buffer.as_mut_ptr()),
                &mut size,
            )?;
        }
        Ok(String::from_utf16_lossy(&buffer[..size as usize])
            .eq_ignore_ascii_case(&self.executable))
    }

    fn processes(&self) -> WinResult<Vec<u32>> {
        let snapshot = unsafe { Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?) };
        let mut item = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ids = Vec::new();
        let mut current = unsafe { Process32FirstW(*snapshot, &mut item) };
        while current.is_ok() {
            let name = item.szExeFile.split(|&c| c == 0).next().unwrap_or_default();
            if name.len() == "ChatGPT.exe".len()
                && String::from_utf16_lossy(name).eq_ignore_ascii_case("ChatGPT.exe")
            {
                match self.matches(item.th32ProcessID) {
                    Ok(true) => ids.push(item.th32ProcessID),
                    Ok(false) => {}
                    // 进程可能在拍下快照后退出。其他错误不能当作未启动。
                    Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => {}
                    Err(e) => return Err(e),
                }
            }
            current = unsafe { Process32NextW(*snapshot, &mut item) };
        }
        if let Err(e) = current {
            if e.code() != ERROR_NO_MORE_FILES.to_hresult() {
                return Err(e);
            }
        }
        Ok(ids)
    }
}

struct WindowSearch {
    ids: Vec<u32>,
    found: Option<(HWND, u32)>,
}

unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> BOOL {
    // EnumWindows 同步回调，参数只在 inspect 的栈帧存活期间使用。
    let search = &mut *(param.0 as *mut WindowSearch);
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if search.found.is_none()
        && search.ids.contains(&pid)
        && IsWindowVisible(hwnd).as_bool()
        && GetWindow(hwnd, GW_OWNER).is_err()
        && GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) == 0
        && GetWindowTextLengthW(hwnd) > 0
    {
        search.found = Some((hwnd, pid));
    }
    BOOL(1)
}

impl DesktopApp for Desktop {
    type Window = (HWND, u32);

    fn inspect(&mut self) -> Result<Presence<Self::Window>, String> {
        if let Some(pending) = &self.pending {
            if pending.Status().map_err(launch_error)? != AsyncStatus::Started {
                if !pending.GetResults().map_err(launch_error)? {
                    return Err("Windows 未能启动 Codex App。".into());
                }
                self.pending = None;
            }
        }
        let ids = self
            .processes()
            .map_err(|e| format!("无法确认 Codex 是否在运行。{e}"))?;
        if ids.is_empty() {
            return Ok(Presence::Stopped);
        }
        let mut search = WindowSearch { ids, found: None };
        unsafe {
            EnumWindows(
                Some(visit),
                LPARAM(&mut search as *mut WindowSearch as isize),
            )
        }
        .map_err(|e| format!("无法查找 Codex 窗口。{e}"))?;
        Ok(search.found.map_or(Presence::Running, Presence::Window))
    }

    fn launch(&mut self) -> Result<(), String> {
        let entry = main_entry(&self.package)
            .map_err(launch_error)?
            .ok_or("未找到 Codex App 的主应用入口。")?;
        // 查找入口期间应用可能已经从其他地方打开。只在仍未运行时请求一次无参数启动。
        if self.processes().map_err(launch_error)?.is_empty() {
            self.pending = Some(entry.LaunchAsync().map_err(launch_error)?);
        }
        Ok(())
    }

    fn focus(&self, (hwnd, pid): Self::Window) -> Result<Outcome, String> {
        let mut requested = false;
        for step in 0..=12 {
            if step > 0 {
                thread::sleep(Duration::from_millis(25));
            }
            unsafe {
                let mut owner = 0;
                GetWindowThreadProcessId(hwnd, Some(&mut owner));
                if owner != pid || !IsWindowVisible(hwnd).as_bool() {
                    return Ok(Outcome::NoWindow);
                }
                // 窗口恢复是异步的。等最小化状态解除后再请求前台，不改变最大化窗口。
                if IsIconic(hwnd).as_bool() {
                    if step == 0 {
                        let _ = ShowWindowAsync(hwnd, SW_RESTORE);
                    }
                } else if GetForegroundWindow() == hwnd {
                    return Ok(Outcome::Foreground);
                } else if !requested {
                    let _ = SetForegroundWindow(hwnd);
                    requested = true;
                }
            }
        }
        Ok(Outcome::Background)
    }
}

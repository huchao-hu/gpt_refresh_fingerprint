//! 同一用户、同一桌面会话的单条本机消息管道。旧程序退出后才接收新主程序。
//! 限长、非阻塞；不可从消息中指定要执行的命令或操作的数据路径。
use super::super::{Home, R};
use serde::{de::DeserializeOwned, Serialize};
use std::{
    fs::{File, OpenOptions},
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Read, Write},
    os::windows::{
        ffi::OsStringExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        LocalFree, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, ERROR_SEM_TIMEOUT,
        INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
        SECURITY_SQOS_PRESENT,
    },
    System::{
        Pipes::*,
        RemoteDesktop::ProcessIdToSessionId,
        Threading::{
            OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        },
    },
};

const CAP: usize = 2048;
const MODE: u32 = PIPE_READMODE_MESSAGE | PIPE_NOWAIT;
fn error() -> io::Error {
    io::Error::last_os_error()
}
fn session(pid: u32) -> io::Result<u32> {
    let mut value = 0;
    // SAFETY: 输出参数为本地变量。
    if unsafe { ProcessIdToSessionId(pid, &mut value) } == 0 {
        Err(error())
    } else {
        Ok(value)
    }
}
fn name(home: &Home) -> io::Result<String> {
    let mut hash = DefaultHasher::new();
    home.fixed.hash(&mut hash);
    Ok(format!(
        r"\\.\pipe\AegisMove-{}-{:016x}",
        session(std::process::id())?,
        hash.finish()
    ))
}
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

pub(super) fn exists(home: &Home) -> bool {
    let Ok(path) = name(home) else { return false };
    // SAFETY: 以 NUL 结尾的临时路径仅在本次调用中使用。
    unsafe {
        WaitNamedPipeW(wide(&path).as_ptr(), 1) != 0
            || error().raw_os_error() == Some(ERROR_SEM_TIMEOUT as i32)
    }
}

pub(super) struct Process(OwnedHandle);
impl Process {
    pub fn peer(pid: u32) -> io::Result<Self> {
        if session(pid)? != session(std::process::id())? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        // SAFETY: 句柄只用于校验程序路径和等待退出，由 OwnedHandle 独占释放。
        let handle = unsafe {
            OpenProcess(
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            )
        };
        if handle.is_null() {
            return Err(error());
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        // SAFETY: 输出缓冲区包含 len 个 WCHAR。
        if unsafe {
            QueryFullProcessImageNameW(handle.as_raw_handle(), 0, buf.as_mut_ptr(), &mut len)
        } == 0
        {
            return Err(error());
        }
        let path = PathBuf::from(std::ffi::OsString::from_wide(&buf[..len as usize]));
        if path != std::env::current_exe()? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Self(handle))
    }
    pub fn exited(&self) -> io::Result<bool> {
        // SAFETY: 只检查已有进程句柄，不用 PID 是否存在推断进程归属。
        match unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(error()),
        }
    }
}

pub(super) struct Pipe(File);
impl Pipe {
    pub fn listen(home: &Home) -> io::Result<Self> {
        let path = wide(&name(home)?);
        let mut desc = null_mut();
        // SAFETY: 仅对象所有者可读写；禁止远程，连接时再核对会话及映像。
        unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide("D:P(A;;GA;;;OW)").as_ptr(),
                SDDL_REVISION_1,
                &mut desc,
                null_mut(),
            ) == 0
            {
                return Err(error());
            }
            let attr = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: desc,
                bInheritHandle: 0,
            };
            let h = CreateNamedPipeW(
                path.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                MODE | PIPE_TYPE_MESSAGE | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                8192,
                16384,
                50,
                &attr,
            );
            let err = error();
            LocalFree(desc);
            if h == INVALID_HANDLE_VALUE {
                return Err(err);
            }
            Ok(Self(File::from_raw_handle(h)))
        }
    }
    pub fn accept(&self) -> io::Result<Option<u32>> {
        let mut pid = 0;
        let h = self.0.as_raw_handle();
        // SAFETY: 同步、非阻塞模式，管道由本线程持有。
        unsafe {
            if ConnectNamedPipe(h, null_mut()) == 0 {
                let e = error();
                match e.raw_os_error().map(|n| n as u32) {
                    Some(ERROR_PIPE_CONNECTED) => {}
                    Some(ERROR_PIPE_LISTENING) => return Ok(None),
                    _ => return Err(e),
                }
            }
            if GetNamedPipeClientProcessId(h, &mut pid) == 0 || pid == 0 {
                return Ok(None);
            }
        }
        Ok(Some(pid))
    }
    pub fn disconnect(&self) {
        // SAFETY: 服务端复用同一实例，旧连接剩余数据不传给下一次启动。
        unsafe {
            DisconnectNamedPipe(self.0.as_raw_handle());
        }
    }
    pub fn open(home: &Home, child: Option<u32>, timeout: Duration) -> io::Result<Self> {
        let path = name(home)?;
        let start = Instant::now();
        let file = loop {
            match OpenOptions::new()
                .read(true)
                .write(true)
                .security_qos_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
                .open(&path)
            {
                Ok(f) => break f,
                Err(_) if start.elapsed() < timeout => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(e) => return Err(e),
            }
        };
        let mut pid = 0;
        // SAFETY: file 未关闭。读写均为非阻塞消息，不在文件操作中等待进度窗口。
        unsafe {
            if GetNamedPipeServerProcessId(file.as_raw_handle(), &mut pid) == 0
                || SetNamedPipeHandleState(file.as_raw_handle(), &MODE, null(), null()) == 0
            {
                return Err(error());
            }
        }
        if child.is_some_and(|p| p != pid) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Process::peer(pid)?;
        Ok(Self(file))
    }
    pub fn send(&self, value: &impl Serialize) -> io::Result<()> {
        let data = serde_json::to_vec(value)?;
        if data.len() > CAP {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if (&self.0).write(&data)? != data.len() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(())
    }
    pub fn read<T: DeserializeOwned>(&self) -> io::Result<Option<T>> {
        // 非阻塞管道暂时为空时 File::read 也可能返回 0。先查询可读字节，
        // 将正常空闲和真正的管道关闭分开。每个端点都只有一个读取者。
        let mut available = 0;
        // SAFETY: 只查询所持管道，输出为栈上 DWORD，不读取消息内容。
        if unsafe {
            PeekNamedPipe(
                self.0.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        } == 0
        {
            return Err(error());
        }
        if available == 0 {
            return Ok(None);
        }
        let mut buf = [0u8; CAP];
        match (&self.0).read(&mut buf) {
            Ok(0) => Err(io::ErrorKind::BrokenPipe.into()),
            Ok(n) => Ok(Some(serde_json::from_slice(&buf[..n])?)),
            Err(e) if e.raw_os_error() == Some(ERROR_NO_DATA as i32) => Ok(None),
            Err(e) => Err(e),
        }
    }
    pub fn wait<T: DeserializeOwned>(&self, timeout: Duration) -> R<T> {
        let start = Instant::now();
        while start.elapsed() < timeout {
            match self.read() {
                Ok(Some(v)) => return Ok(v),
                Ok(None) => std::thread::sleep(Duration::from_millis(8)),
                Err(_) => break,
            }
        }
        Err("迁移进度窗口未就绪，请重试".into())
    }
}

//! 复制只交给系统剪贴板。界面在读取完成后再次核对当前页面、账号和隐私状态。
use super::{decrypt, random, Database, Restrictions, SkipReason, R};
use std::{
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};
#[cfg(windows)]
use windows::{
    core::HSTRING,
    ApplicationModel::DataTransfer::{Clipboard, ClipboardContentOptions, DataPackage},
    Win32::UI::WindowsAndMessaging::GetForegroundWindow,
};

const COPY_TIMEOUT: Duration = Duration::from_secs(5);

// 同一窗口只留最近一次点击的一个密文字段。票据不携带资料，取消和写入都会消费票据。
#[derive(Default)]
pub(in crate::gpt) struct CopySlot(Mutex<Option<Pending>>);

struct Pending {
    ticket: String,
    created: Instant,
    id: String,
    field: String,
    encrypted: String,
}

impl CopySlot {
    pub fn prepare(
        &self,
        path: &Path,
        restrictions: &Restrictions,
        id: String,
        field: String,
    ) -> R<String> {
        if restrictions.skip(&id) == Some(SkipReason::Damaged) {
            return Err("账号资料异常，已隔离".into());
        }
        let encrypted = Database::encrypted_copy_field(path, &id, &field)?;
        let ticket = random()?;
        *self.0.lock().map_err(|_| "复制失败")? = Some(Pending {
            ticket: ticket.clone(),
            created: Instant::now(),
            id,
            field,
            encrypted,
        });
        Ok(ticket)
    }

    pub fn finish(
        &self,
        restrictions: &Restrictions,
        ticket: &str,
        commit: bool,
        write: impl FnOnce(&str) -> R<()>,
    ) -> R<()> {
        let item = self
            .0
            .lock()
            .map_err(|_| "复制失败")?
            .take_if(|item| item.ticket == ticket)
            .ok_or("复制请求已过期")?;
        if !commit {
            return Ok(());
        }
        if item.created.elapsed() > COPY_TIMEOUT
            || restrictions.skip(&item.id) == Some(SkipReason::Damaged)
        {
            return Err("复制请求已失效".into());
        }
        let bytes = decrypt(&item.id, &item.field, &item.encrypted)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| "无法读取资料")?;
        write(text)
    }
}

// WebView 不接收密码和密钥。请求 Windows 不将本次复制加入剪贴板历史或跨设备同步。
#[cfg(windows)]
fn package(text: &HSTRING) -> windows::core::Result<(DataPackage, ClipboardContentOptions)> {
    let options = ClipboardContentOptions::new()?;
    options.SetIsAllowedInHistory(false)?;
    options.SetIsRoamable(false)?;
    let data = DataPackage::new()?;
    data.SetText(text)?;
    Ok((data, options))
}

#[cfg(windows)]
pub(in crate::gpt) fn write(window: &tauri::WebviewWindow, text: &str) -> R<()> {
    let text = HSTRING::from(text);
    let main = window.clone();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let queued = Instant::now();
    window
        .run_on_main_thread(move || {
            // WebView2 子窗口可持有键盘焦点，核对宿主窗口是否仍在前台。
            let foreground = unsafe { GetForegroundWindow() };
            let ok = !foreground.0.is_null()
                && main.hwnd().is_ok_and(|hwnd| hwnd.0 == foreground.0)
                && queued.elapsed() < COPY_TIMEOUT
                && package(&text)
                    .and_then(|(data, options)| Clipboard::SetContentWithOptions(&data, &options))
                    .unwrap_or(false);
            let _ = tx.send(ok);
        })
        .map_err(|_| "复制失败")?;
    if rx.recv_timeout(COPY_TIMEOUT) == Ok(true) {
        Ok(())
    } else {
        Err("无法写入剪贴板".into())
    }
}

#[cfg(not(windows))]
pub(in crate::gpt) fn write(_: &tauri::WebviewWindow, _: &str) -> R<()> {
    Err("当前系统不支持复制受保护的资料".into())
}

#[cfg(all(test, windows))]
#[test]
fn windows_copy_package_is_local_and_preserves_the_exact_text() {
    use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
    // 在内存里读取即将交给系统的数据包，不覆盖用户剪贴板。
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.unwrap();
    {
        let sample = " 测试内容 🔑 ";
        let (data, options) = package(&sample.into()).unwrap();
        assert!(!options.IsRoamable().unwrap());
        assert!(!options.IsAllowedInHistory().unwrap());
        let text = data
            .GetView()
            .unwrap()
            .GetTextAsync()
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(text.to_string(), sample);
    }
    unsafe { RoUninitialize() };
}

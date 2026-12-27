//! 临时进度进程使用原生窗口，不初始化 WebView、托盘或数据库。
//! GDI 绘制和窗口状态只在消息线程上访问，后台只收发进度摘要和用户操作。
use super::{Action, View, LABELS};
use std::{
    cell::{Cell, RefCell},
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
    sync::mpsc::{Receiver, Sender, TryRecvError},
};
use windows_sys::{
    core::w,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED},
            HiDpi::*,
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus},
            WindowsAndMessaging::*,
        },
    },
};

const WIDTH: i32 = 498;
const HEIGHT: i32 = 442;
const PRIMARY: i32 = 101;
const LATER: i32 = 102;

struct Window {
    views: Receiver<View>,
    actions: Sender<Action>,
    view: RefCell<View>,
    dpi: Cell<i32>,
    pending: Cell<bool>,
    painted: Cell<bool>,
}

fn px(dpi: i32, n: i32) -> i32 {
    (dpi * n + 48) / 96
}

pub(super) fn focus(pid: u32) -> bool {
    // SAFETY: 只唤回当前迁移进程的窗口，多个用户或多个安装互不干扰。
    unsafe {
        let mut hwnd = null_mut();
        loop {
            hwnd = FindWindowExW(null_mut(), hwnd, w!("CodexAegisMigrationProgress"), null());
            if hwnd.is_null() {
                return false;
            }
            let mut owner = 0;
            GetWindowThreadProcessId(hwnd, &mut owner);
            if owner == pid {
                return SetForegroundWindow(hwnd) != 0;
            }
        }
    }
}

pub(super) fn run(views: Receiver<View>, actions: Sender<Action>) -> Result<(), String> {
    let ui = Window {
        views,
        actions,
        view: RefCell::new(View {
            attempt: 0,
            title: "正在准备迁移".into(),
            note: "请保持磁盘连接，程序将在迁移后自动重启。".into(),
            elapsed_ms: 0,
            rows: std::array::from_fn(|i| if i == 0 { "准备中" } else { "待执行" }.into()),
            completed: [false; 6],
            active: 0,
            action: None,
            failed: false,
        }),
        dpi: Cell::new(96),
        pending: Cell::new(false),
        painted: Cell::new(false),
    };
    // SAFETY: ui 在消息线程栈上，窗口销毁并清除关联之前一直有效。
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let module = GetModuleHandleW(null());
        let class = WNDCLASSW {
            hInstance: module,
            // Tauri 构建时嵌入的应用图标，资源 ID 为 32512。
            hIcon: LoadIconW(module, IDI_APPLICATION),
            lpfnWndProc: Some(procedure),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: w!("CodexAegisMigrationProgress"),
            ..zeroed()
        };
        if RegisterClassW(&class) == 0 {
            return Err("无法创建迁移进度窗口".into());
        }
        let mut pos = zeroed::<POINT>();
        GetCursorPos(&mut pos);
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            class.lpszClassName,
            w!("迁移应用数据 · Codex Aegis"),
            WS_POPUP | WS_CLIPCHILDREN,
            pos.x,
            pos.y,
            1,
            1,
            null_mut(),
            null_mut(),
            class.hInstance,
            null(),
        );
        let result = if hwnd.is_null() {
            Err("无法打开迁移进度窗口".into())
        } else {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &ui as *const Window as isize);
            let result = ui.messages(hwnd);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DestroyWindow(hwnd);
            result
        };
        UnregisterClassW(class.lpszClassName, class.hInstance);
        result
    }
}

impl Window {
    unsafe fn messages(&self, hwnd: HWND) -> Result<(), String> {
        for id in [PRIMARY, LATER] {
            if CreateWindowExW(
                0,
                w!("BUTTON"),
                null(),
                WS_CHILD | WS_TABSTOP | BS_OWNERDRAW as u32,
                0,
                0,
                1,
                1,
                hwnd,
                id as HMENU,
                GetModuleHandleW(null()),
                null(),
            )
            .is_null()
            {
                return Err("无法创建迁移操作按钮".into());
            }
        }
        self.layout(hwnd, GetDpiForWindow(hwnd) as i32, None);
        // 只在收到消息时重绘。使用窗口定时器，拖动窗口时也能收到状态和退出通知。
        if SetTimer(hwnd, 1, 60, None) == 0 {
            return Err("无法接收迁移进度".into());
        }
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        if !self.painted.get() || IsWindowVisible(hwnd) == 0 {
            return Err("无法显示迁移进度".into());
        }
        self.actions
            .send(Action::Shown)
            .map_err(|_| "迁移任务已结束")?;
        let mut msg = zeroed::<MSG>();
        loop {
            match GetMessageW(&mut msg, null_mut(), 0, 0) {
                -1 => return Err("无法读取进度窗口消息".into()),
                0 => return Ok(()),
                _ => {}
            }
            if msg.message == WM_KEYDOWN && msg.wParam == 13 && GetFocus() != hwnd {
                SendMessageW(msg.hwnd, BM_CLICK, 0, 0);
            } else if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    unsafe fn layout(&self, hwnd: HWND, dpi: i32, suggested: Option<RECT>) {
        let monitor = match suggested {
            Some(r) => MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST),
            None => MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
        };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..zeroed()
        };
        GetMonitorInfoW(monitor, &mut info);
        let work = info.rcWork;
        let w = work.right - work.left;
        let h = work.bottom - work.top;
        let dpi = dpi.min(w * 96 / WIDTH).min(h * 96 / HEIGHT).max(60);
        self.dpi.set(dpi);
        let p = |n| px(dpi, n);
        let (width, height) = (p(WIDTH), p(HEIGHT));
        let (x, y) = match suggested {
            Some(r) => (r.left, r.top),
            None => (work.left + (w - width) / 2, work.top + (h - height) / 2),
        };
        SetWindowPos(
            hwnd,
            null_mut(),
            x,
            y,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        let corners = CreateRoundRectRgn(0, 0, width + 1, height + 1, p(26), p(26));
        if !corners.is_null() && SetWindowRgn(hwnd, corners, 1) == 0 {
            // 成功时系统接管区域，只有失败时需要自行释放。
            DeleteObject(corners);
        }
        MoveWindow(GetDlgItem(hwnd, PRIMARY), p(355), p(392), p(122), p(34), 1);
        MoveWindow(GetDlgItem(hwnd, LATER), p(250), p(392), p(95), p(34), 1);
        InvalidateRect(hwnd, null(), 0);
    }

    unsafe fn update(&self, hwnd: HWND) {
        let mut changed = false;
        let mut buttons = false;
        loop {
            match self.views.try_recv() {
                Ok(v) => {
                    // 进程创建立即失败时，两次展示的动作都为重试，但新一轮要重新启用按钮。
                    let previous = self.view.borrow();
                    buttons |= previous.action != v.action || previous.attempt != v.attempt;
                    drop(previous);
                    self.view.replace(v);
                    changed = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    PostQuitMessage(0);
                    return;
                }
            }
        }
        if buttons {
            self.pending.set(false);
            let action = self.view.borrow().action;
            for (id, label) in [
                (PRIMARY, action),
                (
                    LATER,
                    (action == Some(Action::Retry)).then_some(Action::Close),
                ),
            ] {
                let child = GetDlgItem(hwnd, id);
                let caption = match label {
                    Some(Action::Cancel) => w!("取消迁移"),
                    Some(Action::Retry) => w!("重新打开应用"),
                    Some(Action::Close) if id == LATER => w!("稍后处理"),
                    Some(Action::Close) => w!("关闭"),
                    _ => null(),
                };
                if !caption.is_null() {
                    SetWindowTextW(child, caption);
                    EnableWindow(child, 1);
                    ShowWindow(child, SW_SHOWNA);
                    InvalidateRect(child, null(), 0);
                } else {
                    ShowWindow(child, SW_HIDE);
                }
            }
        }
        if changed {
            InvalidateRect(hwnd, null(), 0);
        }
    }

    unsafe fn click(&self, hwnd: HWND, id: i32) {
        let selected = {
            let view = self.view.borrow();
            match (id, view.action) {
                (PRIMARY, Some(Action::Cancel)) => Action::Cancel,
                (PRIMARY, Some(Action::Retry)) if view.failed => Action::Retry,
                (_, Some(Action::Close | Action::Retry)) if view.failed => Action::Close,
                _ => return,
            }
        };
        if self.pending.replace(true) {
            return;
        }
        SetFocus(hwnd);
        EnableWindow(GetDlgItem(hwnd, PRIMARY), 0);
        EnableWindow(GetDlgItem(hwnd, LATER), 0);
        if self.actions.send(selected).is_err() {
            PostQuitMessage(0);
        }
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: run 仅在此线程绑定 Window，共享引用允许 Win32 同步重入。
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Window;
    let Some(ui) = ptr.as_ref() else {
        return DefWindowProcW(hwnd, msg, w, l);
    };
    match msg {
        WM_TIMER => ui.update(hwnd),
        WM_DESTROY => PostQuitMessage(0),
        WM_CLOSE => ui.click(hwnd, LATER),
        WM_COMMAND if (w == PRIMARY as usize || w == LATER as usize) && l != 0 => {
            ui.click(hwnd, w as i32)
        }
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: l as i16 as i32,
                y: (l >> 16) as i16 as i32,
            };
            ScreenToClient(hwnd, &mut pt);
            return if pt.y < px(ui.dpi.get(), 54) {
                HTCAPTION
            } else {
                HTCLIENT
            } as LRESULT;
        }
        WM_DPICHANGED if l != 0 => ui.layout(hwnd, w as u16 as i32, Some(*(l as *const RECT))),
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            let mut ps = zeroed::<PAINTSTRUCT>();
            let dc = BeginPaint(hwnd, &mut ps);
            if !dc.is_null() && paint(dc, ui.dpi.get(), &ui.view.borrow()) {
                ui.painted.set(true);
            }
            EndPaint(hwnd, &ps);
        }
        WM_DRAWITEM if l != 0 && (w == PRIMARY as usize || w == LATER as usize) => {
            let item = &*(l as *const DRAWITEMSTRUCT);
            draw_button(item, ui.dpi.get());
            return 1;
        }
        _ => return DefWindowProcW(hwnd, msg, w, l),
    }
    0
}

const TEXT: u32 = 0xeaf2fc;
const MUTED: u32 = 0xaabbd1;
const GREEN: u32 = 0x61dba8;
const BLUE: u32 = 0x7fc5ff;
const AMBER: u32 = 0xf7c579;

fn color(rgb: u32) -> u32 {
    rgb.swap_bytes() >> 8
}

// 每次绘制只需要三种字号，共用系统画刷。所有 GDI 资源在本次绘制结束后释放。
struct Canvas {
    dc: HDC,
    dpi: i32,
    saved: i32,
    fonts: [HFONT; 3],
}

impl Canvas {
    unsafe fn new(dc: HDC, dpi: i32) -> Self {
        let saved = SaveDC(dc);
        SelectObject(dc, GetStockObject(NULL_PEN));
        SelectObject(dc, GetStockObject(DC_BRUSH));
        SetBkMode(dc, TRANSPARENT as i32);
        let fonts = [12, 13, 16].map(|size| {
            CreateFontW(
                -px(dpi, size),
                0,
                0,
                0,
                if size == 16 { 600 } else { 400 },
                0,
                0,
                0,
                DEFAULT_CHARSET.into(),
                0,
                0,
                CLEARTYPE_QUALITY.into(),
                0,
                w!("Microsoft YaHei UI"),
            )
        });
        Self {
            dc,
            dpi,
            saved,
            fonts,
        }
    }
    fn rect(&self, [x, y, w, h]: [i32; 4]) -> RECT {
        let p = |n| px(self.dpi, n);
        RECT {
            left: p(x),
            top: p(y),
            right: p(x + w),
            bottom: p(y + h),
        }
    }
    unsafe fn fill(&self, rect: [i32; 4], radius: i32, rgb: u32) {
        let r = self.rect(rect);
        let diameter = px(self.dpi, 2 * radius);
        SetDCBrushColor(self.dc, color(rgb));
        if radius == 0 {
            FillRect(self.dc, &r, GetStockObject(DC_BRUSH));
        } else {
            RoundRect(
                self.dc, r.left, r.top, r.right, r.bottom, diameter, diameter,
            );
        }
    }
    unsafe fn text(&self, text: &str, rect: [i32; 4], font: usize, rgb: u32, flags: u32) {
        // 进度窗口只绘制短标签和有限行数的提示，避免每一帧逐个标签分配堆内存。
        let mut chars = [0u16; 256];
        let mut len = 0;
        for unit in text.encode_utf16().take(chars.len()) {
            chars[len] = unit;
            len += 1;
        }
        SelectObject(self.dc, self.fonts[font]);
        SetTextColor(self.dc, color(rgb));
        let style = if flags & DT_WORDBREAK == 0 {
            DT_SINGLELINE | DT_VCENTER
        } else {
            0
        };
        DrawTextW(
            self.dc,
            chars.as_ptr(),
            len as i32,
            &mut self.rect(rect),
            flags | style | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
    }
    unsafe fn draw(&self, v: &View) {
        let accent = if v.failed { AMBER } else { BLUE };
        self.fill([0, 0, WIDTH, HEIGHT], 0, 0x334054);
        self.fill([1, 1, WIDTH - 2, HEIGHT - 2], 13, 0x111927);
        self.fill([21, 16, 24, 24], 6, 0x1c3a59);
        self.text("⇄", [21, 16, 24, 24], 2, BLUE, DT_CENTER);
        self.text("迁移应用数据", [55, 0, 246, 54], 2, TEXT, 0);
        let seconds = v.elapsed_ms / 1000;
        self.text(
            &format!("已用时 {seconds} 秒"),
            [305, 0, 172, 54],
            0,
            MUTED,
            DT_RIGHT,
        );
        self.fill([1, 54, WIDTH - 2, 1], 0, 0x2b394c);
        self.text(&v.title, [21, 63, 335, 36], 2, TEXT, 0);
        let completed = v.completed.iter().filter(|&&done| done).count();
        self.text(
            &format!("已完成 {completed} / 6 步"),
            [358, 63, 119, 36],
            0,
            accent,
            DT_RIGHT,
        );
        for (i, label) in LABELS.iter().enumerate() {
            let y = 123 + 36 * i as i32;
            let (bar, badge, ink, symbol) = if v.completed[i] {
                (0x4bc9a2, 0x163b39, GREEN, "✓")
            } else if i < v.active {
                (AMBER, 0x3d3327, AMBER, "–")
            } else if i == v.active {
                let (bg, mark) = if v.failed {
                    (0x3d3327, "!")
                } else {
                    (0x1d3554, "●")
                };
                self.fill([21, y, 456, 34], 8, bg);
                (accent, bg, accent, mark)
            } else {
                (0x2a394e, 0x263347, MUTED, ["1", "2", "3", "4", "5", "6"][i])
            };
            self.fill([21 + i as i32 * 77, 104, 71, 5], 2, bar);
            self.fill([30, y + 7, 20, 20], 10, badge);
            self.text(symbol, [30, y + 7, 20, 20], 1, ink, DT_CENTER);
            self.text(
                label,
                [60, y, 172, 34],
                1,
                if i <= v.active { TEXT } else { MUTED },
                0,
            );
            self.text(&v.rows[i], [233, y, 234, 34], 0, ink, DT_RIGHT);
        }
        self.fill([1, 350, 496, 76], 0, 0x152237);
        self.fill([1, 415, 496, 26], 12, 0x152237);
        self.fill([1, 350, 496, 1], 0, 0x2b394c);
        self.text("ⓘ", [18, 357, 20, 22], 1, accent, DT_CENTER);
        let h = if v.action.is_some() { 34 } else { 72 };
        self.text(
            &v.note,
            [44, 360, 432, h],
            0,
            if v.failed { AMBER } else { 0xbcd1ec },
            DT_WORDBREAK,
        );
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: 先复原原始字体，避免删除仍被 DC 选中的对象。
        unsafe {
            RestoreDC(self.dc, self.saved);
            for font in self.fonts {
                if !font.is_null() {
                    DeleteObject(font);
                }
            }
        }
    }
}

unsafe fn paint(screen: HDC, dpi: i32, view: &View) -> bool {
    let (width, height) = (px(dpi, WIDTH), px(dpi, HEIGHT));
    let dc = CreateCompatibleDC(screen);
    if dc.is_null() {
        return false;
    }
    let bitmap = CreateCompatibleBitmap(screen, width, height);
    if bitmap.is_null() {
        DeleteDC(dc);
        return false;
    }
    let old = SelectObject(dc, bitmap);
    Canvas::new(dc, dpi).draw(view);
    let ok = BitBlt(screen, 0, 0, width, height, dc, 0, 0, SRCCOPY);
    SelectObject(dc, old);
    DeleteObject(bitmap);
    DeleteDC(dc);
    ok != 0
}

unsafe fn draw_button(item: &DRAWITEMSTRUCT, dpi: i32) {
    let c = Canvas::new(item.hDC, dpi);
    let width = if item.CtlID == PRIMARY as u32 {
        122
    } else {
        95
    };
    let mut title = [0u16; 32];
    let count = GetWindowTextW(item.hwndItem, title.as_mut_ptr(), title.len() as i32);
    let text = String::from_utf16_lossy(&title[..count as usize]);
    let bg = if item.itemState & ODS_DISABLED != 0 {
        0x334154
    } else if item.itemState & ODS_SELECTED != 0 {
        0x204a7c
    } else if text == "重新打开应用" {
        0x1565ad
    } else {
        0x293e58
    };
    c.fill([0, 0, width, 34], 0, 0x152237);
    c.fill([0, 0, width, 34], 7, bg);
    c.text(&text, [0, 0, width, 34], 1, TEXT, DT_CENTER);
    if item.itemState & ODS_FOCUS != 0 {
        DrawFocusRect(item.hDC, &c.rect([4, 4, width - 8, 26]));
    }
}

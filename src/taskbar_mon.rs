//! 原生 Win32 GDI 任务栏嵌入监控窗口（WS_CHILD 挂载于 Shell_TrayWnd，兼容 Win10 / Win11 23H2 / 26H2）。
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;

use eframe::egui::{self, Color32};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreateSolidBrush,
    DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetTextExtentPoint32W, SelectObject,
    SetBkMode, SetTextColor, CLEARTYPE_QUALITY, DT_LEFT, DT_NOCLIP, DT_SINGLELINE, DT_VCENTER,
    PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, FindWindowExW, FindWindowW, GetClientRect, GetCursorPos, GetMessageW,
    GetWindowRect, IsWindowVisible, LoadCursorW, PostMessageW, RegisterClassW,
    SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, TrackPopupMenu, TranslateMessage,
    EVENT_SYSTEM_FOREGROUND, HWND_TOPMOST, IDC_ARROW, MF_SEPARATOR, MF_STRING, MSG, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOW, TPM_BOTTOMALIGN, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, WINEVENT_OUTOFCONTEXT, WM_APP, WM_LBUTTONUP, WM_PAINT, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

use crate::sysutil::wide;
use crate::taskbar_hook;

const WM_SYNC_VISIBLE: u32 = WM_APP + 1;

static VISIBLE: AtomicBool = AtomicBool::new(true);
static MENU_OPEN: AtomicBool = AtomicBool::new(false);
static CLEAN_REQ: AtomicBool = AtomicBool::new(false);
static CLEAN_FEEDBACK_TICKS: AtomicU64 = AtomicU64::new(0);
static SHOW_MAIN_REQ: AtomicBool = AtomicBool::new(false);
static HIDE_MON_REQ: AtomicBool = AtomicBool::new(false);

static MEM_PCT: AtomicU32 = AtomicU32::new(0);
static CPU_PCT: AtomicU32 = AtomicU32::new(0);
static NET_UP_BITS: AtomicU64 = AtomicU64::new(0);
static NET_DN_BITS: AtomicU64 = AtomicU64::new(0);

// COLORREF (0x00BBGGRR)
static COL_MEM: AtomicU32 = AtomicU32::new(0x00F8_BD38);
static COL_CPU: AtomicU32 = AtomicU32::new(0x005E_C522);
static COL_UP: AtomicU32 = AtomicU32::new(0x0015_CCFA);
static COL_DN: AtomicU32 = AtomicU32::new(0x00EE_D322);

static MON_HWND: AtomicU64 = AtomicU64::new(0);
static EGUI_CTX: OnceLock<egui::Context> = OnceLock::new();
static STARTED: AtomicBool = AtomicBool::new(false);
static SNIP_ACTIVE: AtomicBool = AtomicBool::new(false);
static LEFT_COL_W: AtomicU32 = AtomicU32::new(72);

pub fn set_snip_active(active: bool) {
    SNIP_ACTIVE.store(active, Ordering::Release);
}

fn to_colorref(c: Color32) -> u32 {
    (c.r() as u32) | ((c.g() as u32) << 8) | ((c.b() as u32) << 16)
}

pub fn update_data(mem_pct: u32, cpu_pct: u32, net_up: f64, net_dn: f64) {
    MEM_PCT.store(mem_pct, Ordering::Relaxed);
    CPU_PCT.store(cpu_pct, Ordering::Relaxed);
    NET_UP_BITS.store(net_up.to_bits(), Ordering::Relaxed);
    NET_DN_BITS.store(net_dn.to_bits(), Ordering::Relaxed);
}

pub fn update_colors(mem: Color32, cpu: Color32, up: Color32, dn: Color32) {
    COL_MEM.store(to_colorref(mem), Ordering::Relaxed);
    COL_CPU.store(to_colorref(cpu), Ordering::Relaxed);
    COL_UP.store(to_colorref(up), Ordering::Relaxed);
    COL_DN.store(to_colorref(dn), Ordering::Relaxed);
}

pub fn set_visible(on: bool) {
    VISIBLE.store(on, Ordering::Release);
    let h = MON_HWND.load(Ordering::Acquire) as HWND;
    if !h.is_null() {
        unsafe {
            PostMessageW(h, WM_SYNC_VISIBLE, if on { 1 } else { 0 }, 0);
        }
    }
}

pub fn take_requests() -> (bool, bool, bool) {
    (
        CLEAN_REQ.swap(false, Ordering::AcqRel),
        SHOW_MAIN_REQ.swap(false, Ordering::AcqRel),
        HIDE_MON_REQ.swap(false, Ordering::AcqRel),
    )
}

/// 在点击任务栏时立即异步置顶，尽量缩短被任务栏压住的瞬间闪烁。
pub fn raise_async() {
    if !VISIBLE.load(Ordering::Relaxed)
        || MENU_OPEN.load(Ordering::Relaxed)
        || SNIP_ACTIVE.load(Ordering::Acquire)
    {
        return;
    }
    let h = MON_HWND.load(Ordering::Acquire) as HWND;
    if !h.is_null() {
        unsafe {
            SetWindowPos(
                h,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                    | windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                    | SWP_NOACTIVATE
                    | windows_sys::Win32::UI::WindowsAndMessaging::SWP_ASYNCWINDOWPOS,
            );
        }
    }
}

pub fn start(ctx: egui::Context, initial_visible: bool) {
    let _ = EGUI_CTX.set(ctx);
    VISIBLE.store(initial_visible, Ordering::Release);
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let cls_name = wide("WinBoxTaskbarMon");
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: std::ptr::null_mut(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: cls_name.as_ptr(),
        };
        RegisterClassW(&wc);

        let style = WS_POPUP | if initial_visible { WS_VISIBLE } else { 0 };
        let ex_style = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(
            ex_style,
            cls_name.as_ptr(),
            wide("WinBox任务栏监控").as_ptr(),
            style,
            0,
            0,
            170,
            40,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return;
        }
        MON_HWND.store(hwnd as u64, Ordering::Release);
        SetTimer(hwnd, 1, 500, None);
        sync_position(hwnd);

        let ev_hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            std::ptr::null_mut(),
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if !ev_hook.is_null() {
            UnhookWinEvent(ev_hook);
        }
        DestroyWindow(hwnd);
    });
}

unsafe extern "system" fn win_event_proc(
    _hook: *mut core::ffi::c_void,
    _event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    if !VISIBLE.load(Ordering::Relaxed)
        || MENU_OPEN.load(Ordering::Relaxed)
        || SNIP_ACTIVE.load(Ordering::Acquire)
    {
        return;
    }
    let h = MON_HWND.load(Ordering::Acquire) as HWND;
    if !h.is_null() {
        SetWindowPos(
            h,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

fn format_speed(bytes_per_sec: f64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const KB: f64 = 1024.0;
    if bytes_per_sec >= MB {
        format!("{:.2} MB/s", bytes_per_sec / MB)
    } else {
        format!("{:.1} KB/s", bytes_per_sec / KB)
    }
}

unsafe fn create_ui_font(height: i32) -> *mut core::ffi::c_void {
    let face = wide("Microsoft YaHei UI");
    CreateFontW(
        height,
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        1,
        0,
        0,
        CLEARTYPE_QUALITY as u32,
        0,
        face.as_ptr(),
    )
}

unsafe fn measure_text_w(hdc: *mut core::ffi::c_void, text: &str) -> i32 {
    let w = wide(text);
    let mut sz = std::mem::zeroed();
    let len = (w.len().saturating_sub(1)) as i32;
    GetTextExtentPoint32W(hdc, w.as_ptr(), len, &mut sz);
    sz.cx
}

unsafe fn sync_position(hwnd: HWND) {
    if !VISIBLE.load(Ordering::Relaxed) {
        return;
    }
    let tray_cls = wide("Shell_TrayWnd");
    let tray = FindWindowW(tray_cls.as_ptr(), std::ptr::null());
    if tray.is_null() || IsWindowVisible(tray) == 0 {
        return;
    }
    let notify_cls = wide("TrayNotifyWnd");
    let notify = FindWindowExW(tray, std::ptr::null_mut(), notify_cls.as_ptr(), std::ptr::null());
    if notify.is_null() {
        return;
    }
    let mut tr: RECT = std::mem::zeroed();
    let mut nr: RECT = std::mem::zeroed();
    if GetWindowRect(tray, &mut tr) == 0 || GetWindowRect(notify, &mut nr) == 0 {
        return;
    }
    let dpi = windows_sys::Win32::UI::HiDpi::GetDpiForWindow(tray);
    let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };

    let hdc = windows_sys::Win32::Graphics::Gdi::GetDC(hwnd);
    let font = create_ui_font(-(14.5 * scale).round() as i32);
    let old_f = SelectObject(hdc, font);
    // 用固定宽度的占位文本计算列宽，避免数值位数变化导致任务栏整体宽度抖动
    let wl = measure_text_w(hdc, "内存: 100%") + (4.0 * scale).round() as i32;
    let wr = measure_text_w(hdc, "↓ 999.9 KB/s") + (8.0 * scale).round() as i32;
    SelectObject(hdc, old_f);
    DeleteObject(font);
    windows_sys::Win32::Graphics::Gdi::ReleaseDC(hwnd, hdc);

    LEFT_COL_W.store(wl as u32, Ordering::Relaxed);
    let total_w = wl + wr;
    let tray_h = tr.bottom - tr.top;
    let h = ((44.0 * scale).round() as i32).min(tray_h - 2).max(28);
    let abs_x = (nr.left - total_w - (8.0 * scale).round() as i32).max(tr.left);
    let abs_y = tr.top + ((tray_h - h) / 2).max(0);
    let z_flags = if SNIP_ACTIVE.load(Ordering::Acquire) {
        SWP_NOACTIVATE | windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
    } else {
        SWP_NOACTIVATE
    };
    SetWindowPos(hwnd, HWND_TOPMOST, abs_x, abs_y, total_w, h, z_flags);
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn format_mem_label() -> String {
    let t = CLEAN_FEEDBACK_TICKS.load(Ordering::Relaxed);
    if t > 0 && now_ms().saturating_sub(t) < 2000 {
        format!("已清理 {}%", MEM_PCT.load(Ordering::Relaxed))
    } else {
        format!("内存: {}%", MEM_PCT.load(Ordering::Relaxed))
    }
}

unsafe fn paint_mon(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        EndPaint(hwnd, &ps);
        return;
    }

    let mem_dc = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let old_bmp = SelectObject(mem_dc, bmp);

    let (br, bg, bb) = taskbar_hook::sample_taskbar_bg().unwrap_or((31, 31, 31));
    let bg_ref = (br as u32) | ((bg as u32) << 8) | ((bb as u32) << 16);
    let brush = CreateSolidBrush(bg_ref);
    FillRect(mem_dc, &rc, brush);
    DeleteObject(brush);

    let dpi = windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd);
    let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
    let font = create_ui_font(-(14.5 * scale).round() as i32);
    let old_f = SelectObject(mem_dc, font);
    SetBkMode(mem_dc, TRANSPARENT as i32);

    let mem_s = format_mem_label();
    let cpu_s = format!("CPU: {}%", CPU_PCT.load(Ordering::Relaxed));
    let up_s = format!("↑ {}", format_speed(f64::from_bits(NET_UP_BITS.load(Ordering::Relaxed))));
    let dn_s = format!("↓ {}", format_speed(f64::from_bits(NET_DN_BITS.load(Ordering::Relaxed))));

    let wl = LEFT_COL_W.load(Ordering::Relaxed) as i32;
    let pad = (2.0 * scale).round() as i32;
    let row_h = (19.5 * scale).round() as i32;
    let top_y = ((h - row_h * 2) / 2).max(0);
    let mid_y = top_y + row_h;
    let bot_y = (mid_y + row_h).min(h);

    let items = [
        (mem_s, COL_MEM.load(Ordering::Relaxed), pad, top_y, wl, mid_y),
        (cpu_s, COL_CPU.load(Ordering::Relaxed), pad, mid_y, wl, bot_y),
        (up_s, COL_UP.load(Ordering::Relaxed), wl + pad, top_y, w, mid_y),
        (dn_s, COL_DN.load(Ordering::Relaxed), wl + pad, mid_y, w, bot_y),
    ];
    for (txt, col, l, t, r, b) in items {
        SetTextColor(mem_dc, col);
        let mut tr = RECT {
            left: l,
            top: t,
            right: r,
            bottom: b,
        };
        let mut wtxt = wide(&txt);
        DrawTextW(
            mem_dc,
            wtxt.as_mut_ptr(),
            (wtxt.len() - 1) as i32,
            &mut tr,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP,
        );
    }

    BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_f);
    DeleteObject(font);
    SelectObject(mem_dc, old_bmp);
    DeleteObject(bmp);
    DeleteDC(mem_dc);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TIMER => {
            if VISIBLE.load(Ordering::Relaxed) && !MENU_OPEN.load(Ordering::Relaxed) {
                sync_position(hwnd);
                windows_sys::Win32::Graphics::Gdi::InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_SYNC_VISIBLE => {
            ShowWindow(hwnd, if wparam != 0 { SW_SHOW } else { SW_HIDE });
            if wparam != 0 {
                sync_position(hwnd);
                windows_sys::Win32::Graphics::Gdi::InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_PAINT => {
            paint_mon(hwnd);
            0
        }
        WM_LBUTTONUP => {
            let x = (lparam & 0xffff) as i16 as i32;
            let y = ((lparam >> 16) & 0xffff) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let wl = LEFT_COL_W.load(Ordering::Relaxed) as i32;
            if x < wl && y < ((rc.bottom - rc.top) * 2) / 3 {
                CLEAN_REQ.store(true, Ordering::Release);
                CLEAN_FEEDBACK_TICKS.store(now_ms(), Ordering::Release);
                windows_sys::Win32::Graphics::Gdi::InvalidateRect(hwnd, std::ptr::null(), 0);
                if let Some(ctx) = EGUI_CTX.get() {
                    ctx.request_repaint();
                }
            }
            0
        }
        WM_RBUTTONUP => {
            let menu = CreatePopupMenu();
            if !menu.is_null() {
                let s1 = wide("一键清理内存");
                let s2 = wide("打开主界面");
                let s3 = wide("隐藏任务栏监控");
                AppendMenuW(menu, MF_STRING, 1, s1.as_ptr());
                AppendMenuW(menu, MF_STRING, 2, s2.as_ptr());
                AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                AppendMenuW(menu, MF_STRING, 3, s3.as_ptr());
                let mut pt = std::mem::zeroed();
                GetCursorPos(&mut pt);
                let mut wr: RECT = std::mem::zeroed();
                if GetWindowRect(hwnd, &mut wr) != 0 {
                    pt.y = wr.top;
                }
                MENU_OPEN.store(true, Ordering::Release);
                SetForegroundWindow(hwnd);
                let cmd = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_BOTTOMALIGN,
                    pt.x,
                    pt.y,
                    0,
                    hwnd,
                    std::ptr::null(),
                );
                MENU_OPEN.store(false, Ordering::Release);
                DestroyMenu(menu);
                match cmd {
                    1 => {
                        CLEAN_REQ.store(true, Ordering::Release);
                        CLEAN_FEEDBACK_TICKS.store(now_ms(), Ordering::Release);
                        windows_sys::Win32::Graphics::Gdi::InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                    2 => SHOW_MAIN_REQ.store(true, Ordering::Release),
                    3 => HIDE_MON_REQ.store(true, Ordering::Release),
                    _ => {}
                }
                if cmd > 0 {
                    if let Some(ctx) = EGUI_CTX.get() {
                        ctx.request_repaint();
                    }
                }
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

//! 任务栏时钟点击拦截、屏幕工作区查询与 explorer.exe 时钟 Hook DLL 注入。
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use eframe::egui;
use windows_sys::Win32::Foundation::{CloseHandle, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_DONOTROUND,
};
use windows_sys::Win32::Graphics::Gdi::{
    CreateRoundRectRgn, GetDC, GetMonitorInfoW, GetPixel, MonitorFromPoint,
    ReleaseDC, SetWindowRgn, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL,
};
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};
use windows_sys::Win32::System::Threading::{
    CreateRemoteThread, OpenEventW, OpenProcess, SetEvent, WaitForSingleObject,
    EVENT_MODIFY_STATE, PROCESS_CREATE_THREAD, PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION,
    PROCESS_VM_READ, PROCESS_VM_WRITE,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallNextHookEx, CreatePopupMenu, DestroyMenu, DispatchMessageW, FindWindowExW,
    FindWindowW, GetCursorPos, GetMessageW, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, IsWindowVisible, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, SetWindowsHookExW, SystemParametersInfoW, TrackPopupMenu, TranslateMessage,
    UnhookWindowsHookEx, GWL_STYLE, HHOOK, HWND_TOPMOST, MF_SEPARATOR, MF_STRING, MSG,
    MSLLHOOKSTRUCT, SPI_GETWORKAREA, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WH_MOUSE_LL, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WS_BORDER, WS_THICKFRAME,
};

use crate::sysutil::wide;

const CLOCK_HOOK_DLL: &[u8] = include_bytes!("../hook_dll/target/release/winbox_clock.dll");

static HOOK_ENABLED: AtomicBool = AtomicBool::new(true);
static CLOCK_HOOK_ACTIVE: AtomicBool = AtomicBool::new(false);
static CALENDAR_TOGGLE_REQ: AtomicBool = AtomicBool::new(false);
static SUPPRESS_NEXT_UP: AtomicBool = AtomicBool::new(false);
static EGUI_CTX: OnceLock<egui::Context> = OnceLock::new();
static STARTED: AtomicBool = AtomicBool::new(false);

pub fn set_enabled(on: bool) {
    HOOK_ENABLED.store(on, Ordering::Relaxed);
}

pub fn take_toggle_request() -> bool {
    CALENDAR_TOGGLE_REQ.swap(false, Ordering::AcqRel)
}

/// 启动低级鼠标钩子线程（仅启动一次）。
pub fn start(ctx: egui::Context) {
    let _ = EGUI_CTX.set(ctx);
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(|| unsafe {
        let hook: HHOOK = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), std::ptr::null_mut(), 0);
        if hook.is_null() {
            return;
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        UnhookWindowsHookEx(hook);
    });
}

fn dll_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn dll_cache_path() -> std::path::PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::sysutil::exe_dir);
    let h = dll_hash(CLOCK_HOOK_DLL);
    base.join("WinBox").join(format!("winbox_clock_{h:08x}.dll"))
}

/// 将内嵌的 winbox_clock.dll 释放并注入宿主任务栏的 explorer.exe。
pub fn install_clock_hook() -> bool {
    let path = dll_cache_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
        if let Ok(entries) = std::fs::read_dir(dir) {
            for ent in entries.flatten() {
                let p = ent.path();
                if p != path {
                    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                        if name.starts_with("winbox_clock") && name.ends_with(".dll") {
                            let _ = std::fs::remove_file(&p);
                        }
                    }
                }
            }
        }
    }

    let need_write = std::fs::read(&path)
        .map(|b| b != CLOCK_HOOK_DLL)
        .unwrap_or(true);
    let ev_name = wide("Local\\WinBoxClockStop");
    if need_write {
        // 新版本 DLL 首次写入：若旧版仍在运行则先卸载并等待其释放事件句柄。
        uninstall_clock_hook();
        for _ in 0..25 {
            unsafe {
                let existing = OpenEventW(EVENT_MODIFY_STATE, 0, ev_name.as_ptr());
                if existing.is_null() {
                    break;
                }
                CloseHandle(existing);
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        if std::fs::write(&path, CLOCK_HOOK_DLL).is_err() {
            return false;
        }
    }
    if !path.exists() {
        return false;
    }

    // 若已存在停止事件说明当前版本 DLL 已在 explorer.exe 中运行。
    unsafe {
        let existing = OpenEventW(EVENT_MODIFY_STATE, 0, ev_name.as_ptr());
        if !existing.is_null() {
            CloseHandle(existing);
            CLOCK_HOOK_ACTIVE.store(true, Ordering::Release);
            return true;
        }

        let tray_cls = wide("Shell_TrayWnd");
        let tray = FindWindowW(tray_cls.as_ptr(), std::ptr::null());
        if tray.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(tray, &mut pid);
        if pid == 0 {
            return false;
        }

        let hproc = OpenProcess(
            PROCESS_CREATE_THREAD
                | PROCESS_QUERY_INFORMATION
                | PROCESS_VM_OPERATION
                | PROCESS_VM_WRITE
                | PROCESS_VM_READ,
            0,
            pid,
        );
        if hproc.is_null() {
            return false;
        }

        let dll_w = wide(&path.to_string_lossy());
        let bytes_len = dll_w.len() * 2;
        let remote = VirtualAllocEx(
            hproc,
            std::ptr::null(),
            bytes_len,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        );
        if remote.is_null() {
            CloseHandle(hproc);
            return false;
        }

        let mut written = 0usize;
        let ok = WriteProcessMemory(
            hproc,
            remote,
            dll_w.as_ptr() as *const _,
            bytes_len,
            &mut written,
        ) != 0;
        if ok {
            let k32 = GetModuleHandleW(wide("kernel32.dll").as_ptr());
            if let Some(load_lib) = GetProcAddress(k32, c"LoadLibraryW".as_ptr() as *const u8) {
                let start_fn: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32 =
                    std::mem::transmute(load_lib);
                let th = CreateRemoteThread(
                    hproc,
                    std::ptr::null(),
                    0,
                    Some(start_fn),
                    remote,
                    0,
                    std::ptr::null_mut(),
                );
                if !th.is_null() {
                    WaitForSingleObject(th, 3000);
                    CloseHandle(th);
                    CLOCK_HOOK_ACTIVE.store(true, Ordering::Release);
                }
            }
        }
        VirtualFreeEx(hproc, remote, 0, MEM_RELEASE);
        CloseHandle(hproc);
        CLOCK_HOOK_ACTIVE.load(Ordering::Acquire)
    }
}

/// 读取 explorer.exe 内 Hook DLL 写入的诊断状态。
pub fn last_hook_status() -> String {
    let path = dll_cache_path()
        .parent()
        .map(|p| p.join("hook_status.txt"))
        .unwrap_or_default();
    std::fs::read_to_string(path).unwrap_or_default()
}

/// 通知 explorer.exe 内的 winbox_clock.dll 还原 IAT 并安全卸载。
pub fn uninstall_clock_hook() {
    CLOCK_HOOK_ACTIVE.store(false, Ordering::Release);
    let ev_name = wide("Local\\WinBoxClockStop");
    unsafe {
        let ev = OpenEventW(EVENT_MODIFY_STATE, 0, ev_name.as_ptr());
        if !ev.is_null() {
            SetEvent(ev);
            CloseHandle(ev);
        }
    }
}

/// 获取主显示器工作区（物理像素转换为 egui 逻辑坐标）。
pub fn work_area_logical(ppp: f32) -> (f32, f32, f32, f32) {
    let scale = if ppp > 0.0 { ppp } else { 1.0 };
    let mut r: RECT = unsafe { std::mem::zeroed() };
    let ok = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut _ as *mut _, 0) };
    if ok == 0 {
        return (0.0, 0.0, 1280.0, 720.0);
    }
    (
        r.left as f32 / scale,
        r.top as f32 / scale,
        r.right as f32 / scale,
        r.bottom as f32 / scale,
    )
}

/// 检查指定逻辑坐标点处是否存在显示器（用于判断是否已到达多屏最外侧边缘）。
pub fn has_monitor_at_logical(x: f32, y: f32, ppp: f32) -> bool {
    let scale = if ppp > 0.0 { ppp } else { 1.0 };
    let pt = POINT {
        x: (x * scale).round() as i32,
        y: (y * scale).round() as i32,
    };
    unsafe { !MonitorFromPoint(pt, MONITOR_DEFAULTTONULL).is_null() }
}

/// 获取指定逻辑坐标所在显示器的工作区 (left, top, right, bottom)。
pub fn monitor_work_area_at_logical(x: f32, y: f32, ppp: f32) -> (f32, f32, f32, f32) {
    let scale = if ppp > 0.0 { ppp } else { 1.0 };
    let pt = POINT {
        x: (x * scale).round() as i32,
        y: (y * scale).round() as i32,
    };
    unsafe {
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        if !hmon.is_null() {
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut mi) != 0 {
                let r = mi.rcWork;
                return (
                    r.left as f32 / scale,
                    r.top as f32 / scale,
                    r.right as f32 / scale,
                    r.bottom as f32 / scale,
                );
            }
        }
    }
    work_area_logical(ppp)
}

/// 采样任务栏空白处像素颜色，使任务栏监控文字无缝融入任务栏。
pub fn sample_taskbar_bg() -> Option<(u8, u8, u8)> {
    unsafe {
        let tray_cls = wide("Shell_TrayWnd");
        let tray = FindWindowW(tray_cls.as_ptr(), std::ptr::null());
        if tray.is_null() || IsWindowVisible(tray) == 0 {
            return None;
        }
        let notify_cls = wide("TrayNotifyWnd");
        let notify =
            FindWindowExW(tray, std::ptr::null_mut(), notify_cls.as_ptr(), std::ptr::null());
        if notify.is_null() {
            return None;
        }
        let mut tr: RECT = std::mem::zeroed();
        let mut nr: RECT = std::mem::zeroed();
        if GetWindowRect(tray, &mut tr) == 0 || GetWindowRect(notify, &mut nr) == 0 {
            return None;
        }
        let hdc = GetDC(std::ptr::null_mut());
        if hdc.is_null() {
            return None;
        }
        // 在任务栏监控窗口左侧之外采样，避免采到自身像素
        let px = (nr.left - 260).max(tr.left + 12);
        let py = tr.top + 6;
        let color = GetPixel(hdc, px, py);
        ReleaseDC(std::ptr::null_mut(), hdc);
        if color == u32::MAX {
            return None;
        }
        Some((
            (color & 0xff) as u8,
            ((color >> 8) & 0xff) as u8,
            ((color >> 16) & 0xff) as u8,
        ))
    }
}

/// 在鼠标位置弹出独立 Win32 右键菜单（id=0 表示分隔线），避免被小尺寸窗口裁切。
pub fn show_popup_menu(title: &str, entries: &[(u32, &str)]) -> Option<u32> {
    let t = wide(title);
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), t.as_ptr());
        if hwnd.is_null() {
            return None;
        }
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        let mut wides = Vec::with_capacity(entries.len());
        for &(id, label) in entries {
            if id == 0 {
                AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            } else {
                let w = wide(label);
                AppendMenuW(menu, MF_STRING, id as usize, w.as_ptr());
                wides.push(w);
            }
        }

        let mut pt: POINT = std::mem::zeroed();
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        DestroyMenu(menu);
        if cmd > 0 {
            Some(cmd as u32)
        } else {
            None
        }
    }
}

/// 在鼠标位置弹出悬浮窗右键菜单。
pub fn show_float_context_menu(title: &str, hide_label: &str) -> Option<u32> {
    show_popup_menu(
        title,
        &[
            (1, "一键清理内存"),
            (2, "打开主界面"),
            (0, ""),
            (3, hide_label),
        ],
    )
}

/// 在鼠标位置弹出桌面贴图右键菜单。
pub fn show_pin_context_menu(title: &str) -> Option<u32> {
    show_popup_menu(
        title,
        &[
            (1, "复制图片"),
            (2, "另存为 PNG..."),
            (3, "还原 1:1 大小"),
            (0, ""),
            (4, "关闭此贴图"),
            (5, "关闭全部贴图"),
        ],
    )
}

/// 实时查询操作系统左键是否处于按下状态，避免无捕获拖动时鼠标抬起事件丢失导致粘连。
pub fn is_left_mouse_down() -> bool {
    unsafe { (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0 }
}

/// 按所在显示器的工作区限制位置；若左/右紧邻其他显示器则允许跨屏，否则限制在该显示器边缘内。
pub fn clamp_float_pos_logical(x: f32, y: f32, w: f32, h: f32, ppp: f32) -> (f32, f32) {
    let (m_left, m_top, m_right, m_bottom) =
        monitor_work_area_at_logical(x + w * 0.5, y + h * 0.5, ppp);
    let cy = y.clamp(m_top, (m_bottom - h).max(m_top));
    let mut cx = x;
    if cx < m_left && !has_monitor_at_logical(m_left - 8.0, cy + h * 0.5, ppp) {
        cx = m_left;
    } else if cx + w > m_right && !has_monitor_at_logical(m_right + 8.0, cy + h * 0.5, ppp) {
        cx = (m_right - w).max(m_left);
    }
    (cx, cy)
}

/// 为不透明无边框窗口启用 Win11 原生圆角与禁用 DWM 缩放过渡。
pub fn enable_win11_round_corners(title: &str) {
    let t = wide(title);
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), t.as_ptr());
        if !hwnd.is_null() {
            let pref: i32 = 2; // DWMWCP_ROUND
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                &pref as *const _ as *const _,
                std::mem::size_of_val(&pref) as u32,
            );
            let no_border = DWMWA_COLOR_NONE;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR as u32,
                &no_border as *const _ as *const _,
                std::mem::size_of_val(&no_border) as u32,
            );
        }
    }
}

/// 禁用 Windows DWM 窗口打开/关闭过渡动画。
pub fn disable_window_transitions(title: &str) {
    let t = wide(title);
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), t.as_ptr());
        if !hwnd.is_null() {
            let val: i32 = 1;
            DwmSetWindowAttribute(
                hwnd,
                3, // DWMWA_TRANSITIONS_FORCEDISABLED
                &val as *const _ as *const _,
                std::mem::size_of_val(&val) as u32,
            );
        }
    }
}

#[link(name = "dwmapi")]
extern "system" {
    fn DwmExtendFrameIntoClientArea(
        hwnd: windows_sys::Win32::Foundation::HWND,
        p_mar_inset: *const [i32; 4],
    ) -> i32;
}

/// 禁用 Win11 DWM 默认圆角/边框；胶囊模式裁剪区域，普通透明浮层扩展 DWM 透明帧（兼容 Win11 26H2）。
pub fn style_overlay_window(title: &str, phys_size: (i32, i32), pill: bool) {
    let t = wide(title);
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), t.as_ptr());
        if hwnd.is_null() {
            return;
        }
        let dis: i32 = 1;
        DwmSetWindowAttribute(
            hwnd,
            3, // DWMWA_TRANSITIONS_FORCEDISABLED
            &dis as *const _ as *const _,
            std::mem::size_of_val(&dis) as u32,
        );
        let ncrp: i32 = 1; // DWMNCRP_DISABLED：禁用 DWM 非客户区边框与四周阴影
        DwmSetWindowAttribute(
            hwnd,
            2, // DWMWA_NCRENDERING_POLICY
            &ncrp as *const _ as *const _,
            std::mem::size_of_val(&ncrp) as u32,
        );
        let pref = DWMWCP_DONOTROUND;
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &pref as *const _ as *const _,
            std::mem::size_of_val(&pref) as u32,
        );
        let no_border = DWMWA_COLOR_NONE;
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR as u32,
            &no_border as *const _ as *const _,
            std::mem::size_of_val(&no_border) as u32,
        );
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let strip = (WS_THICKFRAME | WS_BORDER | 0x00C0_0000u32) as isize; // 含 WS_CAPTION / WS_DLGFRAME
        let mut flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        if (style & strip) != 0 {
            SetWindowLongPtrW(hwnd, GWL_STYLE, style & !strip);
            flags |= SWP_FRAMECHANGED;
        }
        SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);

        let (pw, ph) = phys_size;
        if pill {
            let rgn = CreateRoundRectRgn(0, 1, pw, ph, (ph - 1).max(1), (ph - 1).max(1));
            if !rgn.is_null() {
                SetWindowRgn(hwnd, rgn, 1);
            }
        } else {
            let _ = SetWindowRgn(hwnd, std::ptr::null_mut(), 1);
            let margins = [-1i32, -1, -1, -1];
            let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        }
    }
}

/// 返回系统任务栏时钟区域的物理屏幕矩形。
fn taskbar_clock_rect() -> Option<RECT> {
    unsafe {
        let tray_cls = wide("Shell_TrayWnd");
        let tray = FindWindowW(tray_cls.as_ptr(), std::ptr::null());
        if tray.is_null() || IsWindowVisible(tray) == 0 {
            return None;
        }
        let notify_cls = wide("TrayNotifyWnd");
        let notify =
            FindWindowExW(tray, std::ptr::null_mut(), notify_cls.as_ptr(), std::ptr::null());
        if notify.is_null() {
            return None;
        }

        let clock_cls = wide("TrayClockWClass");
        let clock =
            FindWindowExW(notify, std::ptr::null_mut(), clock_cls.as_ptr(), std::ptr::null());
        if !clock.is_null() && IsWindowVisible(clock) != 0 {
            let mut r: RECT = std::mem::zeroed();
            if GetWindowRect(clock, &mut r) != 0 {
                return Some(r);
            }
        }

        let mut nr: RECT = std::mem::zeroed();
        if GetWindowRect(notify, &mut nr) == 0 {
            return None;
        }
        let dpi = GetDpiForWindow(tray);
        let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
        let base_w = if CLOCK_HOOK_ACTIVE.load(Ordering::Relaxed) {
            172.0
        } else {
            108.0
        };
        let clock_w = (base_w * scale).round() as i32;
        let sliver_w = (8.0 * scale).round() as i32;
        Some(RECT {
            left: (nr.right - clock_w).max(nr.left),
            top: nr.top,
            right: (nr.right - sliver_w).max(nr.left),
            bottom: nr.bottom,
        })
    }
}

fn pt_in_rect(pt: POINT, r: RECT) -> bool {
    pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
}

unsafe extern "system" fn mouse_proc(ncode: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if ncode >= 0 && HOOK_ENABLED.load(Ordering::Relaxed) {
        let msg = wparam as u32;
        if msg == WM_LBUTTONDOWN || msg == WM_LBUTTONUP {
            let info = &*(lparam as *const MSLLHOOKSTRUCT);
            if msg == WM_LBUTTONDOWN {
                if let Some(rect) = taskbar_clock_rect() {
                    if pt_in_rect(info.pt, rect) {
                        SUPPRESS_NEXT_UP.store(true, Ordering::Release);
                        CALENDAR_TOGGLE_REQ.store(true, Ordering::Release);
                        if let Some(ctx) = EGUI_CTX.get() {
                            ctx.request_repaint();
                        }
                        return 1;
                    }
                }
                crate::taskbar_mon::raise_async();
            } else {
                if SUPPRESS_NEXT_UP.swap(false, Ordering::AcqRel) {
                    return 1;
                }
                crate::taskbar_mon::raise_async();
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), ncode, wparam, lparam)
}

/// 获取当前鼠标指针的逻辑坐标。
pub fn cursor_pos_logical(ppp: f32) -> Option<(f32, f32)> {
    let scale = if ppp > 0.0 { ppp } else { 1.0 };
    unsafe {
        let mut pt: POINT = std::mem::zeroed();
        if GetCursorPos(&mut pt) != 0 {
            Some((pt.x as f32 / scale, pt.y as f32 / scale))
        } else {
            None
        }
    }
}

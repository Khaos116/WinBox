//! 极简窗口置顶工具（参考 DeskPins / TopMost）：支持列表勾选置顶与点选任意窗口置顶。
use std::ffi::c_void;

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT};
use windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetAncestor, GetCursorPos, GetWindowLongPtrW, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, SetWindowPos, WindowFromPoint,
    GA_ROOT, GWL_EXSTYLE, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

const DWMWA_CLOAKED: u32 = 14;

#[derive(Clone)]
pub struct WindowEntry {
    pub hwnd: isize,
    pub title: String,
    pub topmost: bool,
}

fn read_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if got <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..got as usize])
    }
}

pub fn is_topmost(hwnd: isize) -> bool {
    unsafe { (GetWindowLongPtrW(hwnd as HWND, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST) != 0 }
}

pub fn set_topmost(hwnd: isize, on: bool) -> bool {
    let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
    unsafe {
        SetWindowPos(
            hwnd as HWND,
            after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        ) != 0
    }
}

/// 枚举当前所有可见的普通桌面窗口。
pub fn list_windows() -> Vec<WindowEntry> {
    struct Ctx {
        self_pid: u32,
        out: Vec<WindowEntry>,
    }

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam as *mut Ctx);
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == ctx.self_pid {
            return 1;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if (ex & WS_EX_TOOLWINDOW) != 0 && (ex & WS_EX_APPWINDOW) == 0 {
            return 1;
        }
        let mut cloaked: u32 = 0;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        );
        if cloaked != 0 {
            return 1;
        }
        let title = read_title(hwnd);
        if title.is_empty() || title == "Program Manager" {
            return 1;
        }
        ctx.out.push(WindowEntry {
            hwnd: hwnd as isize,
            title,
            topmost: (ex & WS_EX_TOPMOST) != 0,
        });
        1
    }

    let mut ctx = Ctx {
        self_pid: unsafe { GetCurrentProcessId() },
        out: Vec::new(),
    };
    unsafe {
        EnumWindows(Some(enum_cb), &mut ctx as *mut Ctx as LPARAM);
    }
    ctx.out
}

/// 启动点选模式：等待用户点击任意桌面窗口并切换其置顶状态（右键或 Esc 取消）。
pub fn pick_and_toggle(on_done: impl FnOnce(Option<(String, bool)>) + Send + 'static) {
    std::thread::spawn(move || unsafe {
        // 先等待点击按钮的左键松开
        while (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0 {
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        let self_pid = GetCurrentProcessId();
        let res = loop {
            if (GetAsyncKeyState(VK_ESCAPE as i32) as u16 & 0x8000) != 0
                || (GetAsyncKeyState(VK_RBUTTON as i32) as u16 & 0x8000) != 0
            {
                break None;
            }
            if (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0 {
                let mut pt: POINT = std::mem::zeroed();
                if GetCursorPos(&mut pt) != 0 {
                    let w = WindowFromPoint(pt);
                    if !w.is_null() {
                        let root = GetAncestor(w, GA_ROOT);
                        if !root.is_null() {
                            let mut pid = 0u32;
                            GetWindowThreadProcessId(root, &mut pid);
                            if pid != self_pid {
                                let want = !is_topmost(root as isize);
                                if set_topmost(root as isize, want) {
                                    let title = read_title(root);
                                    break Some((
                                        if title.is_empty() {
                                            "未命名窗口".into()
                                        } else {
                                            title
                                        },
                                        want,
                                    ));
                                }
                            }
                        }
                    }
                }
                break None;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        };
        on_done(res);
    });
}

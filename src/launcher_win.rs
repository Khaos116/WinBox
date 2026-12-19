//! 原生 Win32 + Direct2D / DirectWrite 锐利快速启动悬浮面板（替代 egui 渲染，解决文字发糊问题）。
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateRoundRectRgn, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromPoint,
    SetWindowRgn, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos,
    GetMessageW, GetWindowLongPtrW, GetWindowRect, IsWindow, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TranslateMessage, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HWND_TOPMOST,
    IDC_ARROW, IDC_SIZENWSE, KillTimer, MSG, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    SW_SHOWNOACTIVATE, WM_APP, WM_CREATE, WM_DESTROY, WM_DROPFILES, WM_ERASEBKGND, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::launcher;
use crate::sysutil::{self, wide};
use crate::taskbar_hook;

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_SYNC_STATE: u32 = WM_APP + 30;
const WM_CLOSE_LAUNCHER: u32 = WM_APP + 31;
const TIMER_AUTOHIDE: usize = 1;
const D2DERR_RECREATE_TARGET: i32 = 0x8899_000Cu32 as i32;

// ---------------------------------------------------------------------------
// 对外同步结构与事件队列
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LauncherDock {
    None,
    Top,
    Left,
    Right,
}

#[derive(Clone)]
pub struct LauncherEntry {
    pub id: u64,
    pub name: String,
    pub path: PathBuf,
    pub icon_rgba: Option<(u32, u32, Vec<u8>)>,
}

#[derive(Clone)]
pub struct LauncherSnapshot {
    pub enabled: bool,
    pub dark: bool,
    pub auto_hide: bool,
    pub dock: LauncherDock,
    pub pos: Option<(f32, f32)>,
    pub size: (f32, f32),
    pub icon_size: f32,
    pub items: Vec<LauncherEntry>,
    pub revision: u64,
}

pub enum LauncherEvent {
    AddPaths(Vec<PathBuf>),
    RemoveId(u64),
    RenameId(u64),
    AddFileDialog,
    AddFolderDialog,
    ShowMain,
    HideLauncher,
    GeometryChanged {
        pos: (f32, f32),
        size: (f32, f32),
        dock: LauncherDock,
    },
}

static LAUNCHER_HWND: AtomicIsize = AtomicIsize::new(0);
static THREAD_RUNNING: AtomicBool = AtomicBool::new(false);
static SNAPSHOT: OnceLock<Mutex<Option<LauncherSnapshot>>> = OnceLock::new();
static EVENTS: OnceLock<Mutex<Vec<LauncherEvent>>> = OnceLock::new();

fn snapshot_lock() -> &'static Mutex<Option<LauncherSnapshot>> {
    SNAPSHOT.get_or_init(|| Mutex::new(None))
}

fn events_lock() -> &'static Mutex<Vec<LauncherEvent>> {
    EVENTS.get_or_init(|| Mutex::new(Vec::new()))
}

fn push_event(ev: LauncherEvent) {
    events_lock().lock().unwrap().push(ev);
}

pub fn take_events() -> Vec<LauncherEvent> {
    let mut g = events_lock().lock().unwrap();
    std::mem::take(&mut *g)
}

pub fn sync(snap: LauncherSnapshot) {
    let enabled = snap.enabled;
    *snapshot_lock().lock().unwrap() = Some(snap);

    if !enabled {
        let h = LAUNCHER_HWND.load(Ordering::Acquire);
        if h != 0 {
            unsafe {
                PostMessageW(h as HWND, WM_CLOSE_LAUNCHER, 0, 0);
            }
        }
        return;
    }

    let h = LAUNCHER_HWND.load(Ordering::Acquire);
    if h != 0 && unsafe { IsWindow(h as HWND) != 0 } {
        unsafe {
            PostMessageW(h as HWND, WM_SYNC_STATE, 0, 0);
        }
    } else if !THREAD_RUNNING.swap(true, Ordering::AcqRel) {
        std::thread::spawn(|| unsafe {
            run_launcher_window();
            THREAD_RUNNING.store(false, Ordering::Release);
        });
    }
}

pub fn close() {
    let h = LAUNCHER_HWND.load(Ordering::Acquire);
    if h != 0 {
        unsafe {
            PostMessageW(h as HWND, WM_CLOSE_LAUNCHER, 0, 0);
        }
    }
}

// ---------------------------------------------------------------------------
// Direct2D / DirectWrite COM FFI
// ---------------------------------------------------------------------------

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const IID_ID2D1_FACTORY: Guid = Guid {
    data1: 0x06152247,
    data2: 0x6f50,
    data3: 0x465a,
    data4: [0x92, 0x45, 0x11, 0x8b, 0xfd, 0x3b, 0x60, 0x07],
};

const IID_IDWRITE_FACTORY: Guid = Guid {
    data1: 0xb859ee5a,
    data2: 0xd838,
    data3: 0x4b5b,
    data4: [0xa2, 0xe8, 0x1a, 0xdc, 0x7d, 0x93, 0xdb, 0x48],
};

#[repr(C)]
#[derive(Clone, Copy)]
struct D2dColorF {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D2dRectF {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D2dRoundedRect {
    rect: D2dRectF,
    radius_x: f32,
    radius_y: f32,
}

#[repr(C)]
struct D2dPixelFormat {
    format: u32,
    alpha_mode: u32,
}

#[repr(C)]
struct D2dBitmapProperties {
    pixel_format: D2dPixelFormat,
    dpi_x: f32,
    dpi_y: f32,
}

#[repr(C)]
struct D2dRenderTargetProperties {
    rt_type: u32,
    pixel_format: D2dPixelFormat,
    dpi_x: f32,
    dpi_y: f32,
    usage: u32,
    min_level: u32,
}

#[repr(C)]
struct D2dSizeU {
    width: u32,
    height: u32,
}

#[repr(C)]
struct D2dHwndRenderTargetProperties {
    hwnd: HWND,
    pixel_size: D2dSizeU,
    present_options: u32,
}

#[link(name = "d2d1")]
extern "system" {
    fn D2D1CreateFactory(
        factory_type: u32,
        riid: *const Guid,
        factory_options: *const c_void,
        pp_factory: *mut *mut c_void,
    ) -> i32;
}

#[link(name = "dwrite")]
extern "system" {
    fn DWriteCreateFactory(
        factory_type: u32,
        iid: *const Guid,
        factory: *mut *mut c_void,
    ) -> i32;
}

#[inline]
unsafe fn vtable_fn<T: Copy>(obj: *mut c_void, idx: usize) -> T {
    let vt = *(obj as *const *const usize);
    std::mem::transmute_copy(&*vt.add(idx))
}

unsafe fn com_release(obj: *mut c_void) {
    if !obj.is_null() {
        let f: extern "system" fn(*mut c_void) -> u32 = vtable_fn(obj, 2);
        f(obj);
    }
}

fn color_fa(r: u8, g: u8, b: u8, a: f32) -> D2dColorF {
    D2dColorF {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

fn color_f(r: u8, g: u8, b: u8) -> D2dColorF {
    color_fa(r, g, b, 1.0)
}

struct D2dRes {
    d2d_factory: *mut c_void,
    dwrite_factory: *mut c_void,
    rt: *mut c_void,
    brush: *mut c_void,
    fmt_hdr: *mut c_void,
    fmt_item: *mut c_void,
    fmt_empty: *mut c_void,
    bitmaps: Vec<(u64, *mut c_void)>,
}

impl Drop for D2dRes {
    fn drop(&mut self) {
        unsafe {
            for (_, bmp) in self.bitmaps.drain(..) {
                com_release(bmp);
            }
            com_release(self.fmt_hdr);
            com_release(self.fmt_item);
            com_release(self.fmt_empty);
            com_release(self.brush);
            com_release(self.rt);
            com_release(self.dwrite_factory);
            com_release(self.d2d_factory);
        }
    }
}

unsafe fn create_text_format(
    dwrite_factory: *mut c_void,
    size: f32,
    h_align: u32,
    v_align: u32,
    wrap_mode: u32,
) -> *mut c_void {
    let create: extern "system" fn(
        *mut c_void,
        *const u16,
        *mut c_void,
        u32,
        u32,
        u32,
        f32,
        *const u16,
        *mut *mut c_void,
    ) -> i32 = vtable_fn(dwrite_factory, 15);
    let family = wide("Microsoft YaHei UI");
    let locale = wide("zh-CN");
    let mut fmt: *mut c_void = null_mut();
    let hr = create(
        dwrite_factory,
        family.as_ptr(),
        null_mut(),
        400,
        0,
        5,
        size,
        locale.as_ptr(),
        &mut fmt,
    );
    if hr >= 0 && !fmt.is_null() {
        let set_ta: extern "system" fn(*mut c_void, u32) -> i32 = vtable_fn(fmt, 3);
        let set_pa: extern "system" fn(*mut c_void, u32) -> i32 = vtable_fn(fmt, 4);
        let set_ww: extern "system" fn(*mut c_void, u32) -> i32 = vtable_fn(fmt, 5);
        set_ta(fmt, h_align);
        set_pa(fmt, v_align);
        set_ww(fmt, wrap_mode);
    }
    fmt
}

unsafe fn create_hwnd_rt(
    d2d_factory: *mut c_void,
    hwnd: HWND,
    w: i32,
    h: i32,
) -> (*mut c_void, *mut c_void) {
    let props = D2dRenderTargetProperties {
        rt_type: 0,
        pixel_format: D2dPixelFormat {
            format: 0,
            alpha_mode: 0,
        },
        dpi_x: 96.0,
        dpi_y: 96.0,
        usage: 0,
        min_level: 0,
    };
    let hwnd_props = D2dHwndRenderTargetProperties {
        hwnd,
        pixel_size: D2dSizeU {
            width: w.max(1) as u32,
            height: h.max(1) as u32,
        },
        present_options: 0,
    };
    let create_rt: extern "system" fn(
        *mut c_void,
        *const D2dRenderTargetProperties,
        *const D2dHwndRenderTargetProperties,
        *mut *mut c_void,
    ) -> i32 = vtable_fn(d2d_factory, 14);
    let mut rt: *mut c_void = null_mut();
    if create_rt(d2d_factory, &props, &hwnd_props, &mut rt) < 0 || rt.is_null() {
        return (null_mut(), null_mut());
    }
    let set_text_aa: extern "system" fn(*mut c_void, u32) = vtable_fn(rt, 34);
    set_text_aa(rt, 2); // D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE

    let create_brush: extern "system" fn(
        *mut c_void,
        *const D2dColorF,
        *const c_void,
        *mut *mut c_void,
    ) -> i32 = vtable_fn(rt, 8);
    let init_col = color_f(255, 255, 255);
    let mut brush: *mut c_void = null_mut();
    create_brush(rt, &init_col, null(), &mut brush);
    (rt, brush)
}

impl D2dRes {
    unsafe fn new(hwnd: HWND, w: i32, h: i32, scale: f32) -> Option<Self> {
        let mut d2d_factory: *mut c_void = null_mut();
        if D2D1CreateFactory(0, &IID_ID2D1_FACTORY, null(), &mut d2d_factory) < 0
            || d2d_factory.is_null()
        {
            return None;
        }
        let mut dwrite_factory: *mut c_void = null_mut();
        if DWriteCreateFactory(0, &IID_IDWRITE_FACTORY, &mut dwrite_factory) < 0
            || dwrite_factory.is_null()
        {
            com_release(d2d_factory);
            return None;
        }
        let (rt, brush) = create_hwnd_rt(d2d_factory, hwnd, w, h);
        if rt.is_null() || brush.is_null() {
            com_release(brush);
            com_release(rt);
            com_release(dwrite_factory);
            com_release(d2d_factory);
            return None;
        }
        // DWRITE_WORD_WRAPPING: 4 = EMERGENCY_BREAK (先按词换行，超长词再按字符折行)
        let fmt_hdr = create_text_format(dwrite_factory, 12.0 * scale, 0, 2, 1);
        let fmt_item = create_text_format(dwrite_factory, 11.5 * scale, 2, 0, 4);
        let fmt_empty = create_text_format(dwrite_factory, 12.5 * scale, 2, 2, 0);
        Some(Self {
            d2d_factory,
            dwrite_factory,
            rt,
            brush,
            fmt_hdr,
            fmt_item,
            fmt_empty,
            bitmaps: Vec::new(),
        })
    }

    unsafe fn resize(&self, w: i32, h: i32) {
        if !self.rt.is_null() {
            let sz = D2dSizeU {
                width: w.max(1) as u32,
                height: h.max(1) as u32,
            };
            let f: extern "system" fn(*mut c_void, *const D2dSizeU) -> i32 = vtable_fn(self.rt, 58);
            let _ = f(self.rt, &sz);
        }
    }

    unsafe fn recreate(&mut self, hwnd: HWND, w: i32, h: i32) {
        for (_, bmp) in self.bitmaps.drain(..) {
            com_release(bmp);
        }
        com_release(self.brush);
        com_release(self.rt);
        let (rt, brush) = create_hwnd_rt(self.d2d_factory, hwnd, w, h);
        self.rt = rt;
        self.brush = brush;
    }

    unsafe fn sync_bitmaps(&mut self, items: &[LauncherEntry]) {
        self.bitmaps.retain(|(id, bmp)| {
            if items.iter().any(|it| it.id == *id) {
                true
            } else {
                com_release(*bmp);
                false
            }
        });
        for it in items {
            if self.bitmaps.iter().any(|(id, _)| *id == it.id) {
                continue;
            }
            if let Some((w, h, rgba)) = &it.icon_rgba {
                if let Some(bmp) = self.create_bitmap(*w, *h, rgba) {
                    self.bitmaps.push((it.id, bmp));
                }
            }
        }
    }

    unsafe fn create_bitmap(&self, w: u32, h: u32, rgba: &[u8]) -> Option<*mut c_void> {
        if self.rt.is_null() || w == 0 || h == 0 || rgba.len() < (w * h * 4) as usize {
            return None;
        }
        // RGBA -> premultiplied BGRA
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for (d, s) in bgra.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
            let a = s[3] as u32;
            d[0] = ((s[2] as u32 * a + 127) / 255) as u8;
            d[1] = ((s[1] as u32 * a + 127) / 255) as u8;
            d[2] = ((s[0] as u32 * a + 127) / 255) as u8;
            d[3] = s[3];
        }
        let props = D2dBitmapProperties {
            pixel_format: D2dPixelFormat {
                format: 87,    // DXGI_FORMAT_B8G8R8A8_UNORM
                alpha_mode: 1, // D2D1_ALPHA_MODE_PREMULTIPLIED
            },
            dpi_x: 96.0,
            dpi_y: 96.0,
        };
        let sz_packed = (w as u64) | ((h as u64) << 32);
        let create: extern "system" fn(
            *mut c_void,
            u64,
            *const u8,
            u32,
            *const D2dBitmapProperties,
            *mut *mut c_void,
        ) -> i32 = vtable_fn(self.rt, 4);
        let mut bmp: *mut c_void = null_mut();
        if create(self.rt, sz_packed, bgra.as_ptr(), w * 4, &props, &mut bmp) >= 0 && !bmp.is_null()
        {
            Some(bmp)
        } else {
            None
        }
    }

    #[inline]
    unsafe fn set_color(&self, col: D2dColorF) {
        let f: extern "system" fn(*mut c_void, *const D2dColorF) = vtable_fn(self.brush, 8);
        f(self.brush, &col);
    }

    #[inline]
    unsafe fn fill_rounded_rect(&self, rr: D2dRoundedRect, col: D2dColorF) {
        self.set_color(col);
        let f: extern "system" fn(*mut c_void, *const D2dRoundedRect, *mut c_void) =
            vtable_fn(self.rt, 19);
        f(self.rt, &rr, self.brush);
    }

    #[inline]
    unsafe fn draw_line(&self, x1: f32, y1: f32, x2: f32, y2: f32, col: D2dColorF, stroke: f32) {
        self.set_color(col);
        let p1 = (x1.to_bits() as u64) | ((y1.to_bits() as u64) << 32);
        let p2 = (x2.to_bits() as u64) | ((y2.to_bits() as u64) << 32);
        let f: extern "system" fn(*mut c_void, u64, u64, *mut c_void, f32, *mut c_void) =
            vtable_fn(self.rt, 15);
        f(self.rt, p1, p2, self.brush, stroke, null_mut());
    }

    #[inline]
    unsafe fn draw_bitmap(&self, bmp: *mut c_void, dst: D2dRectF) {
        let f: extern "system" fn(*mut c_void, *mut c_void, *const D2dRectF, f32, u32, *const c_void) =
            vtable_fn(self.rt, 26);
        f(self.rt, bmp, &dst, 1.0, 1, null());
    }

    unsafe fn draw_text(&self, text: &str, r: D2dRectF, fmt: *mut c_void, col: D2dColorF) {
        if fmt.is_null() {
            return;
        }
        self.set_color(col);
        let w: Vec<u16> = text.encode_utf16().collect();
        let f: extern "system" fn(
            *mut c_void,
            *const u16,
            u32,
            *mut c_void,
            *const D2dRectF,
            *mut c_void,
            u32,
            u32,
        ) = vtable_fn(self.rt, 27);
        // options = 2 (D2D1_DRAW_TEXT_OPTIONS_CLIP)
        f(self.rt, w.as_ptr(), w.len() as u32, fmt, &r, self.brush, 2, 0);
    }
}

// ---------------------------------------------------------------------------
// 窗口状态与交互
// ---------------------------------------------------------------------------

enum DragMode {
    None,
    Move { start_cursor: POINT, start_win: POINT },
    Resize { start_cursor: POINT, start_w: i32, start_h: i32 },
}

struct WinState {
    scale: f32,
    snap: LauncherSnapshot,
    last_rev: u64,
    expanded: bool,
    leave_at: Option<Instant>,
    hover_idx: Option<usize>,
    tracking_mouse: bool,
    scroll_y: f32,
    max_scroll: f32,
    drag: DragMode,
    /// 当前逻辑/物理位置与尺寸（物理像素）
    full_x: i32,
    full_y: i32,
    full_w: i32,
    full_h: i32,
    d2d: Option<D2dRes>,
}

impl WinState {
    fn header_h(&self) -> i32 {
        (30.0 * self.scale).round() as i32
    }

    fn pad(&self) -> i32 {
        (10.0 * self.scale).round() as i32
    }

    fn grid_metrics(&self) -> (f32, f32, f32, usize) {
        let sc = self.scale;
        let icon_sz = self.snap.icon_size.clamp(28.0, 72.0) * sc;
        let cell_w = icon_sz + 42.0 * sc;
        let cell_h = icon_sz + 52.0 * sc;
        let avail_w = (self.full_w - self.pad() * 2) as f32;
        let cols = ((avail_w / cell_w).floor() as usize).max(2);
        (icon_sz, cell_w, cell_h, cols)
    }

    fn update_max_scroll(&mut self) {
        let (_, _, cell_h, cols) = self.grid_metrics();
        let rows = (self.snap.items.len() + cols - 1) / cols;
        let content_h = rows as f32 * cell_h;
        let view_h = (self.full_h - self.header_h() - self.pad()) as f32;
        self.max_scroll = (content_h - view_h).max(0.0);
        self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll);
    }

    fn hit_item(&self, x: i32, y: i32) -> Option<usize> {
        if !self.expanded {
            return None;
        }
        let hdr = self.header_h();
        let pad = self.pad();
        if y < hdr || y > self.full_h - pad || x < pad || x > self.full_w - pad {
            return None;
        }
        let (_, cell_w, cell_h, cols) = self.grid_metrics();
        let gx = (x - pad) as f32;
        let gy = (y - hdr) as f32 + self.scroll_y;
        let col = (gx / cell_w).floor() as isize;
        let row = (gy / cell_h).floor() as isize;
        if col < 0 || col as usize >= cols || row < 0 {
            return None;
        }
        let idx = row as usize * cols + col as usize;
        if idx < self.snap.items.len() {
            Some(idx)
        } else {
            None
        }
    }

    fn hit_resize_grip(&self, x: i32, y: i32) -> bool {
        let g = (16.0 * self.scale).round() as i32;
        self.expanded && x >= self.full_w - g && y >= self.full_h - g
    }

    fn target_rect(&self) -> (i32, i32, i32, i32) {
        let strip = (3.0 * self.scale).round().max(2.0) as i32;
        if !self.snap.auto_hide || self.expanded {
            return (self.full_x, self.full_y, self.full_w, self.full_h);
        }
        let work = unsafe {
            monitor_work_area(self.full_x + self.full_w / 2, self.full_y + self.full_h / 2)
        };
        match self.snap.dock {
            LauncherDock::Top => {
                let bar_w = ((120.0 * self.scale).round() as i32).min(self.full_w);
                let bx = self.full_x + (self.full_w - bar_w) / 2;
                (bx, work.top, bar_w, strip)
            }
            LauncherDock::Left => {
                let bar_h = ((120.0 * self.scale).round() as i32).min(self.full_h);
                let by = self.full_y + (self.full_h - bar_h) / 2;
                (work.left, by, strip, bar_h)
            }
            LauncherDock::Right => {
                let bar_h = ((120.0 * self.scale).round() as i32).min(self.full_h);
                let by = self.full_y + (self.full_h - bar_h) / 2;
                (work.right - strip, by, strip, bar_h)
            }
            LauncherDock::None => (self.full_x, self.full_y, self.full_w, self.full_h),
        }
    }
}

unsafe fn monitor_work_area(px: i32, py: i32) -> RECT {
    let pt = POINT { x: px, y: py };
    let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if !hmon.is_null() && GetMonitorInfoW(hmon, &mut mi) != 0 {
        mi.rcWork
    } else {
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        }
    }
}

unsafe fn apply_geometry(hwnd: HWND, st: &mut WinState) {
    let (x, y, w, h) = st.target_rect();
    let collapsed = st.snap.auto_hide && !st.expanded && st.snap.dock != LauncherDock::None;
    let pref: i32 = if collapsed { 1 } else { 2 }; // 1=DWMWCP_DONOTROUND (无阴影), 2=DWMWCP_ROUND
    let _ = DwmSetWindowAttribute(hwnd, 33, &pref as *const _ as *const _, 4);
    if collapsed {
        let r = w.min(h).max(2);
        let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, r, r);
        if !rgn.is_null() {
            SetWindowRgn(hwnd, rgn, 1);
        }
    } else {
        SetWindowRgn(hwnd, null_mut(), 1);
    }
    SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        x,
        y,
        w,
        h,
        SWP_NOACTIVATE | SWP_NOZORDER,
    );
    if let Some(d2d) = st.d2d.as_ref() {
        d2d.resize(w, h);
    }
    InvalidateRect(hwnd, null(), 0);
}

unsafe fn paint_launcher(hwnd: HWND, st: &mut WinState) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    BeginPaint(hwnd, &mut ps);

    let (_, _, cur_w, cur_h) = st.target_rect();
    if st.d2d.is_none() {
        st.d2d = D2dRes::new(hwnd, cur_w, cur_h, st.scale);
        if let Some(d2d) = st.d2d.as_mut() {
            d2d.sync_bitmaps(&st.snap.items);
        }
    }
    let Some(d2d) = st.d2d.as_ref() else {
        EndPaint(hwnd, &ps);
        return;
    };
    if d2d.rt.is_null() || d2d.brush.is_null() {
        EndPaint(hwnd, &ps);
        return;
    }

    let begin_draw: extern "system" fn(*mut c_void) = vtable_fn(d2d.rt, 48);
    let clear: extern "system" fn(*mut c_void, *const D2dColorF) = vtable_fn(d2d.rt, 47);
    let end_draw: extern "system" fn(*mut c_void, *mut u64, *mut u64) -> i32 =
        vtable_fn(d2d.rt, 49);
    let push_clip: extern "system" fn(*mut c_void, *const D2dRectF, u32) = vtable_fn(d2d.rt, 45);
    let pop_clip: extern "system" fn(*mut c_void) = vtable_fn(d2d.rt, 46);

    begin_draw(d2d.rt);
    let dark = st.snap.dark;
    let bg_col = if dark {
        color_f(0x18, 0x1e, 0x29)
    } else {
        color_f(0xf8, 0xfa, 0xfc)
    };
    let hdr_col = if dark {
        color_f(0xcb, 0xd5, 0xe1)
    } else {
        color_f(0x47, 0x55, 0x69)
    };
    let item_col = if dark {
        color_f(0xf1, 0xf5, 0xf9)
    } else {
        color_f(0x0f, 0x17, 0x2a)
    };
    let empty_col = if dark {
        color_f(0x94, 0xa3, 0xb8)
    } else {
        color_f(0x64, 0x74, 0x8b)
    };
    let hover_col = if dark {
        color_fa(255, 255, 255, 0.10)
    } else {
        color_fa(0, 0, 0, 0.06)
    };
    let div_col = if dark {
        color_fa(255, 255, 255, 0.08)
    } else {
        color_fa(0, 0, 0, 0.08)
    };
    let grip_col = if dark {
        color_fa(0x94, 0xa3, 0xb8, 0.55)
    } else {
        color_fa(0x64, 0x74, 0x8b, 0.55)
    };
    let sc = st.scale;
    if st.snap.auto_hide && !st.expanded {
        clear(d2d.rt, &color_f(0x38, 0xbd, 0xf8));
    } else {
        clear(d2d.rt, &bg_col);
        let pad = st.pad() as f32;
        let hdr = st.header_h() as f32;

        // 标题栏与分割线
        d2d.draw_text(
            &format!("快速启动 ({})", st.snap.items.len()),
            D2dRectF {
                left: pad + 2.0,
                top: 0.0,
                right: cur_w as f32 - pad,
                bottom: hdr,
            },
            d2d.fmt_hdr,
            hdr_col,
        );
        d2d.draw_line(pad, hdr - 0.5, cur_w as f32 - pad, hdr - 0.5, div_col, 1.0);

        let clip = D2dRectF {
            left: 0.0,
            top: hdr,
            right: cur_w as f32,
            bottom: cur_h as f32 - pad * 0.5,
        };
        push_clip(d2d.rt, &clip, 1);

        if st.snap.items.is_empty() {
            d2d.draw_text(
                "把桌面/开始菜单图标或文件夹拖到这里",
                clip,
                d2d.fmt_empty,
                empty_col,
            );
        } else {
            let (icon_sz, cell_w, cell_h, cols) = st.grid_metrics();
            for (idx, it) in st.snap.items.iter().enumerate() {
                let col = idx % cols;
                let row = idx / cols;
                let x = pad + col as f32 * cell_w;
                let y = hdr + row as f32 * cell_h - st.scroll_y;
                if y + cell_h < hdr || y > cur_h as f32 {
                    continue;
                }
                if st.hover_idx == Some(idx) {
                    let rr = D2dRoundedRect {
                        rect: D2dRectF {
                            left: x + 2.0,
                            top: y + 1.0,
                            right: x + cell_w - 2.0,
                            bottom: y + cell_h - 1.0,
                        },
                        radius_x: 6.0 * sc,
                        radius_y: 6.0 * sc,
                    };
                    d2d.fill_rounded_rect(rr, hover_col);
                }

                let ix = x + (cell_w - icon_sz) * 0.5;
                let iy = y + 4.0 * sc;
                let icon_rect = D2dRectF {
                    left: ix,
                    top: iy,
                    right: ix + icon_sz,
                    bottom: iy + icon_sz,
                };
                if let Some((_, bmp)) = d2d.bitmaps.iter().find(|(id, _)| *id == it.id) {
                    d2d.draw_bitmap(*bmp, icon_rect);
                } else {
                    d2d.fill_rounded_rect(
                        D2dRoundedRect {
                            rect: icon_rect,
                            radius_x: 6.0 * sc,
                            radius_y: 6.0 * sc,
                        },
                        color_f(0x38, 0xbd, 0xf8),
                    );
                }

                let text_rect = D2dRectF {
                    left: x + 3.0 * sc,
                    top: iy + icon_sz + 4.0 * sc,
                    right: x + cell_w - 3.0 * sc,
                    bottom: y + cell_h - 2.0 * sc,
                };
                d2d.draw_text(&it.name, text_rect, d2d.fmt_item, item_col);
            }
        }
        pop_clip(d2d.rt);

        // 右下角缩放斜线手柄
        let w = cur_w as f32;
        let h = cur_h as f32;
        d2d.draw_line(w - 11.0 * sc, h - 3.0 * sc, w - 3.0 * sc, h - 11.0 * sc, grip_col, 1.2);
        d2d.draw_line(w - 7.0 * sc, h - 3.0 * sc, w - 3.0 * sc, h - 7.0 * sc, grip_col, 1.2);
    }

    let hr = end_draw(d2d.rt, null_mut(), null_mut());
    EndPaint(hwnd, &ps);

    if hr == D2DERR_RECREATE_TARGET {
        let items = st.snap.items.clone();
        if let Some(d2d_mut) = st.d2d.as_mut() {
            d2d_mut.recreate(hwnd, cur_w, cur_h);
            d2d_mut.sync_bitmaps(&items);
            InvalidateRect(hwnd, null(), 0);
        }
    }
}

unsafe fn pull_snapshot(hwnd: HWND, st: &mut WinState) {
    let Some(new_snap) = snapshot_lock().lock().unwrap().clone() else {
        return;
    };
    if !new_snap.enabled {
        DestroyWindow(hwnd);
        return;
    }
    if new_snap.revision == st.last_rev {
        return;
    }
    let sc = st.scale;
    st.last_rev = new_snap.revision;
    st.full_w = (new_snap.size.0 * sc).round().max(220.0) as i32;
    st.full_h = (new_snap.size.1 * sc).round().max(140.0) as i32;
    if let Some((lx, ly)) = new_snap.pos {
        st.full_x = (lx * sc).round() as i32;
        st.full_y = (ly * sc).round() as i32;
    }
    if !new_snap.auto_hide {
        st.expanded = true;
    }
    st.snap = new_snap;
    st.update_max_scroll();
    if let Some(d2d) = st.d2d.as_mut() {
        d2d.sync_bitmaps(&st.snap.items);
    }
    apply_geometry(hwnd, st);
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            let cs = &*(lparam as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            DragAcceptFiles(hwnd, 1);
            SetTimer(hwnd, TIMER_AUTOHIDE, 90, None);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SYNC_STATE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinState;
            if !ptr.is_null() {
                pull_snapshot(hwnd, &mut *ptr);
            }
            0
        }
        WM_CLOSE_LAUNCHER => {
            DestroyWindow(hwnd);
            0
        }
        WM_PAINT => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinState;
            if !ptr.is_null() {
                paint_launcher(hwnd, &mut *ptr);
            }
            0
        }
        WM_TIMER => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                if st.snap.auto_hide
                    && st.snap.dock != LauncherDock::None
                    && matches!(st.drag, DragMode::None)
                {
                    let mut cp: POINT = std::mem::zeroed();
                    let mut rc: RECT = std::mem::zeroed();
                    if GetCursorPos(&mut cp) != 0 && GetWindowRect(hwnd, &mut rc) != 0 {
                        let inside = cp.x >= rc.left - 4
                            && cp.x <= rc.right + 4
                            && cp.y >= rc.top - 4
                            && cp.y <= rc.bottom + 4;
                        if inside {
                            st.leave_at = None;
                            if !st.expanded {
                                st.expanded = true;
                                apply_geometry(hwnd, st);
                            }
                        } else if st.expanded {
                            let now = Instant::now();
                            let start = *st.leave_at.get_or_insert(now);
                            if now.duration_since(start).as_millis() >= 260 {
                                st.expanded = false;
                                st.hover_idx = None;
                                st.leave_at = None;
                                apply_geometry(hwnd, st);
                            }
                        }
                    }
                }
            }
            0
        }
        WM_MOUSEWHEEL => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let delta = ((wparam >> 16) & 0xFFFF) as i16 as f32;
                st.scroll_y = (st.scroll_y - delta * 0.35 * st.scale).clamp(0.0, st.max_scroll);
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_MOUSEMOVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                if !st.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    st.tracking_mouse = true;
                }
                if st.snap.auto_hide && !st.expanded {
                    st.expanded = true;
                    st.leave_at = None;
                    apply_geometry(hwnd, st);
                }
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                match st.drag {
                    DragMode::Move {
                        start_cursor,
                        start_win,
                    } => {
                        let mut cp: POINT = std::mem::zeroed();
                        if GetCursorPos(&mut cp) != 0 {
                            st.full_x = start_win.x + (cp.x - start_cursor.x);
                            st.full_y = start_win.y + (cp.y - start_cursor.y);
                            st.snap.dock = LauncherDock::None;
                            SetWindowPos(
                                hwnd,
                                HWND_TOPMOST,
                                st.full_x,
                                st.full_y,
                                0,
                                0,
                                SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
                            );
                        }
                    }
                    DragMode::Resize {
                        start_cursor,
                        start_w,
                        start_h,
                    } => {
                        let mut cp: POINT = std::mem::zeroed();
                        if GetCursorPos(&mut cp) != 0 {
                            let sc = st.scale;
                            st.full_w = (start_w + cp.x - start_cursor.x)
                                .clamp((220.0 * sc) as i32, (800.0 * sc) as i32);
                            st.full_h = (start_h + cp.y - start_cursor.y)
                                .clamp((140.0 * sc) as i32, (640.0 * sc) as i32);
                            st.update_max_scroll();
                            apply_geometry(hwnd, st);
                        }
                    }
                    DragMode::None => {
                        let new_hover = st.hit_item(x, y);
                        if new_hover != st.hover_idx {
                            st.hover_idx = new_hover;
                            InvalidateRect(hwnd, null(), 0);
                        }
                        if st.hit_resize_grip(x, y) {
                            windows_sys::Win32::UI::WindowsAndMessaging::SetCursor(LoadCursorW(
                                null_mut(),
                                IDC_SIZENWSE,
                            ));
                        } else {
                            windows_sys::Win32::UI::WindowsAndMessaging::SetCursor(LoadCursorW(
                                null_mut(),
                                IDC_ARROW,
                            ));
                        }
                    }
                }
            }
            0
        }
        WM_MOUSELEAVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                st.tracking_mouse = false;
                if st.hover_idx.is_some() {
                    st.hover_idx = None;
                    InvalidateRect(hwnd, null(), 0);
                }
            }
            0
        }
        WM_LBUTTONDOWN => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                let mut cp: POINT = std::mem::zeroed();
                let _ = GetCursorPos(&mut cp);
                if st.hit_resize_grip(x, y) {
                    SetCapture(hwnd);
                    st.drag = DragMode::Resize {
                        start_cursor: cp,
                        start_w: st.full_w,
                        start_h: st.full_h,
                    };
                } else if y <= st.header_h() {
                    SetCapture(hwnd);
                    st.drag = DragMode::Move {
                        start_cursor: cp,
                        start_win: POINT {
                            x: st.full_x,
                            y: st.full_y,
                        },
                    };
                } else if let Some(idx) = st.hit_item(x, y) {
                    let path = st.snap.items[idx].path.clone();
                    launcher::launch_path(&path);
                }
            }
            0
        }
        WM_LBUTTONUP => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let was_drag = !matches!(st.drag, DragMode::None);
                if was_drag {
                    ReleaseCapture();
                    if matches!(st.drag, DragMode::Move { .. }) && st.snap.auto_hide {
                        let work = monitor_work_area(
                            st.full_x + st.full_w / 2,
                            st.full_y + st.full_h / 2,
                        );
                        let thr = (8.0 * st.scale).round() as i32;
                        st.snap.dock = if st.full_y <= work.top + thr {
                            LauncherDock::Top
                        } else if st.full_x <= work.left + thr {
                            LauncherDock::Left
                        } else if st.full_x + st.full_w >= work.right - thr {
                            LauncherDock::Right
                        } else {
                            LauncherDock::None
                        };
                    }
                    st.drag = DragMode::None;
                    let sc = st.scale;
                    push_event(LauncherEvent::GeometryChanged {
                        pos: (st.full_x as f32 / sc, st.full_y as f32 / sc),
                        size: (st.full_w as f32 / sc, st.full_h as f32 / sc),
                        dock: st.snap.dock,
                    });
                }
            }
            0
        }
        WM_RBUTTONUP => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                if let Some(idx) = st.hit_item(x, y) {
                    let it = &st.snap.items[idx];
                    let path = it.path.clone();
                    let id = it.id;
                    match taskbar_hook::show_popup_menu(
                        "WinBox 快速启动",
                        &[
                            (1, "打开"),
                            (2, "打开所在文件夹"),
                            (4, "重命名"),
                            (0, ""),
                            (3, "移除"),
                        ],
                    ) {
                        Some(1) => launcher::launch_path(&path),
                        Some(2) => {
                            if let Some(dir) = path.parent() {
                                sysutil::open_folder(dir);
                            }
                        }
                        Some(4) => push_event(LauncherEvent::RenameId(id)),
                        Some(3) => push_event(LauncherEvent::RemoveId(id)),
                        _ => {}
                    }
                } else {
                    match taskbar_hook::show_popup_menu(
                        "WinBox 快速启动",
                        &[
                            (1, "添加程序/文件..."),
                            (2, "添加文件夹..."),
                            (3, "打开主界面"),
                            (0, ""),
                            (4, "隐藏快速启动"),
                        ],
                    ) {
                        Some(1) => push_event(LauncherEvent::AddFileDialog),
                        Some(2) => push_event(LauncherEvent::AddFolderDialog),
                        Some(3) => push_event(LauncherEvent::ShowMain),
                        Some(4) => push_event(LauncherEvent::HideLauncher),
                        _ => {}
                    }
                }
            }
            0
        }
        WM_DROPFILES => {
            let hdrop = wparam as HDROP;
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, null_mut(), 0);
            let mut paths = Vec::new();
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, null_mut(), 0);
                if len > 0 {
                    let mut buf = vec![0u16; (len + 1) as usize];
                    DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len + 1);
                    if let Ok(s) = String::from_utf16(&buf[..len as usize]) {
                        paths.push(PathBuf::from(s));
                    }
                }
            }
            DragFinish(hdrop);
            if !paths.is_empty() {
                push_event(LauncherEvent::AddPaths(paths));
            }
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_AUTOHIDE);
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinState;
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            LAUNCHER_HWND.store(0, Ordering::Release);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn run_launcher_window() {
    let Some(snap) = snapshot_lock().lock().unwrap().clone() else {
        return;
    };
    if !snap.enabled {
        return;
    }

    let tray = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null());
    let dpi = if !tray.is_null() {
        GetDpiForWindow(tray)
    } else {
        96
    };
    let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };

    let full_w = (snap.size.0 * scale).round().max(220.0) as i32;
    let full_h = (snap.size.1 * scale).round().max(140.0) as i32;
    let work = monitor_work_area(960, 540);
    let (full_x, full_y) = if let Some((lx, ly)) = snap.pos {
        ((lx * scale).round() as i32, (ly * scale).round() as i32)
    } else {
        (work.left + (work.right - work.left - full_w) / 2, work.top)
    };

    let rev = snap.revision;
    let mut state = Box::new(WinState {
        scale,
        snap,
        last_rev: rev,
        expanded: true,
        leave_at: None,
        hover_idx: None,
        tracking_mouse: false,
        scroll_y: 0.0,
        max_scroll: 0.0,
        drag: DragMode::None,
        full_x,
        full_y,
        full_w,
        full_h,
        d2d: None,
    });
    state.update_max_scroll();
    let (ix, iy, iw, ih) = state.target_rect();

    let hinst = GetModuleHandleW(null());
    let cls = wide("WinBoxNativeLauncher");
    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: null_mut(),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: cls.as_ptr(),
    };
    RegisterClassW(&wc);

    let raw_ptr = Box::into_raw(state);
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        cls.as_ptr(),
        wide("WinBox 快速启动").as_ptr(),
        WS_POPUP,
        ix,
        iy,
        iw,
        ih,
        null_mut(),
        null_mut(),
        hinst,
        raw_ptr as *mut _,
    );
    if hwnd.is_null() {
        drop(Box::from_raw(raw_ptr));
        return;
    }
    LAUNCHER_HWND.store(hwnd as isize, Ordering::Release);

    let pref: i32 = 2; // DWMWCP_ROUND
    DwmSetWindowAttribute(hwnd, 33, &pref as *const _ as *const _, 4);

    ShowWindow(hwnd, SW_SHOWNOACTIVATE);

    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

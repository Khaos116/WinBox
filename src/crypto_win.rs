//! 原生 Win32 分层窗口（WS_EX_LAYERED + UpdateLayeredWindow）+ Direct2D DCRenderTarget + DirectWrite
//! 数字货币桌面行情挂件：兼容 Win11 23H2/26H2 真透明背景，无顶部 1px 白线，开关重显稳定。
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetMonitorInfoW,
    MonitorFromPoint, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos,
    GetMessageW, GetWindowLongPtrW, IsWindow, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage,
    RegisterClassW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
    UpdateLayeredWindow, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, GWL_EXSTYLE,
    HWND_BOTTOM, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, MSG, SWP_NOACTIVATE, SWP_NOSIZE, SW_SHOWNOACTIVATE, ULW_ALPHA, WM_APP, WM_CREATE, WM_DESTROY, WM_ERASEBKGND,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::crypto::{self, CoinConfig, CoinQuote};
use crate::sysutil::wide;

const WM_SYNC_CRYPTO: u32 = WM_APP + 40;
const WM_CLOSE_CRYPTO: u32 = WM_APP + 41;
const TIMER_REPAINT: usize = 1;
const D2DERR_RECREATE_TARGET: i32 = 0x8899_000Cu32 as i32;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CryptoLevel {
    AlwaysOnTop,
    Normal,
    AlwaysOnBottom,
}

#[derive(Clone)]
pub struct CryptoSnapshot {
    pub enabled: bool,
    pub level: CryptoLevel,
    pub passthrough: bool,
    pub draggable: bool,
    pub keep_in_screen: bool,
    pub bg_alpha: u8,
    pub scale: f32,
    pub sym_color: [u8; 4],
    pub range_color: [u8; 4],
    pub up_color: [u8; 4],
    pub dn_color: [u8; 4],
    pub pos: Option<(f32, f32)>,
    pub configs: Vec<CoinConfig>,
    pub quotes: Vec<CoinQuote>,
    pub revision: u64,
}

pub enum CryptoEvent {
    PosChanged(f32, f32),
}

static CRYPTO_HWND: AtomicIsize = AtomicIsize::new(0);
static THREAD_RUNNING: AtomicBool = AtomicBool::new(false);
static SNAPSHOT: OnceLock<Mutex<Option<CryptoSnapshot>>> = OnceLock::new();
static EVENTS: OnceLock<Mutex<Vec<CryptoEvent>>> = OnceLock::new();

fn snapshot_lock() -> &'static Mutex<Option<CryptoSnapshot>> {
    SNAPSHOT.get_or_init(|| Mutex::new(None))
}

fn events_lock() -> &'static Mutex<Vec<CryptoEvent>> {
    EVENTS.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn take_events() -> Vec<CryptoEvent> {
    let mut g = events_lock().lock().unwrap();
    std::mem::take(&mut *g)
}

pub fn sync(snap: CryptoSnapshot) {
    let enabled = snap.enabled;
    *snapshot_lock().lock().unwrap() = Some(snap);

    if !enabled {
        close();
        return;
    }

    let h = CRYPTO_HWND.load(Ordering::Acquire);
    if h != 0 && unsafe { IsWindow(h as HWND) != 0 } {
        unsafe {
            PostMessageW(h as HWND, WM_SYNC_CRYPTO, 0, 0);
        }
    } else if !THREAD_RUNNING.swap(true, Ordering::AcqRel) {
        std::thread::spawn(|| unsafe {
            run_crypto_window();
            THREAD_RUNNING.store(false, Ordering::Release);
        });
    }
}

pub fn close() {
    let h = CRYPTO_HWND.load(Ordering::Acquire);
    if h != 0 {
        unsafe {
            PostMessageW(h as HWND, WM_CLOSE_CRYPTO, 0, 0);
        }
    }
}

// ---------------------------------------------------------------------------
// Direct2D DCRenderTarget + DirectWrite COM FFI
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
struct D2dRenderTargetProperties {
    rt_type: u32,
    pixel_format: D2dPixelFormat,
    dpi_x: f32,
    dpi_y: f32,
    usage: u32,
    min_level: u32,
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

fn color_u8(c: [u8; 4]) -> D2dColorF {
    D2dColorF {
        r: c[0] as f32 / 255.0,
        g: c[1] as f32 / 255.0,
        b: c[2] as f32 / 255.0,
        a: c[3] as f32 / 255.0,
    }
}

struct D2dCrypto {
    d2d_factory: *mut c_void,
    dwrite_factory: *mut c_void,
    rt: *mut c_void,
    brush: *mut c_void,
    fmt_sym: *mut c_void,
    fmt_pct: *mut c_void,
    fmt_price: *mut c_void,
    fmt_range: *mut c_void,
    fmt_scale: f32,
}

impl Drop for D2dCrypto {
    fn drop(&mut self) {
        unsafe {
            com_release(self.fmt_sym);
            com_release(self.fmt_pct);
            com_release(self.fmt_price);
            com_release(self.fmt_range);
            com_release(self.brush);
            com_release(self.rt);
            com_release(self.dwrite_factory);
            com_release(self.d2d_factory);
        }
    }
}

unsafe fn create_fmt(
    dwrite_factory: *mut c_void,
    size: f32,
    bold: bool,
    h_align: u32,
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
        if bold { 700 } else { 400 },
        0,
        5,
        size,
        locale.as_ptr(),
        &mut fmt,
    );
    if hr >= 0 && !fmt.is_null() {
        let set_ta: extern "system" fn(*mut c_void, u32) -> i32 = vtable_fn(fmt, 3);
        let set_pa: extern "system" fn(*mut c_void, u32) -> i32 = vtable_fn(fmt, 4);
        set_ta(fmt, h_align);
        set_pa(fmt, 2); // CENTER
    }
    fmt
}

unsafe fn create_dc_rt(d2d_factory: *mut c_void) -> (*mut c_void, *mut c_void) {
    let props = D2dRenderTargetProperties {
        rt_type: 0,
        pixel_format: D2dPixelFormat {
            format: 87,    // DXGI_FORMAT_B8G8R8A8_UNORM
            alpha_mode: 1, // D2D1_ALPHA_MODE_PREMULTIPLIED
        },
        dpi_x: 96.0,
        dpi_y: 96.0,
        usage: 0,
        min_level: 0,
    };
    let create_dc: extern "system" fn(
        *mut c_void,
        *const D2dRenderTargetProperties,
        *mut *mut c_void,
    ) -> i32 = vtable_fn(d2d_factory, 16);
    let mut rt: *mut c_void = null_mut();
    if create_dc(d2d_factory, &props, &mut rt) < 0 || rt.is_null() {
        return (null_mut(), null_mut());
    }
    let set_text_aa: extern "system" fn(*mut c_void, u32) = vtable_fn(rt, 34);
    set_text_aa(rt, 2); // GRAYSCALE

    let create_brush: extern "system" fn(
        *mut c_void,
        *const D2dColorF,
        *const c_void,
        *mut *mut c_void,
    ) -> i32 = vtable_fn(rt, 8);
    let mut brush: *mut c_void = null_mut();
    let init = D2dColorF {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };
    create_brush(rt, &init, null(), &mut brush);
    (rt, brush)
}

impl D2dCrypto {
    unsafe fn new(total_scale: f32) -> Option<Self> {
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
        let (rt, brush) = create_dc_rt(d2d_factory);
        if rt.is_null() || brush.is_null() {
            com_release(brush);
            com_release(rt);
            com_release(dwrite_factory);
            com_release(d2d_factory);
            return None;
        }
        let mut s = Self {
            d2d_factory,
            dwrite_factory,
            rt,
            brush,
            fmt_sym: null_mut(),
            fmt_pct: null_mut(),
            fmt_price: null_mut(),
            fmt_range: null_mut(),
            fmt_scale: 0.0,
        };
        s.ensure_formats(total_scale);
        Some(s)
    }

    unsafe fn ensure_formats(&mut self, total_scale: f32) {
        if (self.fmt_scale - total_scale).abs() < 0.005 {
            return;
        }
        self.fmt_scale = total_scale;
        com_release(self.fmt_sym);
        com_release(self.fmt_pct);
        com_release(self.fmt_price);
        com_release(self.fmt_range);
        self.fmt_sym = create_fmt(self.dwrite_factory, 13.0 * total_scale, true, 0);
        self.fmt_pct = create_fmt(self.dwrite_factory, 12.5 * total_scale, true, 1);
        self.fmt_price = create_fmt(self.dwrite_factory, 21.0 * total_scale, true, 0);
        self.fmt_range = create_fmt(self.dwrite_factory, 11.0 * total_scale, false, 0);
    }

    unsafe fn recreate(&mut self) {
        com_release(self.brush);
        com_release(self.rt);
        let (rt, brush) = create_dc_rt(self.d2d_factory);
        self.rt = rt;
        self.brush = brush;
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
        f(self.rt, w.as_ptr(), w.len() as u32, fmt, &r, self.brush, 0, 0);
    }
}

struct WinState {
    dpi_scale: f32,
    snap: CryptoSnapshot,
    last_rev: u64,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    dragging: bool,
    drag_start_cursor: POINT,
    drag_start_win: POINT,
    d2d: Option<D2dCrypto>,
    mem_dc: HDC,
    dib: HBITMAP,
    dib_w: i32,
    dib_h: i32,
}

impl Drop for WinState {
    fn drop(&mut self) {
        unsafe {
            if !self.dib.is_null() {
                DeleteObject(self.dib as _);
            }
            if !self.mem_dc.is_null() {
                DeleteDC(self.mem_dc);
            }
        }
    }
}

impl WinState {
    fn compute_size(snap: &CryptoSnapshot, dpi_scale: f32) -> (i32, i32) {
        let sc = snap.scale.clamp(0.6, 1.8) * dpi_scale;
        let col_w = 152.0 * sc;
        let gap = 12.0 * sc;
        let w = (col_w * 4.0 + gap * 3.0 + 16.0 * sc).round().max(100.0) as i32;
        let h = (104.0 * sc).round().max(40.0) as i32;
        (w, h)
    }

    unsafe fn ensure_dib(&mut self) -> bool {
        if self.mem_dc.is_null() {
            self.mem_dc = CreateCompatibleDC(null_mut());
            if self.mem_dc.is_null() {
                return false;
            }
        }
        if !self.dib.is_null() && self.dib_w == self.w && self.dib_h == self.h {
            return true;
        }
        if !self.dib.is_null() {
            DeleteObject(self.dib as _);
            self.dib = null_mut();
        }
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = self.w;
        bmi.bmiHeader.biHeight = -self.h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;
        let mut bits: *mut c_void = null_mut();
        let hbm = CreateDIBSection(self.mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if hbm.is_null() {
            return false;
        }
        SelectObject(self.mem_dc, hbm as _);
        self.dib = hbm;
        self.dib_w = self.w;
        self.dib_h = self.h;
        true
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

unsafe fn apply_win_props(hwnd: HWND, st: &mut WinState) {
    let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    if st.snap.passthrough {
        ex |= WS_EX_TRANSPARENT;
    } else {
        ex &= !WS_EX_TRANSPARENT;
    }
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex as isize);

    if st.snap.keep_in_screen && !st.dragging {
        let work = monitor_work_area(st.x + st.w / 2, st.y + st.h / 2);
        st.x = st.x.clamp(work.left, (work.right - st.w).max(work.left));
        st.y = st.y.clamp(work.top, (work.bottom - st.h).max(work.top));
    }

    let z = match st.snap.level {
        CryptoLevel::AlwaysOnTop => HWND_TOPMOST,
        CryptoLevel::Normal => HWND_NOTOPMOST,
        CryptoLevel::AlwaysOnBottom => HWND_BOTTOM,
    };
    SetWindowPos(hwnd, z, st.x, st.y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
}

unsafe fn render_layered(hwnd: HWND, st: &mut WinState) {
    if !st.ensure_dib() {
        return;
    }
    let total_scale = st.snap.scale.clamp(0.6, 1.8) * st.dpi_scale;
    if st.d2d.is_none() {
        st.d2d = D2dCrypto::new(total_scale);
    }
    let Some(d2d) = st.d2d.as_mut() else {
        return;
    };
    if d2d.rt.is_null() || d2d.brush.is_null() {
        return;
    }
    d2d.ensure_formats(total_scale);

    let sub_rc = RECT {
        left: 0,
        top: 0,
        right: st.w,
        bottom: st.h,
    };
    let bind_dc: extern "system" fn(*mut c_void, HDC, *const RECT) -> i32 = vtable_fn(d2d.rt, 57);
    if bind_dc(d2d.rt, st.mem_dc, &sub_rc) < 0 {
        return;
    }

    let begin_draw: extern "system" fn(*mut c_void) = vtable_fn(d2d.rt, 48);
    let clear: extern "system" fn(*mut c_void, *const D2dColorF) = vtable_fn(d2d.rt, 47);
    let end_draw: extern "system" fn(*mut c_void, *mut u64, *mut u64) -> i32 =
        vtable_fn(d2d.rt, 49);

    begin_draw(d2d.rt);
    let transparent = D2dColorF {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };
    clear(d2d.rt, &transparent);

    if st.snap.bg_alpha > 0 {
        let rr = D2dRoundedRect {
            rect: D2dRectF {
                left: 0.0,
                top: 0.0,
                right: st.w as f32,
                bottom: st.h as f32,
            },
            radius_x: 10.0 * total_scale,
            radius_y: 10.0 * total_scale,
        };
        d2d.fill_rounded_rect(
            rr,
            D2dColorF {
                r: 0x0f as f32 / 255.0,
                g: 0x17 as f32 / 255.0,
                b: 0x2a as f32 / 255.0,
                a: st.snap.bg_alpha as f32 / 255.0,
            },
        );
    }

    let col_w = 152.0 * total_scale;
    let gap = 12.0 * total_scale;
    let pad = 8.0 * total_scale;
    let sym_col = color_u8(st.snap.sym_color);
    let range_col = color_u8(st.snap.range_color);
    let up_col = color_u8(st.snap.up_color);
    let dn_col = color_u8(st.snap.dn_color);

    for (idx, cfg) in st.snap.configs.iter().take(4).enumerate() {
        let q = st.snap.quotes.get(idx);
        let x = pad + (col_w + gap) * idx as f32;
        let y = pad;

        let tag = if cfg.futures {
            format!("{} 永续", cfg.symbol)
        } else {
            cfg.symbol.clone()
        };
        d2d.draw_text(
            &tag,
            D2dRectF {
                left: x,
                top: y,
                right: x + col_w - 58.0 * total_scale,
                bottom: y + 20.0 * total_scale,
            },
            d2d.fmt_sym,
            sym_col,
        );

        let (pct_str, pct_col) = match q.filter(|q| q.ok) {
            Some(q) => (
                format!("{:+.2}%", q.change_pct),
                if q.change_pct >= 0.0 { up_col } else { dn_col },
            ),
            None => ("--".into(), range_col),
        };
        d2d.draw_text(
            &pct_str,
            D2dRectF {
                left: x + col_w - 64.0 * total_scale,
                top: y,
                right: x + col_w,
                bottom: y + 20.0 * total_scale,
            },
            d2d.fmt_pct,
            pct_col,
        );

        let (price_str, price_col) = match q.filter(|q| q.ok) {
            Some(q) => {
                let col = if q.prev_price.map_or(false, |pv| q.last_price < pv)
                    || q.change_pct < 0.0
                {
                    dn_col
                } else {
                    up_col
                };
                (crypto::fmt_price(q.last_price, cfg.decimals), col)
            }
            None => ("--".into(), range_col),
        };
        d2d.draw_text(
            &price_str,
            D2dRectF {
                left: x,
                top: y + 24.0 * total_scale,
                right: x + col_w,
                bottom: y + 56.0 * total_scale,
            },
            d2d.fmt_price,
            price_col,
        );

        let range_str = match q.filter(|q| q.ok) {
            Some(q) => format!(
                "高:{} 低:{}",
                crypto::fmt_price(q.high, cfg.decimals),
                crypto::fmt_price(q.low, cfg.decimals)
            ),
            None => "等待行情…".into(),
        };
        d2d.draw_text(
            &range_str,
            D2dRectF {
                left: x,
                top: y + 60.0 * total_scale,
                right: x + col_w,
                bottom: y + 80.0 * total_scale,
            },
            d2d.fmt_range,
            range_col,
        );
    }

    let hr = end_draw(d2d.rt, null_mut(), null_mut());
    if hr == D2DERR_RECREATE_TARGET {
        d2d.recreate();
        return;
    }

    let pt_dst = POINT { x: st.x, y: st.y };
    let sz = SIZE {
        cx: st.w,
        cy: st.h,
    };
    let pt_src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    UpdateLayeredWindow(
        hwnd,
        null_mut(),
        &pt_dst,
        &sz,
        st.mem_dc,
        &pt_src,
        0,
        &blend,
        ULW_ALPHA,
    );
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
    st.last_rev = new_snap.revision;
    let (nw, nh) = WinState::compute_size(&new_snap, st.dpi_scale);
    st.w = nw;
    st.h = nh;
    if let Some((lx, ly)) = new_snap.pos {
        if !st.dragging {
            st.x = (lx * st.dpi_scale).round() as i32;
            st.y = (ly * st.dpi_scale).round() as i32;
        }
    }
    st.snap = new_snap;
    apply_win_props(hwnd, st);
    render_layered(hwnd, st);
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
            SetTimer(hwnd, TIMER_REPAINT, 1000, None);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SYNC_CRYPTO => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinState;
            if !ptr.is_null() {
                pull_snapshot(hwnd, &mut *ptr);
            }
            0
        }
        WM_CLOSE_CRYPTO => {
            DestroyWindow(hwnd);
            0
        }
        WM_TIMER => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                if let Some(latest) = snapshot_lock().lock().unwrap().clone() {
                    if latest.revision != st.last_rev {
                        pull_snapshot(hwnd, st);
                    }
                }
            }
            0
        }
        WM_LBUTTONDOWN => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                if st.snap.draggable && !st.snap.passthrough {
                    let mut cp: POINT = std::mem::zeroed();
                    if GetCursorPos(&mut cp) != 0 {
                        SetCapture(hwnd);
                        st.dragging = true;
                        st.drag_start_cursor = cp;
                        st.drag_start_win = POINT { x: st.x, y: st.y };
                    }
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                if st.dragging {
                    let mut cp: POINT = std::mem::zeroed();
                    if GetCursorPos(&mut cp) != 0 {
                        let mut nx = st.drag_start_win.x + (cp.x - st.drag_start_cursor.x);
                        let mut ny = st.drag_start_win.y + (cp.y - st.drag_start_cursor.y);
                        if st.snap.keep_in_screen {
                            let work = monitor_work_area(nx + st.w / 2, ny + st.h / 2);
                            nx = nx.clamp(work.left, (work.right - st.w).max(work.left));
                            ny = ny.clamp(work.top, (work.bottom - st.h).max(work.top));
                        }
                        st.x = nx;
                        st.y = ny;
                        SetWindowPos(
                            hwnd,
                            null_mut(),
                            nx,
                            ny,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOACTIVATE | 0x0004, // SWP_NOZORDER
                        );
                    }
                }
            }
            0
        }
        WM_LBUTTONUP => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                if st.dragging {
                    ReleaseCapture();
                    st.dragging = false;
                    events_lock().lock().unwrap().push(CryptoEvent::PosChanged(
                        st.x as f32 / st.dpi_scale,
                        st.y as f32 / st.dpi_scale,
                    ));
                }
            }
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_REPAINT);
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinState;
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            CRYPTO_HWND.store(0, Ordering::Release);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn run_crypto_window() {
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
    let dpi_scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };

    let (w, h) = WinState::compute_size(&snap, dpi_scale);
    let work = monitor_work_area(960, 540);
    let (x, y) = if let Some((lx, ly)) = snap.pos {
        (
            (lx * dpi_scale).round() as i32,
            (ly * dpi_scale).round() as i32,
        )
    } else {
        (
            work.left + ((work.right - work.left - w) / 2).max(0),
            work.top + (8.0 * dpi_scale).round() as i32,
        )
    };

    let rev = snap.revision;
    let state = Box::new(WinState {
        dpi_scale,
        snap,
        last_rev: rev,
        x,
        y,
        w,
        h,
        dragging: false,
        drag_start_cursor: POINT { x: 0, y: 0 },
        drag_start_win: POINT { x: 0, y: 0 },
        d2d: None,
        mem_dc: null_mut(),
        dib: null_mut(),
        dib_w: 0,
        dib_h: 0,
    });

    let hinst = GetModuleHandleW(null());
    let cls = wide("WinBoxNativeCrypto");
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

    let mut ex_style = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
    if state.snap.passthrough {
        ex_style |= WS_EX_TRANSPARENT;
    }

    let raw_ptr = Box::into_raw(state);
    let hwnd = CreateWindowExW(
        ex_style,
        cls.as_ptr(),
        wide("WinBox 数字货币").as_ptr(),
        WS_POPUP,
        x,
        y,
        w,
        h,
        null_mut(),
        null_mut(),
        hinst,
        raw_ptr as *mut _,
    );
    if hwnd.is_null() {
        drop(Box::from_raw(raw_ptr));
        return;
    }
    CRYPTO_HWND.store(hwnd as isize, Ordering::Release);

    let ptr = raw_ptr as *mut WinState;
    apply_win_props(hwnd, &mut *ptr);
    render_layered(hwnd, &mut *ptr);
    ShowWindow(hwnd, SW_SHOWNOACTIVATE);

    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

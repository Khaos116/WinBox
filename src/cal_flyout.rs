//! 原生 Win32 + Direct2D / DirectWrite 锐利抗锯齿日历弹窗（替代 GDI，解决模糊与圆形锯齿问题）。
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use chrono::{Datelike, Local, NaiveDate};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW,
    GetForegroundWindow, GetMessageW, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId,
    IsWindow, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowsHookExW, ShowWindow,
    TranslateMessage, UnhookWindowsHookEx, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA,
    HHOOK, IDC_ARROW, MSG, MSLLHOOKSTRUCT, SW_SHOW, WA_INACTIVE, WH_MOUSE_LL, WM_ACTIVATE, WM_APP,
    WM_CREATE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEMOVE,
    WM_NCLBUTTONDOWN, WM_PAINT, WM_RBUTTONDOWN, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;
const D2DERR_RECREATE_TARGET: i32 = 0x8899_000Cu32 as i32;

use crate::birthday::{self, BirthdayEntry};
use crate::lunar::{self, DayMark, Holidays};
use crate::sysutil::wide;

static FLYOUT_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static MOUSE_HOOK: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static SHOW_MAIN_REQ: AtomicBool = AtomicBool::new(false);
static HOLIDAYS_CACHE: OnceLock<Arc<Holidays>> = OnceLock::new();
static EPOCH: OnceLock<Instant> = OnceLock::new();
static LAST_DEACTIVATE_MS: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    let base = EPOCH.get_or_init(Instant::now);
    base.elapsed().as_millis() as u64 + 1
}

const WM_CLOSE_FLYOUT: u32 = WM_APP + 20;
const TIMER_TICK: usize = 1;

// ---------------------------------------------------------------------------
// 轻量级 Direct2D / DirectWrite COM FFI（零额外 crate 体积）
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
#[derive(Clone, Copy)]
struct D2dPoint2F {
    x: f32,
    y: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D2dEllipse {
    point: D2dPoint2F,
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

fn color_f(r: u8, g: u8, b: u8) -> D2dColorF {
    D2dColorF {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
}

fn rect_f(r: &RECT) -> D2dRectF {
    D2dRectF {
        left: r.left as f32,
        top: r.top as f32,
        right: r.right as f32,
        bottom: r.bottom as f32,
    }
}

struct TextFormats {
    clock: *mut c_void,
    sub: *mut c_void,
    month: *mut c_void,
    btn: *mut c_void,
    week: *mut c_void,
    day: *mut c_void,
    lunar: *mut c_void,
    badge: *mut c_void,
    bday: *mut c_void,
}

impl Drop for TextFormats {
    fn drop(&mut self) {
        unsafe {
            for p in [
                self.clock,
                self.sub,
                self.month,
                self.btn,
                self.week,
                self.day,
                self.lunar,
                self.badge,
                self.bday,
            ] {
                com_release(p);
            }
        }
    }
}

struct D2dContext {
    d2d_factory: *mut c_void,
    dwrite_factory: *mut c_void,
    rt: *mut c_void,
    brush: *mut c_void,
    formats: TextFormats,
}

impl Drop for D2dContext {
    fn drop(&mut self) {
        unsafe {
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
    bold: bool,
    h_align: u32,
    v_align: u32,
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
        0, // DWRITE_FONT_STYLE_NORMAL
        5, // DWRITE_FONT_STRETCH_NORMAL
        size,
        locale.as_ptr(),
        &mut fmt,
    );
    if hr >= 0 && !fmt.is_null() {
        let set_ta: extern "system" fn(*mut c_void, u32) -> i32 = vtable_fn(fmt, 3);
        let set_pa: extern "system" fn(*mut c_void, u32) -> i32 = vtable_fn(fmt, 4);
        set_ta(fmt, h_align);
        set_pa(fmt, v_align);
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
        rt_type: 0, // DEFAULT
        pixel_format: D2dPixelFormat {
            format: 0,     // UNKNOWN
            alpha_mode: 0, // UNKNOWN
        },
        // 1 DIP == 1 physical pixel，匹配已按 scale 缩放的坐标，线条与字号最锐利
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
    let hr = create_rt(d2d_factory, &props, &hwnd_props, &mut rt);
    if hr < 0 || rt.is_null() {
        return (null_mut(), null_mut());
    }
    // 灰度抗锯齿（DirectWrite 伽马校正，暗底无彩边、与 Windows Terminal 一致锐利）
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

impl D2dContext {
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
        // DWRITE_TEXT_ALIGNMENT: 0=LEADING, 1=TRAILING, 2=CENTER
        // DWRITE_PARAGRAPH_ALIGNMENT: 0=NEAR, 1=FAR, 2=CENTER
        let formats = TextFormats {
            clock: create_text_format(dwrite_factory, 34.0 * scale, true, 0, 2),
            sub: create_text_format(dwrite_factory, 13.5 * scale, false, 0, 2),
            month: create_text_format(dwrite_factory, 16.5 * scale, false, 0, 2),
            btn: create_text_format(dwrite_factory, 12.5 * scale, false, 2, 2),
            week: create_text_format(dwrite_factory, 13.0 * scale, false, 2, 2),
            day: create_text_format(dwrite_factory, 15.5 * scale, true, 2, 2),
            lunar: create_text_format(dwrite_factory, 10.5 * scale, false, 2, 2),
            badge: create_text_format(dwrite_factory, 9.5 * scale, true, 1, 2),
            bday: create_text_format(dwrite_factory, 12.0 * scale, false, 0, 2),
        };
        Some(Self {
            d2d_factory,
            dwrite_factory,
            rt,
            brush,
            formats,
        })
    }

    unsafe fn recreate(&mut self, hwnd: HWND, w: i32, h: i32) {
        com_release(self.brush);
        com_release(self.rt);
        let (rt, brush) = create_hwnd_rt(self.d2d_factory, hwnd, w, h);
        self.rt = rt;
        self.brush = brush;
    }

    #[inline]
    unsafe fn set_color(&self, col: D2dColorF) {
        let f: extern "system" fn(*mut c_void, *const D2dColorF) = vtable_fn(self.brush, 8);
        f(self.brush, &col);
    }

    #[inline]
    unsafe fn fill_rect(&self, r: D2dRectF, col: D2dColorF) {
        self.set_color(col);
        let f: extern "system" fn(*mut c_void, *const D2dRectF, *mut c_void) = vtable_fn(self.rt, 17);
        f(self.rt, &r, self.brush);
    }

    #[inline]
    unsafe fn fill_rounded_rect(&self, rr: D2dRoundedRect, col: D2dColorF) {
        self.set_color(col);
        let f: extern "system" fn(*mut c_void, *const D2dRoundedRect, *mut c_void) =
            vtable_fn(self.rt, 19);
        f(self.rt, &rr, self.brush);
    }

    #[inline]
    unsafe fn draw_rounded_rect(&self, rr: D2dRoundedRect, col: D2dColorF, stroke: f32) {
        self.set_color(col);
        let f: extern "system" fn(*mut c_void, *const D2dRoundedRect, *mut c_void, f32, *mut c_void) =
            vtable_fn(self.rt, 18);
        f(self.rt, &rr, self.brush, stroke, null_mut());
    }

    #[inline]
    unsafe fn fill_ellipse(&self, e: D2dEllipse, col: D2dColorF) {
        self.set_color(col);
        let f: extern "system" fn(*mut c_void, *const D2dEllipse, *mut c_void) =
            vtable_fn(self.rt, 21);
        f(self.rt, &e, self.brush);
    }

    #[inline]
    unsafe fn draw_ellipse(&self, e: D2dEllipse, col: D2dColorF, stroke: f32) {
        self.set_color(col);
        let f: extern "system" fn(*mut c_void, *const D2dEllipse, *mut c_void, f32, *mut c_void) =
            vtable_fn(self.rt, 20);
        f(self.rt, &e, self.brush, stroke, null_mut());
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

    unsafe fn measure_text_width(&self, text: &str, fmt: *mut c_void) -> f32 {
        if fmt.is_null() || text.is_empty() {
            return 0.0;
        }
        #[repr(C)]
        struct DwriteTextMetrics {
            left: f32,
            top: f32,
            width: f32,
            width_including_trailing_whitespace: f32,
            height: f32,
            layout_width: f32,
            layout_height: f32,
            max_bidi_reordering_depth: u32,
            line_count: u32,
        }
        let create_layout: extern "system" fn(
            *mut c_void,
            *const u16,
            u32,
            *mut c_void,
            f32,
            f32,
            *mut *mut c_void,
        ) -> i32 = vtable_fn(self.dwrite_factory, 18);
        let w: Vec<u16> = text.encode_utf16().collect();
        let mut layout: *mut c_void = null_mut();
        let hr = create_layout(
            self.dwrite_factory,
            w.as_ptr(),
            w.len() as u32,
            fmt,
            10000.0,
            100.0,
            &mut layout,
        );
        if hr < 0 || layout.is_null() {
            return 0.0;
        }
        let get_metrics: extern "system" fn(*mut c_void, *mut DwriteTextMetrics) -> i32 =
            vtable_fn(layout, 60);
        let mut m: DwriteTextMetrics = std::mem::zeroed();
        let mhr = get_metrics(layout, &mut m);
        com_release(layout);
        if mhr >= 0 {
            m.width_including_trailing_whitespace
        } else {
            0.0
        }
    }

    unsafe fn draw_rich_right_aligned(
        &self,
        segments: &[(String, D2dColorF)],
        right_x: f32,
        min_left: f32,
        top: f32,
        bottom: f32,
        fmt: *mut c_void,
    ) {
        if segments.is_empty() || fmt.is_null() {
            return;
        }
        let widths: Vec<f32> = segments
            .iter()
            .map(|(s, _)| self.measure_text_width(s, fmt))
            .collect();
        let total: f32 = widths.iter().sum();
        let mut x = (right_x - total).max(min_left);
        for ((text, col), w) in segments.iter().zip(widths.iter()) {
            let r = D2dRectF {
                left: x,
                top,
                right: (x + *w + 2.0).min(right_x + 2.0),
                bottom,
            };
            if r.right > r.left {
                self.draw_text(text, r, fmt, *col);
            }
            x += *w;
        }
    }
}

// ---------------------------------------------------------------------------
// 日历状态与绘制逻辑
// ---------------------------------------------------------------------------

fn compact_lunar_month(m: &str) -> &str {
    match m {
        "十一月" => "冬月",
        "十二月" => "腊月",
        _ => m,
    }
}

struct FlyoutState {
    scale: f32,
    view: NaiveDate,
    selected: NaiveDate,
    clicked_day: Option<NaiveDate>,
    hover_cell: Option<usize>,
    hover_btn: Option<u8>, // 1=今天, 2=主界面, 3=上月, 4=下月
    tracking_mouse: bool,
    holidays: Arc<Holidays>,
    birthdays: Arc<Vec<BirthdayEntry>>,
    w: i32,
    h: i32,
    cell_w: i32,
    cell_h: i32,
    grid_left: i32,
    grid_top: i32,
    btn_today: RECT,
    btn_main: RECT,
    btn_prev: RECT,
    btn_next: RECT,
    d2d: Option<D2dContext>,
}

impl FlyoutState {
    fn new(scale: f32, holidays: Arc<Holidays>, birthdays: Arc<Vec<BirthdayEntry>>) -> Self {
        let today = Local::now().date_naive();
        let pad = (18.0 * scale).round() as i32;
        let cell_w = (58.0 * scale).round() as i32;
        let cell_h = (50.0 * scale).round() as i32;
        let w = pad * 2 + cell_w * 7;
        let grid_top = (158.0 * scale).round() as i32;
        let h = grid_top + cell_h * 6 + (16.0 * scale).round() as i32;

        let s = |v: f32| (v * scale).round() as i32;
        let btn_main = RECT {
            left: w - pad - s(64.0),
            top: pad + s(4.0),
            right: w - pad,
            bottom: pad + s(30.0),
        };
        let btn_today = RECT {
            left: btn_main.left - s(56.0),
            top: pad + s(4.0),
            right: btn_main.left - s(8.0),
            bottom: pad + s(30.0),
        };
        let nav_y = s(100.0);
        let btn_next = RECT {
            left: w - pad - s(30.0),
            top: nav_y,
            right: w - pad,
            bottom: nav_y + s(26.0),
        };
        let btn_prev = RECT {
            left: btn_next.left - s(36.0),
            top: nav_y,
            right: btn_next.left - s(6.0),
            bottom: nav_y + s(26.0),
        };

        Self {
            scale,
            view: today,
            selected: today,
            clicked_day: None,
            hover_cell: None,
            hover_btn: None,
            tracking_mouse: false,
            holidays,
            birthdays,
            w,
            h,
            cell_w,
            cell_h,
            grid_left: pad,
            grid_top,
            btn_today,
            btn_main,
            btn_prev,
            btn_next,
            d2d: None,
        }
    }
}

fn pt_in_rect(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn add_months(d: NaiveDate, delta: i32) -> NaiveDate {
    let total = d.year() * 12 + d.month() as i32 - 1 + delta;
    let (y, m) = (total.div_euclid(12), total.rem_euclid(12) as u32 + 1);
    NaiveDate::from_ymd_opt(y, m, 1).unwrap_or(d)
}

unsafe fn draw_btn(d2d: &D2dContext, r: &RECT, label: &str, hovered: bool, scale: f32) {
    let rf = rect_f(r);
    let rad = 5.0 * scale;
    let rr = D2dRoundedRect {
        rect: D2dRectF {
            left: rf.left + 0.5,
            top: rf.top + 0.5,
            right: rf.right - 0.5,
            bottom: rf.bottom - 0.5,
        },
        radius_x: rad,
        radius_y: rad,
    };
    let bg = if hovered {
        color_f(0x37, 0x41, 0x51)
    } else {
        color_f(0x2a, 0x33, 0x42)
    };
    d2d.fill_rounded_rect(rr, bg);
    d2d.draw_rounded_rect(rr, color_f(0x47, 0x55, 0x69), 1.0);
    d2d.draw_text(label, rf, d2d.formats.btn, color_f(0xe5, 0xe7, 0xeb));
}

fn build_birthday_segments(st: &FlyoutState, today: NaiveDate) -> Vec<(String, D2dColorF)> {
    let text_col = color_f(0xcb, 0xd5, 0xe1);
    let palette = [
        color_f(0xfb, 0xbf, 0x24), // 琥珀金
        color_f(0xf4, 0x72, 0xb6), // 樱花粉
        color_f(0x38, 0xbd, 0xf8), // 天空蓝
        color_f(0x4a, 0xde, 0x80), // 翠绿
        color_f(0xa7, 0x8b, 0xfa), // 淡紫
    ];

    if let Some(d) = st.clicked_day {
        let on_day = birthday::birthdays_on_date(&st.birthdays, d);
        if !on_day.is_empty() {
            let has_solar = on_day.iter().any(|b| !b.is_lunar);
            let has_lunar = on_day.iter().any(|b| b.is_lunar);
            let mut segs = Vec::new();
            match (has_solar, has_lunar) {
                (false, true) => {
                    if let Some(l) = lunar::lunar_of(d) {
                        segs.push((
                            compact_lunar_month(&l.month).to_string(),
                            color_f(0x38, 0xbd, 0xf8),
                        ));
                        segs.push((l.day, color_f(0x4a, 0xde, 0x80)));
                    } else {
                        segs.push((d.month().to_string(), color_f(0x38, 0xbd, 0xf8)));
                        segs.push(("月".into(), text_col));
                        segs.push((d.day().to_string(), color_f(0x4a, 0xde, 0x80)));
                        segs.push(("日".into(), text_col));
                    }
                }
                (true, false) => {
                    segs.push((d.month().to_string(), color_f(0x38, 0xbd, 0xf8)));
                    segs.push(("月".into(), text_col));
                    segs.push((d.day().to_string(), color_f(0x4a, 0xde, 0x80)));
                    segs.push(("日".into(), text_col));
                }
                _ => {
                    segs.push((d.month().to_string(), color_f(0x38, 0xbd, 0xf8)));
                    segs.push(("月".into(), text_col));
                    segs.push((d.day().to_string(), color_f(0x4a, 0xde, 0x80)));
                    segs.push(("日".into(), text_col));
                    if let Some(l) = lunar::lunar_of(d) {
                        segs.push(("/".into(), text_col));
                        segs.push((
                            compact_lunar_month(&l.month).to_string(),
                            color_f(0x38, 0xbd, 0xf8),
                        ));
                        segs.push((l.day, color_f(0x4a, 0xde, 0x80)));
                    }
                }
            }
            segs.push(("是".into(), text_col));
            for (i, b) in on_day.iter().enumerate() {
                if i > 0 {
                    segs.push(("/".into(), text_col));
                }
                let col = match i % 3 {
                    0 => color_f(0xfb, 0xbf, 0x24),
                    1 => color_f(0xf4, 0x72, 0xb6),
                    _ => color_f(0xa7, 0x8b, 0xfa),
                };
                segs.push((b.name.trim().to_string(), col));
            }
            segs.push(("的".into(), text_col));
            match (has_solar, has_lunar) {
                (true, false) => segs.push(("公历".into(), color_f(0x2d, 0xd4, 0xbf))),
                (false, true) => segs.push(("农历".into(), color_f(0xf4, 0x72, 0xb6))),
                _ => {
                    segs.push(("公历".into(), color_f(0x2d, 0xd4, 0xbf)));
                    segs.push(("/".into(), text_col));
                    segs.push(("农历".into(), color_f(0xf4, 0x72, 0xb6)));
                }
            }
            segs.push(("生日".into(), text_col));
            return segs;
        }
    }

    let upcoming = birthday::upcoming_birthdays(&st.birthdays, today);
    if upcoming.is_empty() {
        return Vec::new();
    }
    if upcoming.len() == 1 {
        let u = &upcoming[0];
        if u.days_left == 0 {
            return vec![
                ("今天是".into(), text_col),
                (u.name.clone(), color_f(0xf4, 0x72, 0xb6)),
                ("的生日，记得送上祝福".into(), text_col),
            ];
        } else {
            return vec![
                ("距离".into(), text_col),
                (u.name.clone(), color_f(0xfb, 0xbf, 0x24)),
                ("的生日仅剩".into(), text_col),
                (u.days_left.to_string(), color_f(0x38, 0xbd, 0xf8)),
                ("天".into(), text_col),
            ];
        }
    }

    let mut segs = vec![("最近".into(), text_col)];
    for (i, u) in upcoming.iter().enumerate() {
        if i > 0 {
            segs.push(("/".into(), text_col));
        }
        segs.push((u.name.clone(), palette[i % palette.len()]));
    }
    segs.push(("生日".into(), text_col));
    segs
}

unsafe fn paint_flyout(hwnd: HWND, st: &mut FlyoutState) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    BeginPaint(hwnd, &mut ps);

    if st.d2d.is_none() {
        st.d2d = D2dContext::new(hwnd, st.w, st.h, st.scale);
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

    begin_draw(d2d.rt);
    let bg = color_f(0x1f, 0x26, 0x33);
    clear(d2d.rt, &bg);

    let sc = st.scale;
    let pad = st.grid_left as f32;
    let now = Local::now();
    let today = now.date_naive();

    // 大时钟
    let clock_r = D2dRectF {
        left: pad,
        top: pad - 2.0 * sc,
        right: st.btn_today.left as f32 - 8.0 * sc,
        bottom: pad + 40.0 * sc,
    };
    d2d.draw_text(
        &now.format("%H:%M:%S").to_string(),
        clock_r,
        d2d.formats.clock,
        color_f(0xf3, 0xf4, 0xf6),
    );

    // 今天 & 主界面 按钮
    draw_btn(d2d, &st.btn_today, "今天", st.hover_btn == Some(1), sc);
    draw_btn(d2d, &st.btn_main, "主界面", st.hover_btn == Some(2), sc);

    // 公历 + 农历副标题
    let lunar_sub = lunar::lunar_of(today)
        .map(|l| format!(" {}{}", compact_lunar_month(&l.month), l.day))
        .unwrap_or_default();
    let date_text = format!(
        "{}年{}月{}日{}",
        today.year(),
        today.month(),
        today.day(),
        lunar_sub
    );
    let date_r = D2dRectF {
        left: pad,
        top: pad + 42.0 * sc,
        right: st.w as f32 - pad,
        bottom: pad + 64.0 * sc,
    };
    d2d.draw_text(
        &date_text,
        date_r,
        d2d.formats.sub,
        color_f(0x9c, 0xa3, 0xaf),
    );

    // 生日提示：位于「今天/主界面」按钮下方，日期和农历右侧，与主界面按钮右对齐
    let bday_segments = build_birthday_segments(st, today);
    if !bday_segments.is_empty() {
        let date_w = d2d.measure_text_width(&date_text, d2d.formats.sub);
        let min_left = pad + date_w + 8.0 * sc;
        d2d.draw_rich_right_aligned(
            &bday_segments,
            st.btn_main.right as f32,
            min_left,
            pad + 42.0 * sc,
            pad + 64.0 * sc,
            d2d.formats.bday,
        );
    }

    // 分割线
    let div_y = (pad + 72.0 * sc).round();
    d2d.fill_rect(
        D2dRectF {
            left: pad,
            top: div_y,
            right: st.w as f32 - pad,
            bottom: div_y + 1.0,
        },
        color_f(0x33, 0x41, 0x55),
    );

    // 月份标题与切换按钮
    let mon_r = D2dRectF {
        left: pad,
        top: st.btn_prev.top as f32,
        right: st.btn_prev.left as f32 - 8.0 * sc,
        bottom: st.btn_prev.bottom as f32,
    };
    d2d.draw_text(
        &format!("{}年{}月", st.view.year(), st.view.month()),
        mon_r,
        d2d.formats.month,
        color_f(0xe5, 0xe7, 0xeb),
    );
    draw_btn(d2d, &st.btn_prev, "←", st.hover_btn == Some(3), sc);
    draw_btn(d2d, &st.btn_next, "→", st.hover_btn == Some(4), sc);

    // 星期表头
    let week_top = st.grid_top as f32 - 24.0 * sc;
    for (col, w_str) in ["一", "二", "三", "四", "五", "六", "日"].iter().enumerate() {
        let r = D2dRectF {
            left: (st.grid_left + (col as i32) * st.cell_w) as f32,
            top: week_top,
            right: (st.grid_left + ((col + 1) as i32) * st.cell_w) as f32,
            bottom: st.grid_top as f32,
        };
        d2d.draw_text(w_str, r, d2d.formats.week, color_f(0xb4, 0xbc, 0xc8));
    }

    // 42 格月历
    let first = NaiveDate::from_ymd_opt(st.view.year(), st.view.month(), 1).unwrap();
    let lead = first.weekday().num_days_from_monday() as i64;
    let start = first - chrono::Duration::days(lead);
    let rad = st.cell_w.min(st.cell_h) as f32 * 0.44;

    for row in 0..6 {
        for col in 0..7 {
            let idx = row * 7 + col;
            let d = start + chrono::Duration::days(idx as i64);
            let left = (st.grid_left + (col as i32) * st.cell_w) as f32;
            let top = (st.grid_top + (row as i32) * st.cell_h) as f32;
            let cx = left + st.cell_w as f32 * 0.5;
            let cy = top + st.cell_h as f32 * 0.5;

            let in_month = d.month() == st.view.month();
            let is_today = d == today;
            let is_selected = d == st.selected && !is_today;
            let hovered = st.hover_cell == Some(idx);
            let mark = st.holidays.mark(d);
            let is_weekend = d.weekday().num_days_from_monday() >= 5;

            let ellipse = D2dEllipse {
                point: D2dPoint2F { x: cx, y: cy },
                radius_x: rad,
                radius_y: rad,
            };
            if is_today {
                d2d.fill_ellipse(ellipse, color_f(0x4a, 0x89, 0xf3));
            } else if is_selected {
                d2d.draw_ellipse(ellipse, color_f(0x4a, 0x89, 0xf3), 1.8 * sc);
            } else if hovered {
                d2d.fill_ellipse(ellipse, color_f(0x2d, 0x36, 0x46));
            }

            let day_color = if is_today {
                color_f(255, 255, 255)
            } else if !in_month {
                color_f(0x6b, 0x72, 0x80)
            } else if is_weekend || mark == DayMark::Off {
                color_f(0xef, 0x53, 0x50)
            } else {
                color_f(0xf3, 0xf4, 0xf6)
            };

            let day_r = D2dRectF {
                left,
                top: top + 5.0 * sc,
                right: left + st.cell_w as f32,
                bottom: top + 27.0 * sc,
            };
            d2d.draw_text(&d.day().to_string(), day_r, d2d.formats.day, day_color);

            let special = lunar::solar_term(d)
                .or_else(|| lunar::lunar_festival(d))
                .or_else(|| lunar::solar_festival(d));
            let sub = special
                .map(|s| s.to_string())
                .or_else(|| {
                    lunar::lunar_of(d).map(|l| {
                        if l.is_first_day {
                            compact_lunar_month(&l.month).to_string()
                        } else {
                            l.day
                        }
                    })
                })
                .unwrap_or_default();

            let sub_color = if is_today {
                color_f(0xe0, 0xf2, 0xfe)
            } else if !in_month {
                color_f(0x6b, 0x72, 0x80)
            } else if special.is_some() {
                color_f(0x58, 0xa6, 0xff)
            } else {
                color_f(0xb4, 0xbc, 0xc8)
            };

            let sub_r = D2dRectF {
                left,
                top: top + 26.0 * sc,
                right: left + st.cell_w as f32,
                bottom: top + 44.0 * sc,
            };
            d2d.draw_text(&sub, sub_r, d2d.formats.lunar, sub_color);

            match mark {
                DayMark::Off => {
                    let br = D2dRectF {
                        left,
                        top: top + 2.0 * sc,
                        right: left + st.cell_w as f32 - 5.0 * sc,
                        bottom: top + 16.0 * sc,
                    };
                    d2d.draw_text("休", br, d2d.formats.badge, color_f(0xef, 0x53, 0x50));
                }
                DayMark::Work => {
                    let br = D2dRectF {
                        left,
                        top: top + 2.0 * sc,
                        right: left + st.cell_w as f32 - 5.0 * sc,
                        bottom: top + 16.0 * sc,
                    };
                    d2d.draw_text("班", br, d2d.formats.badge, color_f(0x3f, 0xb9, 0x50));
                }
                DayMark::None => {}
            }
        }
    }

    let hr = end_draw(d2d.rt, null_mut(), null_mut());
    EndPaint(hwnd, &ps);

    if hr == D2DERR_RECREATE_TARGET {
        if let Some(d2d_mut) = st.d2d.as_mut() {
            d2d_mut.recreate(hwnd, st.w, st.h);
            InvalidateRect(hwnd, null(), 0);
        }
    }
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
            SetTimer(hwnd, TIMER_TICK, 500, None);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut FlyoutState;
            if !ptr.is_null() {
                paint_flyout(hwnd, &mut *ptr);
            }
            0
        }
        WM_TIMER => {
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_MOUSEMOVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut FlyoutState;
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
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                let new_btn = if pt_in_rect(&st.btn_today, x, y) {
                    Some(1)
                } else if pt_in_rect(&st.btn_main, x, y) {
                    Some(2)
                } else if pt_in_rect(&st.btn_prev, x, y) {
                    Some(3)
                } else if pt_in_rect(&st.btn_next, x, y) {
                    Some(4)
                } else {
                    None
                };
                let new_cell = if x >= st.grid_left
                    && x < st.grid_left + st.cell_w * 7
                    && y >= st.grid_top
                    && y < st.grid_top + st.cell_h * 6
                {
                    let col = ((x - st.grid_left) / st.cell_w) as usize;
                    let row = ((y - st.grid_top) / st.cell_h) as usize;
                    Some(row * 7 + col)
                } else {
                    None
                };
                if new_btn != st.hover_btn || new_cell != st.hover_cell {
                    st.hover_btn = new_btn;
                    st.hover_cell = new_cell;
                    InvalidateRect(hwnd, null(), 0);
                }
            }
            0
        }
        WM_MOUSELEAVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut FlyoutState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                st.tracking_mouse = false;
                st.hover_btn = None;
                st.hover_cell = None;
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut FlyoutState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                if pt_in_rect(&st.btn_today, x, y) {
                    let t = Local::now().date_naive();
                    st.view = t;
                    st.selected = t;
                    st.clicked_day = None;
                    InvalidateRect(hwnd, null(), 0);
                } else if pt_in_rect(&st.btn_main, x, y) {
                    SHOW_MAIN_REQ.store(true, Ordering::Release);
                    DestroyWindow(hwnd);
                } else if pt_in_rect(&st.btn_prev, x, y) {
                    st.view = add_months(st.view, -1);
                    InvalidateRect(hwnd, null(), 0);
                } else if pt_in_rect(&st.btn_next, x, y) {
                    st.view = add_months(st.view, 1);
                    InvalidateRect(hwnd, null(), 0);
                } else if x >= st.grid_left
                    && x < st.grid_left + st.cell_w * 7
                    && y >= st.grid_top
                    && y < st.grid_top + st.cell_h * 6
                {
                    let col = ((x - st.grid_left) / st.cell_w) as i64;
                    let row = ((y - st.grid_top) / st.cell_h) as i64;
                    let first = NaiveDate::from_ymd_opt(st.view.year(), st.view.month(), 1).unwrap();
                    let lead = first.weekday().num_days_from_monday() as i64;
                    let d = first - chrono::Duration::days(lead) + chrono::Duration::days(row * 7 + col);
                    st.selected = d;
                    st.clicked_day = Some(d);
                    if d.month() != st.view.month() {
                        st.view = d;
                    }
                    InvalidateRect(hwnd, null(), 0);
                }
            }
            0
        }
        WM_KEYDOWN => {
            if wparam == 0x1B {
                // Esc
                DestroyWindow(hwnd);
            }
            0
        }
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) as u32 == WA_INACTIVE {
                LAST_DEACTIVATE_MS.store(now_ms(), Ordering::Release);
                DestroyWindow(hwnd);
            }
            0
        }
        WM_CLOSE_FLYOUT => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            let hk = MOUSE_HOOK.swap(0, Ordering::AcqRel);
            if hk != 0 {
                UnhookWindowsHookEx(hk as HHOOK);
            }
            KillTimer(hwnd, TIMER_TICK);
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut FlyoutState;
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            FLYOUT_HWND.store(0, Ordering::Release);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn mouse_ll_proc(
    n_code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if n_code >= 0 {
        let msg = wparam as u32;
        if msg == WM_LBUTTONDOWN
            || msg == WM_RBUTTONDOWN
            || msg == WM_MBUTTONDOWN
            || msg == WM_NCLBUTTONDOWN
        {
            let hwnd = FLYOUT_HWND.load(Ordering::Acquire) as HWND;
            if !hwnd.is_null() && IsWindow(hwnd) != 0 {
                let info = &*(lparam as *const MSLLHOOKSTRUCT);
                let pt: POINT = info.pt;
                let mut rc: RECT = std::mem::zeroed();
                if GetWindowRect(hwnd, &mut rc) != 0
                    && (pt.x < rc.left || pt.x >= rc.right || pt.y < rc.top || pt.y >= rc.bottom)
                {
                    LAST_DEACTIVATE_MS.store(now_ms(), Ordering::Release);
                    PostMessageW(hwnd, WM_CLOSE_FLYOUT, 0, 0);
                }
            }
        }
    }
    CallNextHookEx(null_mut(), n_code, wparam, lparam)
}

pub fn is_open() -> bool {
    let h = FLYOUT_HWND.load(Ordering::Acquire);
    h != 0 && unsafe { IsWindow(h as HWND) != 0 }
}

pub fn is_flyout_hwnd(hwnd: isize) -> bool {
    let h = FLYOUT_HWND.load(Ordering::Acquire);
    h != 0 && h == hwnd
}

pub fn close() {
    let h = FLYOUT_HWND.load(Ordering::Acquire);
    if h != 0 {
        unsafe {
            PostMessageW(h as HWND, WM_CLOSE_FLYOUT, 0, 0);
        }
    }
}

pub fn take_show_main_request() -> bool {
    SHOW_MAIN_REQ.swap(false, Ordering::AcqRel)
}

pub fn toggle(holidays: Arc<Holidays>, birthdays: Arc<Vec<BirthdayEntry>>) {
    if is_open() {
        close();
        return;
    }
    let last_deact = LAST_DEACTIVATE_MS.load(Ordering::Acquire);
    if last_deact > 0 && now_ms().saturating_sub(last_deact) < 250 {
        return;
    }
    let _ = HOLIDAYS_CACHE.set(holidays.clone());
    std::thread::spawn(move || unsafe {
        let tray = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null());
        let dpi = if !tray.is_null() {
            GetDpiForWindow(tray)
        } else {
            96
        };
        let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };

        let state = Box::new(FlyoutState::new(scale, holidays, birthdays));
        let w = state.w;
        let h = state.h;

        let mut work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        if !tray.is_null() {
            let hmon = MonitorFromWindow(tray, MONITOR_DEFAULTTONEAREST);
            if !hmon.is_null() {
                let mut mi: MONITORINFO = std::mem::zeroed();
                mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                if GetMonitorInfoW(hmon, &mut mi) != 0 {
                    work = mi.rcWork;
                }
            }
        }
        let margin = (10.0 * scale).round() as i32;
        let x = (work.right - w - margin).max(work.left);
        let y = (work.bottom - h - margin).max(work.top);

        let hinst = GetModuleHandleW(null());
        let cls = wide("WinBoxNativeCalFlyout");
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
            wide("WinBox 日历").as_ptr(),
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
        FLYOUT_HWND.store(hwnd as isize, Ordering::Release);
        let hk = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_ll_proc), null_mut(), 0);
        if !hk.is_null() {
            MOUSE_HOOK.store(hk as isize, Ordering::Release);
        }

        let pref: i32 = 2; // DWMWCP_ROUND
        DwmSetWindowAttribute(hwnd, 33, &pref as *const _ as *const _, 4);

        ShowWindow(hwnd, SW_SHOW);
        let fg = GetForegroundWindow();
        let fg_tid = if !fg.is_null() {
            GetWindowThreadProcessId(fg, null_mut())
        } else {
            0
        };
        let cur_tid = GetCurrentThreadId();
        if fg_tid != 0 && fg_tid != cur_tid {
            AttachThreadInput(cur_tid, fg_tid, 1);
            SetForegroundWindow(hwnd);
            SetFocus(hwnd);
            AttachThreadInput(cur_tid, fg_tid, 0);
        } else {
            SetForegroundWindow(hwnd);
            SetFocus(hwnd);
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

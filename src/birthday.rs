//! 生日配置、公历/农历匹配与右下角 10:00 提醒弹窗。
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering};

use chinese_lunisolar_calendar::{LunisolarDate, SolarDate};
use chrono::{Datelike, Duration, NaiveDate};
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetMessageW,
    GetWindowLongPtrW, IsWindow, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW,
    SetWindowLongPtrW, ShowWindow, TranslateMessage, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW,
    GWLP_USERDATA, IDC_ARROW, MSG, SW_SHOWNOACTIVATE, WM_APP, WM_CREATE, WM_DESTROY,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_PAINT, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::sysutil::wide;

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_CLOSE_POPUP: u32 = WM_APP + 21;
const D2DERR_RECREATE_TARGET: i32 = 0x8899_000Cu32 as i32;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct BirthdayEntry {
    pub name: String,
    pub is_lunar: bool,
    pub month: u8,
    pub day: u8,
}

impl Default for BirthdayEntry {
    fn default() -> Self {
        Self {
            name: String::new(),
            is_lunar: false,
            month: 1,
            day: 1,
        }
    }
}

#[derive(Clone, Debug)]
pub struct UpcomingBirthday {
    pub name: String,
    pub days_left: i64,
}

pub const LUNAR_MONTHS: [&str; 12] = [
    "正月", "二月", "三月", "四月", "五月", "六月", "七月", "八月", "九月", "十月", "冬月", "腊月",
];

pub const LUNAR_DAYS: [&str; 30] = [
    "初一", "初二", "初三", "初四", "初五", "初六", "初七", "初八", "初九", "初十", "十一",
    "十二", "十三", "十四", "十五", "十六", "十七", "十八", "十九", "二十", "廿一", "廿二",
    "廿三", "廿四", "廿五", "廿六", "廿七", "廿八", "廿九", "三十",
];

pub fn format_birthday_date(entry: &BirthdayEntry) -> String {
    if entry.is_lunar {
        let m = LUNAR_MONTHS
            .get((entry.month.saturating_sub(1)) as usize)
            .copied()
            .unwrap_or("正月");
        let d = LUNAR_DAYS
            .get((entry.day.saturating_sub(1)) as usize)
            .copied()
            .unwrap_or("初一");
        format!("农历 {m}{d}")
    } else {
        format!("公历 {}月{}日", entry.month, entry.day)
    }
}

pub fn matches_date(entry: &BirthdayEntry, d: NaiveDate) -> bool {
    if entry.name.trim().is_empty() {
        return false;
    }
    if !entry.is_lunar {
        d.month() == entry.month as u32 && d.day() == entry.day as u32
    } else {
        let Ok(solar) = SolarDate::from_date(d) else {
            return false;
        };
        let Ok(ls) = LunisolarDate::from_solar_date(solar) else {
            return false;
        };
        let m = ls.to_lunar_month();
        !m.is_leap_month()
            && m.to_u8() == entry.month
            && ls.to_lunar_day().to_u8() == entry.day
    }
}

/// 返回指定日期当天过生日的所有条目。
pub fn birthdays_on_date<'a>(
    entries: &'a [BirthdayEntry],
    d: NaiveDate,
) -> Vec<&'a BirthdayEntry> {
    entries.iter().filter(|e| matches_date(e, d)).collect()
}

/// 返回从 `today` 起 0..=7 天内即将到来（含当天）的生日列表，按剩余天数升序排列。
pub fn upcoming_birthdays(entries: &[BirthdayEntry], today: NaiveDate) -> Vec<UpcomingBirthday> {
    let mut out = Vec::new();
    for offset in 0..=7i64 {
        let d = today + Duration::days(offset);
        for e in entries {
            if matches_date(e, d) {
                out.push(UpcomingBirthday {
                    name: e.name.trim().to_string(),
                    days_left: offset,
                });
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 右下角生日提醒弹窗（Win32 + Direct2D，需手动点击关闭按钮才关闭）
// ---------------------------------------------------------------------------

static POPUP_HWND: AtomicIsize = AtomicIsize::new(0);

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
    let hr = create_rt(d2d_factory, &props, &hwnd_props, &mut rt);
    if hr < 0 || rt.is_null() {
        return (null_mut(), null_mut());
    }
    let set_text_aa: extern "system" fn(*mut c_void, u32) = vtable_fn(rt, 34);
    set_text_aa(rt, 2);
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

struct PopupD2d {
    d2d_factory: *mut c_void,
    dwrite_factory: *mut c_void,
    rt: *mut c_void,
    brush: *mut c_void,
    fmt_title: *mut c_void,
    fmt_body: *mut c_void,
    fmt_btn: *mut c_void,
}

impl Drop for PopupD2d {
    fn drop(&mut self) {
        unsafe {
            com_release(self.fmt_title);
            com_release(self.fmt_body);
            com_release(self.fmt_btn);
            com_release(self.brush);
            com_release(self.rt);
            com_release(self.dwrite_factory);
            com_release(self.d2d_factory);
        }
    }
}

impl PopupD2d {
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
        let fmt_title = create_text_format(dwrite_factory, 15.0 * scale, true, 0, 2);
        let fmt_body = create_text_format(dwrite_factory, 13.5 * scale, false, 0, 2);
        let fmt_btn = create_text_format(dwrite_factory, 12.5 * scale, false, 2, 2);
        Some(Self {
            d2d_factory,
            dwrite_factory,
            rt,
            brush,
            fmt_title,
            fmt_body,
            fmt_btn,
        })
    }

    unsafe fn recreate(&mut self, hwnd: HWND, w: i32, h: i32) {
        com_release(self.brush);
        com_release(self.rt);
        let (rt, brush) = create_hwnd_rt(self.d2d_factory, hwnd, w, h);
        self.rt = rt;
        self.brush = brush;
    }

    unsafe fn set_color(&self, col: D2dColorF) {
        let f: extern "system" fn(*mut c_void, *const D2dColorF) = vtable_fn(self.brush, 8);
        f(self.brush, &col);
    }

    unsafe fn fill_rounded_rect(&self, rr: D2dRoundedRect, col: D2dColorF) {
        self.set_color(col);
        let f: extern "system" fn(*mut c_void, *const D2dRoundedRect, *mut c_void) =
            vtable_fn(self.rt, 19);
        f(self.rt, &rr, self.brush);
    }

    unsafe fn draw_rounded_rect(&self, rr: D2dRoundedRect, col: D2dColorF, stroke: f32) {
        self.set_color(col);
        let f: extern "system" fn(*mut c_void, *const D2dRoundedRect, *mut c_void, f32, *mut c_void) =
            vtable_fn(self.rt, 18);
        f(self.rt, &rr, self.brush, stroke, null_mut());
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

    unsafe fn draw_rich_left(
        &self,
        segments: &[(&str, D2dColorF)],
        left_x: f32,
        max_right: f32,
        top: f32,
        bottom: f32,
        fmt: *mut c_void,
    ) {
        if segments.is_empty() || fmt.is_null() {
            return;
        }
        let mut x = left_x;
        for &(text, col) in segments {
            let w = self.measure_text_width(text, fmt);
            let r = D2dRectF {
                left: x,
                top,
                right: (x + w + 2.0).min(max_right),
                bottom,
            };
            if r.right > r.left {
                self.draw_text(text, r, fmt, col);
            }
            x += w;
        }
    }
}

struct PopupState {
    scale: f32,
    items: Vec<UpcomingBirthday>,
    w: i32,
    h: i32,
    btn_close_x: RECT,
    hover_btn: Option<u8>,
    tracking_mouse: bool,
    d2d: Option<PopupD2d>,
}

impl PopupState {
    fn new(scale: f32, items: Vec<UpcomingBirthday>) -> Self {
        let s = |v: f32| (v * scale).round() as i32;
        let pad = s(16.0);
        let w = s(340.0);
        let line_h = s(24.0);
        let lines = items.len().clamp(1, 8) as i32;
        let h = pad + s(30.0) + s(8.0) + lines * line_h + pad;
        let btn_close_x = RECT {
            left: w - pad - s(24.0),
            top: pad,
            right: w - pad,
            bottom: pad + s(24.0),
        };
        Self {
            scale,
            items,
            w,
            h,
            btn_close_x,
            hover_btn: None,
            tracking_mouse: false,
            d2d: None,
        }
    }
}

fn pt_in_rect(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

unsafe fn paint_popup(hwnd: HWND, st: &mut PopupState) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    BeginPaint(hwnd, &mut ps);
    if st.d2d.is_none() {
        st.d2d = PopupD2d::new(hwnd, st.w, st.h, st.scale);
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
    clear(d2d.rt, &color_f(0x1f, 0x26, 0x33));

    let sc = st.scale;
    let pad = 16.0 * sc;

    // 边框
    d2d.draw_rounded_rect(
        D2dRoundedRect {
            rect: D2dRectF {
                left: 0.5,
                top: 0.5,
                right: st.w as f32 - 0.5,
                bottom: st.h as f32 - 0.5,
            },
            radius_x: 8.0 * sc,
            radius_y: 8.0 * sc,
        },
        color_f(0x47, 0x55, 0x69),
        1.0,
    );

    // 标题
    d2d.draw_text(
        "🎂 生日提醒",
        D2dRectF {
            left: pad,
            top: pad,
            right: st.btn_close_x.left as f32 - 8.0 * sc,
            bottom: pad + 26.0 * sc,
        },
        d2d.fmt_title,
        color_f(0xfb, 0xbf, 0x24),
    );

    // 右上角 × 按钮
    let close_bg = if st.hover_btn == Some(1) {
        color_f(0xdc, 0x26, 0x26)
    } else {
        color_f(0x2a, 0x33, 0x42)
    };
    let rx = rect_f(&st.btn_close_x);
    d2d.fill_rounded_rect(
        D2dRoundedRect {
            rect: rx,
            radius_x: 4.0 * sc,
            radius_y: 4.0 * sc,
        },
        close_bg,
    );
    d2d.draw_text("×", rx, d2d.fmt_btn, color_f(0xf3, 0xf4, 0xf6));

    // 生日列表
    let mut y = pad + 38.0 * sc;
    let line_h = 24.0 * sc;
    let text_col = color_f(0xe5, 0xe7, 0xeb);
    let max_right = st.w as f32 - pad;
    for item in st.items.iter().take(8) {
        if item.days_left == 0 {
            let segs = [
                ("今天是 ", text_col),
                (item.name.as_str(), color_f(0xf4, 0x72, 0xb6)),
                (" 的生日，记得送上祝福！", text_col),
            ];
            d2d.draw_rich_left(&segs, pad, max_right, y, y + line_h, d2d.fmt_body);
        } else {
            let days_str = item.days_left.to_string();
            let segs = [
                ("距离 ", text_col),
                (item.name.as_str(), color_f(0xfb, 0xbf, 0x24)),
                (" 的生日仅剩 ", text_col),
                (days_str.as_str(), color_f(0x38, 0xbd, 0xf8)),
                (" 天", text_col),
            ];
            d2d.draw_rich_left(&segs, pad, max_right, y, y + line_h, d2d.fmt_body);
        }
        y += line_h;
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

unsafe extern "system" fn popup_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            let cs = &*(lparam as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PopupState;
            if !ptr.is_null() {
                paint_popup(hwnd, &mut *ptr);
            }
            0
        }
        WM_MOUSEMOVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PopupState;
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
                let new_btn = if pt_in_rect(&st.btn_close_x, x, y) {
                    Some(1)
                } else {
                    None
                };
                if new_btn != st.hover_btn {
                    st.hover_btn = new_btn;
                    InvalidateRect(hwnd, null(), 0);
                }
            }
            0
        }
        WM_MOUSELEAVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PopupState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                st.tracking_mouse = false;
                st.hover_btn = None;
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PopupState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                if pt_in_rect(&st.btn_close_x, x, y) {
                    DestroyWindow(hwnd);
                }
            }
            0
        }
        WM_KEYDOWN => {
            // 仅手动点击关闭按钮才关闭，不响应失焦自动关闭
            0
        }
        WM_CLOSE_POPUP => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PopupState;
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            POPUP_HWND.store(0, Ordering::Release);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn is_popup_hwnd(hwnd: isize) -> bool {
    let h = POPUP_HWND.load(Ordering::Acquire);
    h != 0 && h == hwnd
}

pub fn close_reminder_popup() {
    let h = POPUP_HWND.load(Ordering::Acquire);
    if h != 0 {
        unsafe {
            PostMessageW(h as HWND, WM_CLOSE_POPUP, 0, 0);
        }
    }
}

/// 在右下角弹出不可自动关闭的生日提醒弹窗（需手动点击关闭按钮）。
pub fn show_reminder_popup(items: Vec<UpcomingBirthday>) {
    if items.is_empty() {
        return;
    }
    let existing = POPUP_HWND.load(Ordering::Acquire);
    if existing != 0 && unsafe { IsWindow(existing as HWND) != 0 } {
        unsafe {
            PostMessageW(existing as HWND, WM_CLOSE_POPUP, 0, 0);
        }
    }

    std::thread::spawn(move || unsafe {
        let tray = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null());
        let dpi = if !tray.is_null() {
            GetDpiForWindow(tray)
        } else {
            96
        };
        let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };

        let state = Box::new(PopupState::new(scale, items));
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
        let margin = (12.0 * scale).round() as i32;
        let x = (work.right - w - margin).max(work.left);
        let y = (work.bottom - h - margin).max(work.top);

        let hinst = GetModuleHandleW(null());
        let cls = wide("WinBoxBirthdayReminderPopup");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(popup_wnd_proc),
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
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            cls.as_ptr(),
            wide("WinBox 生日提醒").as_ptr(),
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
        POPUP_HWND.store(hwnd as isize, Ordering::Release);

        let pref: i32 = 2; // DWMWCP_ROUND
        DwmSetWindowAttribute(hwnd, 33, &pref as *const _ as *const _, 4);

        ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solar_and_lunar_upcoming_window() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 15).unwrap();
        // 2026-02-17 是农历正月初一
        let entries = vec![
            BirthdayEntry {
                name: "今天".into(),
                is_lunar: false,
                month: 2,
                day: 15,
            },
            BirthdayEntry {
                name: "农历新年".into(),
                is_lunar: true,
                month: 1,
                day: 1,
            },
            BirthdayEntry {
                name: "七天后".into(),
                is_lunar: false,
                month: 2,
                day: 22,
            },
            BirthdayEntry {
                name: "八天后".into(),
                is_lunar: false,
                month: 2,
                day: 23,
            },
            BirthdayEntry {
                name: "昨天".into(),
                is_lunar: false,
                month: 2,
                day: 14,
            },
        ];

        let up = upcoming_birthdays(&entries, today);
        let names: Vec<(&str, i64)> = up.iter().map(|u| (u.name.as_str(), u.days_left)).collect();
        assert_eq!(names, vec![("今天", 0), ("农历新年", 2), ("七天后", 7)]);
    }
}

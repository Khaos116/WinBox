//! Snipaste 风格截屏、贴图、剪贴板图像读写、PNG 编码与全局快捷键。
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use eframe::egui::{self, Color32, Pos2, Rect};
use serde::{Deserialize, Serialize};
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{GlobalFree, HGLOBAL, HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, SRCCOPY,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect,
    IsIconic, IsWindowVisible, PostThreadMessageW, SetCursorPos, GWL_EXSTYLE, MSG,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WM_APP,
    WM_HOTKEY, WM_QUIT, WS_EX_TOOLWINDOW,
};

const CF_DIB: u32 = 8;

/// 抓屏结果（全虚拟桌面，支持多显示器）。
pub struct CapturedScreen {
    pub origin_x: i32,
    pub origin_y: i32,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// 按 Z-order（从前景到背景）排列的可见窗口矩形，坐标已相对 (origin_x, origin_y) 偏移。
    pub window_rects: Vec<[i32; 4]>,
}

unsafe fn collect_visible_window_rects(
    origin_x: i32,
    origin_y: i32,
    virt_w: i32,
    virt_h: i32,
) -> Vec<[i32; 4]> {
    struct Ctx {
        ox: i32,
        oy: i32,
        vw: i32,
        vh: i32,
        out: Vec<[i32; 4]>,
    }
    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam as *mut Ctx);
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return 1;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if (ex & WS_EX_TOOLWINDOW) != 0
            && !crate::cal_flyout::is_flyout_hwnd(hwnd as isize)
            && !crate::birthday::is_popup_hwnd(hwnd as isize)
        {
            return 1;
        }
        let mut cloaked: u32 = 0;
        let _ = DwmGetWindowAttribute(
            hwnd,
            14, // DWMWA_CLOAKED
            &mut cloaked as *mut u32 as *mut std::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
        if cloaked != 0 {
            return 1;
        }
        let mut r: RECT = std::mem::zeroed();
        if DwmGetWindowAttribute(
            hwnd,
            9, // DWMWA_EXTENDED_FRAME_BOUNDS
            &mut r as *mut RECT as *mut std::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        ) != 0
        {
            if GetWindowRect(hwnd, &mut r) == 0 {
                return 1;
            }
        }
        let l = (r.left - ctx.ox).clamp(0, ctx.vw);
        let t = (r.top - ctx.oy).clamp(0, ctx.vh);
        let rr = (r.right - ctx.ox).clamp(0, ctx.vw);
        let b = (r.bottom - ctx.oy).clamp(0, ctx.vh);
        if rr - l >= 16 && b - t >= 16 && (rr - l < ctx.vw || b - t < ctx.vh) {
            ctx.out.push([l, t, rr, b]);
        }
        1
    }
    let mut ctx = Ctx {
        ox: origin_x,
        oy: origin_y,
        vw: virt_w,
        vh: virt_h,
        out: Vec::new(),
    };
    EnumWindows(Some(enum_cb), &mut ctx as *mut Ctx as LPARAM);
    ctx.out
}

/// 抓取当前整个虚拟桌面（物理像素）。
pub fn capture_virtual_screen() -> Option<CapturedScreen> {
    unsafe {
        let origin_x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let origin_y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let virt_w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let virt_h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if virt_w <= 0 || virt_h <= 0 {
            return None;
        }
        let window_rects = collect_visible_window_rects(origin_x, origin_y, virt_w, virt_h);

        let hdc_screen = GetDC(std::ptr::null_mut());
        if hdc_screen.is_null() {
            return None;
        }
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        if hdc_mem.is_null() {
            ReleaseDC(std::ptr::null_mut(), hdc_screen);
            return None;
        }

        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = virt_w;
        bmi.bmiHeader.biHeight = -virt_h; // 自上而下
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let hbmp = CreateDIBSection(
            hdc_mem,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if hbmp.is_null() || bits.is_null() {
            DeleteDC(hdc_mem);
            ReleaseDC(std::ptr::null_mut(), hdc_screen);
            return None;
        }

        let old = SelectObject(hdc_mem, hbmp);
        let ok = BitBlt(
            hdc_mem,
            0,
            0,
            virt_w,
            virt_h,
            hdc_screen,
            origin_x,
            origin_y,
            SRCCOPY | CAPTUREBLT,
        ) != 0;

        let pixel_count = (virt_w as usize) * (virt_h as usize);
        let mut rgba = vec![0u8; pixel_count * 4];
        if ok {
            let src = std::slice::from_raw_parts(bits as *const u8, pixel_count * 4);
            for (d, s) in rgba.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        }

        SelectObject(hdc_mem, old);
        DeleteObject(hbmp);
        DeleteDC(hdc_mem);
        ReleaseDC(std::ptr::null_mut(), hdc_screen);

        if !ok {
            return None;
        }
        Some(CapturedScreen {
            origin_x,
            origin_y,
            width: virt_w as u32,
            height: virt_h as u32,
            rgba,
            window_rects,
        })
    }
}

/// 裁剪 RGBA 图像指定矩形。
pub fn crop_rgba(src: &[u8], src_w: u32, x: u32, y: u32, w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; (w * h * 4) as usize];
    let stride = (src_w * 4) as usize;
    let row_bytes = (w * 4) as usize;
    for row in 0..h {
        let s_off = ((y + row) as usize) * stride + (x as usize) * 4;
        let d_off = (row as usize) * row_bytes;
        if s_off + row_bytes <= src.len() {
            out[d_off..d_off + row_bytes].copy_from_slice(&src[s_off..s_off + row_bytes]);
        }
    }
    out
}

/// 将 RGBA 图像写入系统剪贴板 (CF_DIB)。
pub fn copy_rgba_to_clipboard(w: u32, h: u32, rgba: &[u8]) -> bool {
    if w == 0 || h == 0 || rgba.len() < (w * h * 4) as usize {
        return false;
    }
    unsafe {
        let hdr_size = std::mem::size_of::<BITMAPINFOHEADER>();
        let px_bytes = (w as usize) * (h as usize) * 4;
        let total = hdr_size + px_bytes;
        let hmem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, total);
        if hmem.is_null() {
            return false;
        }
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            GlobalFree(hmem);
            return false;
        }
        let hdr = ptr as *mut BITMAPINFOHEADER;
        std::ptr::write_bytes(hdr, 0, 1);
        (*hdr).biSize = hdr_size as u32;
        (*hdr).biWidth = w as i32;
        (*hdr).biHeight = -(h as i32); // top-down
        (*hdr).biPlanes = 1;
        (*hdr).biBitCount = 32;
        (*hdr).biCompression = BI_RGB;
        (*hdr).biSizeImage = px_bytes as u32;

        let dst = std::slice::from_raw_parts_mut(ptr.add(hdr_size), px_bytes);
        for (d, s) in dst.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
        }
        GlobalUnlock(hmem);

        if OpenClipboard(std::ptr::null_mut()) == 0 {
            GlobalFree(hmem);
            return false;
        }
        EmptyClipboard();
        let set_ok = !SetClipboardData(CF_DIB, hmem as _).is_null();
        CloseClipboard();
        if !set_ok {
            GlobalFree(hmem);
        }
        set_ok
    }
}

/// 将当前鼠标光标按物理像素微调指定偏移。
pub fn nudge_cursor(dx: i32, dy: i32) {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut pt) != 0 {
            SetCursorPos(pt.x + dx, pt.y + dy);
        }
    }
}

/// 将 UTF-8 文本以 CF_UNICODETEXT 写入系统剪贴板。
pub fn copy_text_to_clipboard(text: &str) -> bool {
    const CF_UNICODETEXT: u32 = 13;
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = utf16.len() * std::mem::size_of::<u16>();
    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem.is_null() {
            return false;
        }
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            GlobalFree(hmem);
            return false;
        }
        std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr, utf16.len());
        GlobalUnlock(hmem);

        if OpenClipboard(std::ptr::null_mut()) == 0 {
            GlobalFree(hmem);
            return false;
        }
        EmptyClipboard();
        let set_ok = !SetClipboardData(CF_UNICODETEXT, hmem as _).is_null();
        CloseClipboard();
        if !set_ok {
            GlobalFree(hmem);
        }
        set_ok
    }
}

/// 从系统剪贴板读取 CF_DIB 位图并转换为 RGBA。
pub fn read_clipboard_image() -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        let handle = GetClipboardData(CF_DIB);
        if handle.is_null() {
            CloseClipboard();
            return None;
        }
        let ptr = GlobalLock(handle as HGLOBAL) as *const u8;
        if ptr.is_null() {
            CloseClipboard();
            return None;
        }

        let hdr = &*(ptr as *const BITMAPINFOHEADER);
        let w = hdr.biWidth;
        let h_raw = hdr.biHeight;
        let bpp = hdr.biBitCount;
        let comp = hdr.biCompression;
        if w <= 0 || h_raw == 0 || (bpp != 24 && bpp != 32) {
            GlobalUnlock(handle as HGLOBAL);
            CloseClipboard();
            return None;
        }
        let top_down = h_raw < 0;
        let h = h_raw.unsigned_abs();
        let uw = w as u32;

        // BI_BITFIELDS (3) 在 32bpp 下通常带 3 个 DWORD 掩码
        let mask_bytes = if comp == 3 && bpp == 32 && hdr.biSize <= 40 {
            12
        } else {
            0
        };
        let px_ptr = ptr.add(hdr.biSize as usize + mask_bytes);
        let row_stride = (((uw as usize) * (bpp as usize) + 31) / 32) * 4;
        let mut rgba = vec![0u8; (uw as usize) * (h as usize) * 4];

        for y in 0..h {
            let src_y = if top_down { y } else { h - 1 - y };
            let src_row = std::slice::from_raw_parts(px_ptr.add((src_y as usize) * row_stride), row_stride);
            let dst_row = &mut rgba[(y as usize) * (uw as usize) * 4..((y as usize) + 1) * (uw as usize) * 4];
            if bpp == 32 {
                for x in 0..uw as usize {
                    dst_row[x * 4] = src_row[x * 4 + 2];
                    dst_row[x * 4 + 1] = src_row[x * 4 + 1];
                    dst_row[x * 4 + 2] = src_row[x * 4];
                    let a = src_row[x * 4 + 3];
                    dst_row[x * 4 + 3] = if a == 0 { 255 } else { a };
                }
            } else {
                for x in 0..uw as usize {
                    dst_row[x * 4] = src_row[x * 3 + 2];
                    dst_row[x * 4 + 1] = src_row[x * 3 + 1];
                    dst_row[x * 4 + 2] = src_row[x * 3];
                    dst_row[x * 4 + 3] = 255;
                }
            }
        }

        GlobalUnlock(handle as HGLOBAL);
        CloseClipboard();
        Some((uw, h, rgba))
    }
}

/// 将 RGBA 像素编码为无外部依赖的 PNG 字节流。
pub fn encode_png_rgba(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(((w * 4 + 1) * h) as usize);
    let row_bytes = (w * 4) as usize;
    for y in 0..h as usize {
        raw.push(0); // filter: None
        raw.extend_from_slice(&rgba[y * row_bytes..(y + 1) * row_bytes]);
    }

    // Stored zlib stream
    let mut zlib = Vec::with_capacity(raw.len() + 64);
    zlib.push(0x78);
    zlib.push(0x01);
    let mut offset = 0usize;
    while offset < raw.len() {
        let len = (raw.len() - offset).min(65535);
        let is_last = offset + len >= raw.len();
        zlib.push(if is_last { 1 } else { 0 });
        let l16 = len as u16;
        zlib.extend_from_slice(&l16.to_le_bytes());
        zlib.extend_from_slice(&(!l16).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + len]);
        offset += len;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::with_capacity(zlib.len() + 64);
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&w.to_be_bytes());
    ihdr[4..8].copy_from_slice(&h.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // color type RGBA
    push_png_chunk(&mut out, b"IHDR", &ihdr);
    push_png_chunk(&mut out, b"IDAT", &zlib);
    push_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn push_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = crc32_update(0xffff_ffff, kind);
    crc = crc32_update(crc, data) ^ 0xffff_ffff;
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + b as u32) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

/// 截屏标注工具。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AnnotTool {
    None,
    Rect,
    Arrow,
    Brush,
}

#[derive(Clone)]
pub enum SnipAnnotation {
    Rect {
        a: Pos2,
        b: Pos2,
        color: Color32,
        stroke: f32,
    },
    Arrow {
        a: Pos2,
        b: Pos2,
        color: Color32,
        stroke: f32,
    },
    Brush {
        pts: Vec<Pos2>,
        color: Color32,
        stroke: f32,
    },
}

/// 将屏幕逻辑坐标上的标注光栅化到裁剪后的 RGBA 图像像素中。
pub fn bake_annotations(
    rgba: &mut [u8],
    img_w: u32,
    img_h: u32,
    sel_logical: Rect,
    ppp: f32,
    anns: &[SnipAnnotation],
) {
    let to_px = |p: Pos2| -> (f32, f32) {
        (
            (p.x - sel_logical.left()) * ppp,
            (p.y - sel_logical.top()) * ppp,
        )
    };
    let r_px = (2.2 * ppp).max(1.2);
    for ann in anns {
        match ann {
            SnipAnnotation::Rect { a, b, color, stroke } => {
                let (x0, y0) = to_px(*a);
                let (x1, y1) = to_px(*b);
                let lx = x0.min(x1);
                let rx = x0.max(x1);
                let ty = y0.min(y1);
                let by = y0.max(y1);
                let rad = (*stroke * 0.5 * ppp).max(1.0);
                draw_line_rgba(rgba, img_w, img_h, lx, ty, rx, ty, rad, *color);
                draw_line_rgba(rgba, img_w, img_h, rx, ty, rx, by, rad, *color);
                draw_line_rgba(rgba, img_w, img_h, rx, by, lx, by, rad, *color);
                draw_line_rgba(rgba, img_w, img_h, lx, by, lx, ty, rad, *color);
            }
            SnipAnnotation::Arrow { a, b, color, stroke } => {
                let (x0, y0) = to_px(*a);
                let (x1, y1) = to_px(*b);
                let rad = (*stroke * 0.5 * ppp).max(1.0);
                draw_line_rgba(rgba, img_w, img_h, x0, y0, x1, y1, rad, *color);
                let dx = x1 - x0;
                let dy = y1 - y0;
                let len = (dx * dx + dy * dy).sqrt();
                if len > 2.0 {
                    let ux = dx / len;
                    let uy = dy / len;
                    let head = (12.0 * ppp).min(len * 0.45);
                    let wing = head * 0.55;
                    let bx = x1 - ux * head;
                    let by = y1 - uy * head;
                    draw_line_rgba(
                        rgba,
                        img_w,
                        img_h,
                        x1,
                        y1,
                        bx - uy * wing,
                        by + ux * wing,
                        rad,
                        *color,
                    );
                    draw_line_rgba(
                        rgba,
                        img_w,
                        img_h,
                        x1,
                        y1,
                        bx + uy * wing,
                        by - ux * wing,
                        rad,
                        *color,
                    );
                }
            }
            SnipAnnotation::Brush { pts, color, stroke } => {
                let rad = (*stroke * 0.5 * ppp).max(r_px);
                for w in pts.windows(2) {
                    let (x0, y0) = to_px(w[0]);
                    let (x1, y1) = to_px(w[1]);
                    draw_line_rgba(rgba, img_w, img_h, x0, y0, x1, y1, rad, *color);
                }
            }
        }
    }
}

fn draw_line_rgba(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    rad: f32,
    c: Color32,
) {
    let steps = ((x1 - x0).abs().max((y1 - y0).abs()).ceil() as i32).max(1);
    let r_ceil = rad.ceil() as i32;
    let r2 = rad * rad;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let cx = x0 + (x1 - x0) * t;
        let cy = y0 + (y1 - y0) * t;
        let min_x = (cx.floor() as i32 - r_ceil).max(0);
        let max_x = (cx.ceil() as i32 + r_ceil).min(w as i32 - 1);
        let min_y = (cy.floor() as i32 - r_ceil).max(0);
        let max_y = (cy.ceil() as i32 + r_ceil).min(h as i32 - 1);
        for py in min_y..=max_y {
            for px in min_x..=max_x {
                let dx = px as f32 - cx;
                let dy = py as f32 - cy;
                if dx * dx + dy * dy <= r2 {
                    let idx = ((py as u32 * w + px as u32) * 4) as usize;
                    rgba[idx] = c.r();
                    rgba[idx + 1] = c.g();
                    rgba[idx + 2] = c.b();
                    rgba[idx + 3] = 255;
                }
            }
        }
    }
}

/// 可自定义的全局热键绑定。
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyBind {
    pub enabled: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub vk: u32,
}

impl HotkeyBind {
    pub const fn default_snip() -> Self {
        Self {
            enabled: true,
            ctrl: false,
            alt: false,
            shift: false,
            vk: 0x70, // F1
        }
    }

    pub const fn default_pin() -> Self {
        Self {
            enabled: true,
            ctrl: false,
            alt: false,
            shift: false,
            vk: 0x72, // F3
        }
    }

    pub fn label(self) -> String {
        if !self.enabled || self.vk == 0 {
            return "已禁用".into();
        }
        let mut parts: Vec<&str> = Vec::new();
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        let key_name = vk_name(self.vk);
        parts.push(&key_name);
        parts.join("+")
    }

    fn to_win32_mods(self) -> u32 {
        let mut m = MOD_NOREPEAT;
        if self.ctrl {
            m |= MOD_CONTROL;
        }
        if self.alt {
            m |= MOD_ALT;
        }
        if self.shift {
            m |= MOD_SHIFT;
        }
        m
    }
}

fn vk_name(vk: u32) -> String {
    match vk {
        0x70..=0x7B => format!("F{}", vk - 0x6F),
        0x41..=0x5A => ((vk as u8) as char).to_string(),
        0x30..=0x39 => ((vk as u8) as char).to_string(),
        0x20 => "Space".into(),
        0x2C => "PrtSc".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x24 => "Home".into(),
        0x23 => "End".into(),
        0x21 => "PageUp".into(),
        0x22 => "PageDown".into(),
        _ => format!("VK_{vk:02X}"),
    }
}

/// 将 egui 按键映射为 Windows 虚拟键码。
pub fn egui_key_to_vk(key: egui::Key) -> Option<u32> {
    use egui::Key;
    match key {
        Key::F1 => Some(0x70),
        Key::F2 => Some(0x71),
        Key::F3 => Some(0x72),
        Key::F4 => Some(0x73),
        Key::F5 => Some(0x74),
        Key::F6 => Some(0x75),
        Key::F7 => Some(0x76),
        Key::F8 => Some(0x77),
        Key::F9 => Some(0x78),
        Key::F10 => Some(0x79),
        Key::F11 => Some(0x7A),
        Key::F12 => Some(0x7B),
        Key::A => Some(b'A' as u32),
        Key::B => Some(b'B' as u32),
        Key::C => Some(b'C' as u32),
        Key::D => Some(b'D' as u32),
        Key::E => Some(b'E' as u32),
        Key::F => Some(b'F' as u32),
        Key::G => Some(b'G' as u32),
        Key::H => Some(b'H' as u32),
        Key::I => Some(b'I' as u32),
        Key::J => Some(b'J' as u32),
        Key::K => Some(b'K' as u32),
        Key::L => Some(b'L' as u32),
        Key::M => Some(b'M' as u32),
        Key::N => Some(b'N' as u32),
        Key::O => Some(b'O' as u32),
        Key::P => Some(b'P' as u32),
        Key::Q => Some(b'Q' as u32),
        Key::R => Some(b'R' as u32),
        Key::S => Some(b'S' as u32),
        Key::T => Some(b'T' as u32),
        Key::U => Some(b'U' as u32),
        Key::V => Some(b'V' as u32),
        Key::W => Some(b'W' as u32),
        Key::X => Some(b'X' as u32),
        Key::Y => Some(b'Y' as u32),
        Key::Z => Some(b'Z' as u32),
        Key::Num0 => Some(b'0' as u32),
        Key::Num1 => Some(b'1' as u32),
        Key::Num2 => Some(b'2' as u32),
        Key::Num3 => Some(b'3' as u32),
        Key::Num4 => Some(b'4' as u32),
        Key::Num5 => Some(b'5' as u32),
        Key::Num6 => Some(b'6' as u32),
        Key::Num7 => Some(b'7' as u32),
        Key::Num8 => Some(b'8' as u32),
        Key::Num9 => Some(b'9' as u32),
        Key::Space => Some(0x20),
        Key::Insert => Some(0x2D),
        Key::Delete => Some(0x2E),
        Key::Home => Some(0x24),
        Key::End => Some(0x23),
        Key::PageUp => Some(0x21),
        Key::PageDown => Some(0x22),
        _ => None,
    }
}

const WM_RELOAD_HOTKEY: u32 = WM_APP + 10;

pub struct HotkeyHandle {
    pub snip_triggered: Arc<AtomicBool>,
    pub pin_triggered: Arc<AtomicBool>,
    pub reg_error: Arc<Mutex<Option<String>>>,
    binds: Arc<Mutex<(HotkeyBind, HotkeyBind)>>,
    thread_id: Arc<AtomicU32>,
}

impl HotkeyHandle {
    pub fn start(ctx: egui::Context, snip_bind: HotkeyBind, pin_bind: HotkeyBind) -> Self {
        let snip_triggered = Arc::new(AtomicBool::new(false));
        let pin_triggered = Arc::new(AtomicBool::new(false));
        let reg_error = Arc::new(Mutex::new(None));
        let binds = Arc::new(Mutex::new((snip_bind, pin_bind)));
        let thread_id = Arc::new(AtomicU32::new(0));

        let s_flag = Arc::clone(&snip_triggered);
        let p_flag = Arc::clone(&pin_triggered);
        let err_ref = Arc::clone(&reg_error);
        let binds_ref = Arc::clone(&binds);
        let tid_ref = Arc::clone(&thread_id);

        std::thread::spawn(move || unsafe {
            let tid = windows_sys::Win32::System::Threading::GetCurrentThreadId();
            tid_ref.store(tid, Ordering::Release);

            // 强制创建线程消息队列
            let mut msg: MSG = std::mem::zeroed();
            windows_sys::Win32::UI::WindowsAndMessaging::PeekMessageW(
                &mut msg,
                std::ptr::null_mut(),
                0,
                0,
                0,
            );

            let apply_reg = |sb: HotkeyBind, pb: HotkeyBind| {
                UnregisterHotKey(std::ptr::null_mut(), 1);
                UnregisterHotKey(std::ptr::null_mut(), 2);
                let mut errs: Vec<String> = Vec::new();
                if sb.enabled && sb.vk != 0 {
                    if RegisterHotKey(std::ptr::null_mut(), 1, sb.to_win32_mods(), sb.vk) == 0 {
                        errs.push(format!("截图快捷键 {} 注册失败（可能已被占用）", sb.label()));
                    }
                }
                if pb.enabled && pb.vk != 0 {
                    if RegisterHotKey(std::ptr::null_mut(), 2, pb.to_win32_mods(), pb.vk) == 0 {
                        errs.push(format!("贴图快捷键 {} 注册失败（可能已被占用）", pb.label()));
                    }
                }
                *err_ref.lock().unwrap() = if errs.is_empty() {
                    None
                } else {
                    Some(errs.join("；"))
                };
            };

            {
                let (sb, pb) = *binds_ref.lock().unwrap();
                apply_reg(sb, pb);
            }

            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_HOTKEY {
                    match msg.wParam {
                        1 => {
                            s_flag.store(true, Ordering::Release);
                            ctx.request_repaint();
                        }
                        2 => {
                            p_flag.store(true, Ordering::Release);
                            ctx.request_repaint();
                        }
                        _ => {}
                    }
                } else if msg.message == WM_RELOAD_HOTKEY {
                    let (sb, pb) = *binds_ref.lock().unwrap();
                    apply_reg(sb, pb);
                    ctx.request_repaint();
                } else if msg.message == WM_QUIT {
                    break;
                }
            }

            UnregisterHotKey(std::ptr::null_mut(), 1);
            UnregisterHotKey(std::ptr::null_mut(), 2);
        });

        Self {
            snip_triggered,
            pin_triggered,
            reg_error,
            binds,
            thread_id,
        }
    }

    pub fn update(&self, snip_bind: HotkeyBind, pin_bind: HotkeyBind) {
        *self.binds.lock().unwrap() = (snip_bind, pin_bind);
        let tid = self.thread_id.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                PostThreadMessageW(tid, WM_RELOAD_HOTKEY, 0, 0);
            }
        }
    }
}

#[allow(dead_code)]
fn _unused_types(_: HWND, _: POINT, _: RECT) {}

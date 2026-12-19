//! 极简快速启动面板辅助：提取文件/快捷方式/文件夹图标与启动目标。
use std::collections::HashSet;
use std::ffi::c_void;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, SelectObject, BITMAP,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows_sys::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows_sys::Win32::UI::Shell::{ShellExecuteW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON};
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO};

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const IID_ISHELL_ITEM_IMAGE_FACTORY: Guid = Guid {
    data1: 0xbcc18b79,
    data2: 0xba16,
    data3: 0x442f,
    data4: [0x80, 0xc4, 0x8a, 0x59, 0xc3, 0x0c, 0x46, 0x3b],
};

#[link(name = "shell32")]
extern "system" {
    fn SHGetFileInfoW(
        pszpath: *const u16,
        dwfileattributes: u32,
        psfi: *mut SHFILEINFOW,
        cbfileinfo: u32,
        uflags: u32,
    ) -> usize;

    fn SHCreateItemFromParsingName(
        pszpath: *const u16,
        pbc: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> i32;
}

use crate::sysutil::wide;

unsafe fn hbitmap_to_rgba(hbm: HBITMAP) -> Option<(u32, u32, Vec<u8>)> {
    let mut bmp: BITMAP = std::mem::zeroed();
    if GetObjectW(
        hbm as _,
        std::mem::size_of::<BITMAP>() as i32,
        &mut bmp as *mut _ as *mut _,
    ) == 0
        || bmp.bmWidth <= 0
        || bmp.bmHeight <= 0
    {
        return None;
    }

    let w = bmp.bmWidth as u32;
    let h = bmp.bmHeight.unsigned_abs();
    let hdc = CreateCompatibleDC(std::ptr::null_mut());
    let old = SelectObject(hdc, hbm as _);

    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w as i32;
    bmi.bmiHeader.biHeight = -(h as i32); // top-down
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    let mut bgra = vec![0u8; (w * h * 4) as usize];
    let lines = GetDIBits(
        hdc,
        hbm as _,
        0,
        h,
        bgra.as_mut_ptr() as *mut _,
        &mut bmi,
        DIB_RGB_COLORS,
    );

    SelectObject(hdc, old);
    DeleteDC(hdc);

    if lines == 0 {
        return None;
    }

    let mut rgba = vec![0u8; (w * h * 4) as usize];
    let mut any_alpha = false;
    for (d, s) in rgba.chunks_exact_mut(4).zip(bgra.chunks_exact(4)) {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = s[3];
        if s[3] != 0 {
            any_alpha = true;
        }
    }
    if !any_alpha {
        for d in rgba.chunks_exact_mut(4) {
            if d[0] != 0 || d[1] != 0 || d[2] != 0 {
                d[3] = 255;
            }
        }
    }
    Some((w, h, rgba))
}

unsafe fn extract_hires_icon_rgba(wpath: &[u16], size_px: i32) -> Option<(u32, u32, Vec<u8>)> {
    let hr_init = CoInitializeEx(
        std::ptr::null(),
        (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
    );
    let need_uninit = hr_init == 0 || hr_init == 1;

    let mut factory: *mut c_void = std::ptr::null_mut();
    let hr = SHCreateItemFromParsingName(
        wpath.as_ptr(),
        std::ptr::null_mut(),
        &IID_ISHELL_ITEM_IMAGE_FACTORY,
        &mut factory,
    );
    let mut res = None;
    if hr >= 0 && !factory.is_null() {
        let vt = *(factory as *const *const usize);
        let get_image: extern "system" fn(*mut c_void, u64, u32, *mut HBITMAP) -> i32 =
            std::mem::transmute_copy(&*vt.add(3));
        let release: extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute_copy(&*vt.add(2));

        let sz_packed = (size_px as u32 as u64) | ((size_px as u32 as u64) << 32);
        let mut hbm: HBITMAP = std::ptr::null_mut();
        // SIIGBF_ICONONLY (0x04) | SIIGBF_BIGGERSIZEOK (0x08)
        if get_image(factory, sz_packed, 0x04 | 0x08, &mut hbm) >= 0 && !hbm.is_null() {
            res = hbitmap_to_rgba(hbm);
            DeleteObject(hbm as _);
        }
        release(factory);
    }
    if need_uninit {
        CoUninitialize();
    }
    res
}

/// 提取文件、.lnk 快捷方式或文件夹的高清 RGBA 图标（优先 96×96，回退到系统大图标）。
pub fn extract_icon_rgba(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let wpath = wide(&path.to_string_lossy());
    unsafe {
        if let Some(hires) = extract_hires_icon_rgba(&wpath, 96) {
            return Some(hires);
        }

        let mut sfi: SHFILEINFOW = std::mem::zeroed();
        let ok = SHGetFileInfoW(
            wpath.as_ptr(),
            0,
            &mut sfi,
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if ok == 0 || sfi.hIcon.is_null() {
            return None;
        }
        let hicon = sfi.hIcon;

        let mut ii: ICONINFO = std::mem::zeroed();
        if GetIconInfo(hicon, &mut ii) == 0 {
            DestroyIcon(hicon);
            return None;
        }

        let hbm = if !ii.hbmColor.is_null() {
            ii.hbmColor
        } else {
            ii.hbmMask
        };
        let res = hbitmap_to_rgba(hbm);

        if !ii.hbmColor.is_null() {
            DeleteObject(ii.hbmColor);
        }
        if !ii.hbmMask.is_null() {
            DeleteObject(ii.hbmMask);
        }
        DestroyIcon(hicon);
        res
    }
}

/// 打开程序、快捷方式、文件或文件夹。
pub fn launch_path(path: &Path) {
    let verb = wide("open");
    let target = wide(&path.to_string_lossy());
    let dir = path
        .parent()
        .map(|p| wide(&p.to_string_lossy()));
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            dir.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
            1,
        );
    }
}

/// 生成友好的显示名称（去掉 .lnk / .exe 后缀）。
pub fn friendly_name(path: &Path) -> String {
    let raw = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("应用");
    let lower = raw.to_ascii_lowercase();
    if lower.ends_with(".lnk") || lower.ends_with(".exe") {
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            if !stem.is_empty() {
                return stem.to_string();
            }
        }
    }
    raw.to_string()
}

#[derive(Clone)]
pub struct ScannedShortcut {
    pub name: String,
    pub path: PathBuf,
    pub source: &'static str,
}

fn collect_shortcuts_dir(
    dir: &Path,
    source: &'static str,
    depth: usize,
    seen: &mut HashSet<String>,
    out: &mut Vec<ScannedShortcut>,
) {
    if depth > 4 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_shortcuts_dir(&p, source, depth + 1, seen, out);
            continue;
        }
        let ext = p
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if !matches!(ext.as_str(), "lnk" | "url" | "exe") {
            continue;
        }
        let name = friendly_name(&p);
        let lower = name.to_ascii_lowercase();
        if lower.contains("uninstall") || lower.contains("卸载") {
            continue;
        }
        let key = format!("{}|{}", source, lower);
        if seen.insert(key) {
            out.push(ScannedShortcut {
                name,
                path: p,
                source,
            });
        }
    }
}

/// 扫描任务栏固定、开始菜单及桌面的快捷方式，便于一键导入到快速启动面板。
pub fn scan_launch_shortcuts() -> Vec<ScannedShortcut> {
    let mut roots: Vec<(PathBuf, &'static str)> = Vec::new();
    if let Ok(appdata) = std::env::var("APPDATA") {
        let ad = PathBuf::from(&appdata);
        roots.push((
            ad.join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar"),
            "任务栏",
        ));
        roots.push((ad.join(r"Microsoft\Windows\Start Menu\Programs"), "开始菜单"));
    }
    if let Ok(progdata) = std::env::var("ProgramData") {
        roots.push((
            PathBuf::from(progdata).join(r"Microsoft\Windows\Start Menu\Programs"),
            "开始菜单",
        ));
    }
    if let Ok(userprofile) = std::env::var("USERPROFILE") {
        roots.push((PathBuf::from(userprofile).join("Desktop"), "桌面"));
    }
    if let Ok(public) = std::env::var("PUBLIC") {
        roots.push((PathBuf::from(public).join("Desktop"), "桌面"));
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (dir, source) in roots {
        collect_shortcuts_dir(&dir, source, 0, &mut seen, &mut out);
    }
    out.sort_by(|a, b| {
        let rank = |s: &str| match s {
            "任务栏" => 0,
            "桌面" => 1,
            _ => 2,
        };
        rank(a.source)
            .cmp(&rank(b.source))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

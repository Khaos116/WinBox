//! 注入 explorer.exe 的任务栏时钟 IAT Hook DLL。
//! 兼容 Win11 22H2 / 23H2 / 24H2 / 26H2：
//! 扫描 SystemTray.dll / Taskbar.View.dll / Taskbar.dll / explorer.exe（及回退 Windows.Globalization.dll）
//! 的常规导入表 (IAT) 与延迟加载导入表 (Delay-Load IAT)，拦截时间/日期格式化 API。

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use chinese_lunisolar_calendar::{LunisolarDate, SolarDate};
use chinese_variant::ChineseVariant;
use chrono::{Datelike, NaiveDate};
use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE, HMODULE, LPARAM, SYSTEMTIME, WAIT_OBJECT_0, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::{
    DisableThreadLibraryCalls, FreeLibraryAndExitThread, GetModuleHandleW,
};
use windows_sys::Win32::System::Memory::{VirtualProtect, PAGE_READWRITE};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD,
};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateThread, WaitForSingleObject, INFINITE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SendNotifyMessageW, HWND_BROADCAST, WM_SETTINGCHANGE, WM_TIMECHANGE,
};

struct HookSlot {
    slot_addr: usize,
    orig_addr: usize,
}

static HOOKED_SLOTS: Mutex<Vec<HookSlot>> = Mutex::new(Vec::new());
static MODULE_HANDLE: AtomicUsize = AtomicUsize::new(0);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn compact_lunar_month(m: &str) -> &str {
    match m {
        "十一月" => "冬月",
        "十二月" => "腊月",
        _ => m,
    }
}

unsafe fn write_utf16_out(text: &str, buf: *mut u16, cch: i32) -> i32 {
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    if buf.is_null() || cch <= 0 {
        return utf16.len() as i32;
    }
    let max_copy = (cch as usize).min(utf16.len());
    std::ptr::copy_nonoverlapping(utf16.as_ptr(), buf, max_copy);
    if max_copy == cch as usize && utf16.len() > cch as usize {
        *buf.add(cch as usize - 1) = 0;
    }
    max_copy as i32
}

fn lunar_text_for(st: &SYSTEMTIME) -> String {
    NaiveDate::from_ymd_opt(st.wYear as i32, st.wMonth as u32, st.wDay as u32)
        .and_then(|d| SolarDate::from_date(d).ok())
        .and_then(|s| LunisolarDate::from_solar_date(s).ok())
        .map(|ls| {
            let m = ls.to_lunar_month().to_str(ChineseVariant::Simple).to_string();
            let d = ls.to_lunar_day().to_str().to_string();
            format!("{}{}", compact_lunar_month(&m), d)
        })
        .unwrap_or_default()
}

fn make_space_pad(px: f32) -> String {
    let px = px.max(2.0);
    let nf = (px / 6.47).floor() as usize;
    let rem = px - (nf as f32) * 6.47;
    let n6 = (rem / 2.0).round().max(0.0) as usize;
    let mut s = "\u{2007}".repeat(nf);
    s.push_str(&"\u{2006}".repeat(n6));
    s
}

/// 按 Segoe UI 实测像素宽度配平两行文本，使左侧时间/日期左对齐、右侧周数/农历右对齐。
fn calc_line_pads(week_num: u32, lunar_chars: usize) -> (String, String, String) {
    let week_digits = if week_num >= 10 { 2.0 } else { 1.0 };
    // 实测 9pt Segoe UI: HH:MM:SS≈44.2px, YYYY/MM/DD≈61.4px, 汉字≈12.5px, 数字≈6.47px
    let w1_text = 44.2 + (25.0 + week_digits * 6.47) + 25.0;
    let w2_text = 61.4 + (lunar_chars as f32) * 12.5;
    let min_gap = 6.47_f32;
    if w1_text + min_gap * 2.0 >= w2_text + min_gap {
        let gap2_px = w1_text + min_gap * 2.0 - w2_text;
        ("\u{2007}".into(), "\u{2007}".into(), make_space_pad(gap2_px))
    } else {
        let gap1_total = w2_text + min_gap - w1_text;
        let half = gap1_total * 0.5;
        (make_space_pad(half), make_space_pad(gap1_total - half), "\u{2007}".into())
    }
}

unsafe fn format_time_text(lp_time: *const SYSTEMTIME) -> String {
    let mut today_st: SYSTEMTIME = std::mem::zeroed();
    GetLocalTime(&mut today_st);
    let st = if lp_time.is_null() {
        today_st
    } else {
        *lp_time
    };
    let week = match today_st.wDayOfWeek {
        0 => "日",
        1 => "一",
        2 => "二",
        3 => "三",
        4 => "四",
        5 => "五",
        6 => "六",
        _ => "",
    };
    let week_num = NaiveDate::from_ymd_opt(
        today_st.wYear as i32,
        today_st.wMonth as u32,
        today_st.wDay as u32,
    )
    .map(|d| d.iso_week().week())
    .unwrap_or(1);
    let lunar_chars = lunar_text_for(&today_st).chars().count();
    let (pad_l, pad_r, _) = calc_line_pads(week_num, lunar_chars);
    format!(
        "{:02}:{:02}:{:02}{pad_l}第{week_num}周{pad_r}周{week}",
        st.wHour, st.wMinute, st.wSecond
    )
}

unsafe fn format_date_text(lp_date: *const SYSTEMTIME) -> String {
    let mut st: SYSTEMTIME = std::mem::zeroed();
    if lp_date.is_null() {
        GetLocalTime(&mut st);
    } else {
        st = *lp_date;
    }
    let week_num = NaiveDate::from_ymd_opt(st.wYear as i32, st.wMonth as u32, st.wDay as u32)
        .map(|d| d.iso_week().week())
        .unwrap_or(1);
    let lunar = lunar_text_for(&st);
    if lunar.is_empty() {
        format!("{:04}/{:02}/{:02}", st.wYear, st.wMonth, st.wDay)
    } else {
        let (_, _, pad) = calc_line_pads(week_num, lunar.chars().count());
        format!("{:04}/{:02}/{:02}{pad}{lunar}", st.wYear, st.wMonth, st.wDay)
    }
}

unsafe extern "system" fn hook_get_time_format_ex(
    _locale: *const u16,
    _flags: u32,
    lp_time: *const SYSTEMTIME,
    _format: *const u16,
    lp_time_str: *mut u16,
    cch_time: i32,
) -> i32 {
    let text = format_time_text(lp_time);
    write_utf16_out(&text, lp_time_str, cch_time)
}

unsafe extern "system" fn hook_get_time_format_w(
    _locale: u32,
    _flags: u32,
    lp_time: *const SYSTEMTIME,
    _format: *const u16,
    lp_time_str: *mut u16,
    cch_time: i32,
) -> i32 {
    let text = format_time_text(lp_time);
    write_utf16_out(&text, lp_time_str, cch_time)
}

unsafe extern "system" fn hook_get_date_format_ex(
    _locale: *const u16,
    _flags: u32,
    lp_date: *const SYSTEMTIME,
    _format: *const u16,
    lp_date_str: *mut u16,
    cch_date: i32,
    _calendar: *const u16,
) -> i32 {
    let text = format_date_text(lp_date);
    write_utf16_out(&text, lp_date_str, cch_date)
}

unsafe extern "system" fn hook_get_date_format_w(
    _locale: u32,
    _flags: u32,
    lp_date: *const SYSTEMTIME,
    _format: *const u16,
    lp_date_str: *mut u16,
    cch_date: i32,
) -> i32 {
    let text = format_date_text(lp_date);
    write_utf16_out(&text, lp_date_str, cch_date)
}

#[repr(C)]
struct ImageDosHeader {
    e_magic: u16,
    _pad: [u8; 58],
    e_lfanew: i32,
}

#[repr(C)]
struct ImageDataDirectory {
    virtual_address: u32,
    size: u32,
}

#[repr(C)]
struct ImageImportDescriptor {
    original_first_thunk: u32,
    time_date_stamp: u32,
    forwarder_chain: u32,
    name: u32,
    first_thunk: u32,
}

#[repr(C)]
struct ImageDelayLoadDescriptor {
    attributes: u32,
    dll_name_rva: u32,
    module_handle_rva: u32,
    import_address_table_rva: u32,
    import_name_table_rva: u32,
    bound_import_address_table_rva: u32,
    unload_information_table_rva: u32,
    time_date_stamp: u32,
}

unsafe fn patch_iat_entry(slot: *mut usize, new_fn: usize) -> Option<usize> {
    let mut old_prot = 0u32;
    if VirtualProtect(
        slot as *const c_void,
        std::mem::size_of::<usize>(),
        PAGE_READWRITE,
        &mut old_prot,
    ) == 0
    {
        return None;
    }
    let orig = *slot;
    if orig == new_fn {
        let mut dummy = 0u32;
        VirtualProtect(
            slot as *const c_void,
            std::mem::size_of::<usize>(),
            old_prot,
            &mut dummy,
        );
        return None;
    }
    *slot = new_fn;
    let mut dummy = 0u32;
    VirtualProtect(
        slot as *const c_void,
        std::mem::size_of::<usize>(),
        old_prot,
        &mut dummy,
    );
    Some(orig)
}

unsafe fn cstr_eq(ptr: *const u8, target: &[u8]) -> bool {
    for (i, &b) in target.iter().enumerate() {
        if *ptr.add(i) != b {
            return false;
        }
    }
    *ptr.add(target.len()) == 0
}

unsafe fn match_target_fn(name_ptr: *const u8) -> Option<usize> {
    if cstr_eq(name_ptr, b"GetTimeFormatEx") {
        Some(hook_get_time_format_ex as *const () as usize)
    } else if cstr_eq(name_ptr, b"GetDateFormatEx") {
        Some(hook_get_date_format_ex as *const () as usize)
    } else if cstr_eq(name_ptr, b"GetTimeFormatW") {
        Some(hook_get_time_format_w as *const () as usize)
    } else if cstr_eq(name_ptr, b"GetDateFormatW") {
        Some(hook_get_date_format_w as *const () as usize)
    } else {
        None
    }
}

unsafe fn patch_thunk_pair(
    base: usize,
    mut oft: *const u64,
    mut ft: *mut usize,
    slots: &mut Vec<HookSlot>,
) -> usize {
    let mut count = 0usize;
    while *oft != 0 {
        if (*oft & (1u64 << 63)) == 0 {
            let name_ptr = (base + (*oft as usize) + 2) as *const u8;
            if let Some(new_fn) = match_target_fn(name_ptr) {
                if let Some(orig) = patch_iat_entry(ft, new_fn) {
                    slots.push(HookSlot {
                        slot_addr: ft as usize,
                        orig_addr: orig,
                    });
                    count += 1;
                }
            }
        }
        oft = oft.add(1);
        ft = ft.add(1);
    }
    count
}

unsafe fn hook_module_iat(mod_name: Option<&str>, slots: &mut Vec<HookSlot>) -> usize {
    let hmod = match mod_name {
        Some(name) => {
            let w = wide(name);
            GetModuleHandleW(w.as_ptr())
        }
        None => GetModuleHandleW(std::ptr::null()),
    };
    if hmod.is_null() {
        return 0;
    }
    let base = hmod as usize;
    let dos = &*(base as *const ImageDosHeader);
    if dos.e_magic != 0x5A4D {
        return 0;
    }
    let nt = base + dos.e_lfanew as usize;
    if *(nt as *const u32) != 0x0000_4550 {
        return 0;
    }
    let opt_magic = *((nt + 24) as *const u16);
    if opt_magic != 0x20B {
        return 0;
    }

    let mut total = 0usize;
    // DataDirectory[1]: 常规导入表
    let import_dir = &*((nt + 24 + 112 + 8) as *const ImageDataDirectory);
    if import_dir.virtual_address != 0 {
        let mut desc = (base + import_dir.virtual_address as usize) as *const ImageImportDescriptor;
        while (*desc).name != 0 {
            let ft = (base + (*desc).first_thunk as usize) as *mut usize;
            let oft = if (*desc).original_first_thunk != 0 {
                (base + (*desc).original_first_thunk as usize) as *const u64
            } else {
                ft as *const u64
            };
            total += patch_thunk_pair(base, oft, ft, slots);
            desc = desc.add(1);
        }
    }

    // DataDirectory[13]: 延迟加载导入表 (13 * 8 = 104)
    let delay_dir = &*((nt + 24 + 112 + 104) as *const ImageDataDirectory);
    if delay_dir.virtual_address != 0 {
        let mut desc =
            (base + delay_dir.virtual_address as usize) as *const ImageDelayLoadDescriptor;
        while (*desc).dll_name_rva != 0 {
            if ((*desc).attributes & 1) != 0
                && (*desc).import_address_table_rva != 0
                && (*desc).import_name_table_rva != 0
            {
                let ft = (base + (*desc).import_address_table_rva as usize) as *mut usize;
                let oft = (base + (*desc).import_name_table_rva as usize) as *const u64;
                total += patch_thunk_pair(base, oft, ft, slots);
            }
            desc = desc.add(1);
        }
    }
    total
}

unsafe fn hook_all_targets() -> String {
    let mut slots = HOOKED_SLOTS.lock().unwrap();
    let mut report = Vec::new();
    for name in [
        Some("SystemTray.dll"),
        Some("Taskbar.View.dll"),
        Some("Taskbar.dll"),
        None,
    ] {
        let n = hook_module_iat(name, &mut slots);
        if n > 0 {
            report.push(format!("{}:{n}", name.unwrap_or("explorer.exe")));
        }
    }
    if slots.is_empty() {
        let n = hook_module_iat(Some("Windows.Globalization.dll"), &mut slots);
        if n > 0 {
            report.push(format!("Windows.Globalization.dll:{n}"));
        }
    }
    if report.is_empty() {
        "no_match".to_string()
    } else {
        format!("ok: {}", report.join(", "))
    }
}

unsafe fn unhook_all() {
    let mut slots = HOOKED_SLOTS.lock().unwrap();
    for s in slots.drain(..) {
        let _ = patch_iat_entry(s.slot_addr as *mut usize, s.orig_addr);
    }
}

fn write_status_file(msg: &str) {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let path = std::path::PathBuf::from(local)
            .join("WinBox")
            .join("hook_status.txt");
        let _ = std::fs::write(path, msg);
    }
}

unsafe fn enable_seconds_and_refresh() {
    let path = wide(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced");
    let mut key: HKEY = std::ptr::null_mut();
    if RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_WRITE, &mut key) == 0 {
        let name = wide("ShowSecondsInSystemClock");
        let val: u32 = 1;
        RegSetValueExW(
            key,
            name.as_ptr(),
            0,
            REG_DWORD,
            &val as *const u32 as *const u8,
            4,
        );
        RegCloseKey(key);
    }
    notify_refresh();
}

unsafe fn notify_refresh() {
    for param in ["TraySettings", "intl"] {
        let w = wide(param);
        SendNotifyMessageW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0 as WPARAM,
            w.as_ptr() as LPARAM,
        );
    }
    SendNotifyMessageW(HWND_BROADCAST, WM_TIMECHANGE, 0 as WPARAM, 0 as LPARAM);
}

unsafe extern "system" fn worker_thread(_param: *mut c_void) -> u32 {
    let event_name = wide("Local\\WinBoxClockStop");
    let ev: HANDLE = CreateEventW(std::ptr::null(), 1, 0, event_name.as_ptr());

    let status = hook_all_targets();
    write_status_file(&status);
    if status.starts_with("ok:") {
        enable_seconds_and_refresh();
    }

    if !ev.is_null() {
        let _ = WaitForSingleObject(ev, INFINITE) == WAIT_OBJECT_0;
        CloseHandle(ev);
    }

    unhook_all();
    notify_refresh();

    let hmod = MODULE_HANDLE.load(Ordering::Acquire) as HMODULE;
    FreeLibraryAndExitThread(hmod, 0);
}

#[no_mangle]
pub unsafe extern "system" fn DllMain(
    hinst: HMODULE,
    reason: u32,
    _reserved: *mut c_void,
) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        MODULE_HANDLE.store(hinst as usize, Ordering::Release);
        DisableThreadLibraryCalls(hinst);
        let th = CreateThread(
            std::ptr::null(),
            0,
            Some(worker_thread),
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
        );
        if !th.is_null() {
            CloseHandle(th);
        }
    }
    1
}

//! 内存状态查询与清理。
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows_sys::Win32::System::ProcessStatus::{EmptyWorkingSet, EnumProcesses};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
};

#[derive(Clone, Copy, Default)]
pub struct MemInfo {
    pub total: u64,
    pub avail: u64,
    pub load_percent: u32,
}

impl MemInfo {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.avail)
    }
}

pub fn query() -> MemInfo {
    let mut st: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    st.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut st) } == 0 {
        return MemInfo::default();
    }
    MemInfo {
        total: st.ullTotalPhys,
        avail: st.ullAvailPhys,
        load_percent: st.dwMemoryLoad,
    }
}

/// 普通清理：对所有可打开的进程调用 `EmptyWorkingSet`。
/// 返回 (成功进程数, 可用内存增量字节)。
pub fn empty_working_sets() -> (usize, i64) {
    let before = query().avail;
    let mut pids = vec![0u32; 2048];
    let mut needed = 0u32;
    let ok = unsafe {
        EnumProcesses(
            pids.as_mut_ptr(),
            (pids.len() * 4) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return (0, 0);
    }
    let count = (needed / 4) as usize;
    let mut done = 0usize;
    for &pid in pids.iter().take(count) {
        if pid == 0 {
            continue;
        }
        unsafe {
            let h: HANDLE = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA,
                0,
                pid,
            );
            if h.is_null() {
                continue;
            }
            if EmptyWorkingSet(h) != 0 {
                done += 1;
            }
            CloseHandle(h);
        }
    }
    let after = query().avail;
    (done, after as i64 - before as i64)
}

/// 把自己的工作集也交还系统，缩回托盘时调用。
pub fn trim_self() {
    unsafe {
        EmptyWorkingSet(GetCurrentProcess());
    }
}

const SYSTEM_MEMORY_LIST_INFORMATION: u32 = 0x50;
const MEMORY_PURGE_STANDBY_LIST: u32 = 4;
const MEMORY_FLUSH_MODIFIED_LIST: u32 = 3;

type NtSetSystemInformationFn =
    unsafe extern "system" fn(u32, *mut core::ffi::c_void, u32) -> i32;

fn nt_set_system_information() -> Option<NtSetSystemInformationFn> {
    unsafe {
        let module = GetModuleHandleA(c"ntdll.dll".as_ptr() as *const u8);
        if module.is_null() {
            return None;
        }
        let addr = GetProcAddress(module, c"NtSetSystemInformation".as_ptr() as *const u8)?;
        Some(std::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            NtSetSystemInformationFn,
        >(addr))
    }
}

/// 深度清理：清空 Standby List 与 Modified Page List，需要管理员权限。
/// 返回 (是否成功, 可用内存增量字节)。
pub fn purge_standby_list() -> (bool, i64) {
    let Some(f) = nt_set_system_information() else {
        return (false, 0);
    };
    let before = query().avail;
    let mut ok = false;
    for cmd in [MEMORY_FLUSH_MODIFIED_LIST, MEMORY_PURGE_STANDBY_LIST] {
        let mut v = cmd;
        let status = unsafe {
            f(
                SYSTEM_MEMORY_LIST_INFORMATION,
                &mut v as *mut u32 as *mut core::ffi::c_void,
                4,
            )
        };
        if status == 0 {
            ok = true;
        }
    }
    let after = query().avail;
    (ok, after as i64 - before as i64)
}

pub fn fmt_bytes(b: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if b as f64 >= GB {
        format!("{:.2} GB", b as f64 / GB)
    } else {
        format!("{:.0} MB", b as f64 / MB)
    }
}

pub fn fmt_delta(d: i64) -> String {
    let mb = d as f64 / (1024.0 * 1024.0);
    format!("{mb:+.0} MB")
}

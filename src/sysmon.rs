//! CPU 占用率（优先 PDH Processor Utility 对齐任务管理器/TrafficMonitor，回退 GetSystemTimes）与网络速度采样。
use std::time::Instant;

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, MIB_IF_TABLE2,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
use windows_sys::Win32::System::Threading::GetSystemTimes;

#[repr(C)]
#[derive(Clone, Copy)]
struct PdhFmtCountervalue {
    c_status: u32,
    double_value: f64,
}

type PdhOpenQueryWFn = unsafe extern "system" fn(*const u16, usize, *mut isize) -> i32;
type PdhAddEnglishCounterWFn =
    unsafe extern "system" fn(isize, *const u16, usize, *mut isize) -> i32;
type PdhCollectQueryDataFn = unsafe extern "system" fn(isize) -> i32;
type PdhGetFormattedCounterValueFn =
    unsafe extern "system" fn(isize, u32, *mut u32, *mut PdhFmtCountervalue) -> i32;

struct PdhCpu {
    query: isize,
    counter: isize,
    collect: PdhCollectQueryDataFn,
    get_val: PdhGetFormattedCounterValueFn,
}

impl PdhCpu {
    fn new() -> Option<Self> {
        unsafe {
            let h = LoadLibraryA(c"pdh.dll".as_ptr() as *const u8);
            if h.is_null() {
                return None;
            }
            let open: PdhOpenQueryWFn =
                std::mem::transmute(GetProcAddress(h, c"PdhOpenQueryW".as_ptr() as *const u8)?);
            let add: PdhAddEnglishCounterWFn = std::mem::transmute(GetProcAddress(
                h,
                c"PdhAddEnglishCounterW".as_ptr() as *const u8,
            )?);
            let collect: PdhCollectQueryDataFn = std::mem::transmute(GetProcAddress(
                h,
                c"PdhCollectQueryData".as_ptr() as *const u8,
            )?);
            let get_val: PdhGetFormattedCounterValueFn = std::mem::transmute(GetProcAddress(
                h,
                c"PdhGetFormattedCounterValue".as_ptr() as *const u8,
            )?);

            let mut query: isize = 0;
            if open(std::ptr::null(), 0, &mut query) != 0 {
                return None;
            }
            let path: Vec<u16> = "\\Processor Information(_Total)\\% Processor Utility"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut counter: isize = 0;
            if add(query, path.as_ptr(), 0, &mut counter) != 0 {
                return None;
            }
            let _ = collect(query);
            Some(Self {
                query,
                counter,
                collect,
                get_val,
            })
        }
    }

    fn sample(&self) -> Option<u32> {
        unsafe {
            if (self.collect)(self.query) != 0 {
                return None;
            }
            let mut val = PdhFmtCountervalue {
                c_status: 0,
                double_value: 0.0,
            };
            // PDH_FMT_DOUBLE = 0x0000_0200
            if (self.get_val)(self.counter, 0x0000_0200, std::ptr::null_mut(), &mut val) != 0
                || val.c_status != 0
            {
                return None;
            }
            Some(val.double_value.round().clamp(0.0, 100.0) as u32)
        }
    }
}

fn ft_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

pub struct CpuSampler {
    pdh: Option<PdhCpu>,
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    initialized: bool,
}

impl CpuSampler {
    pub fn new() -> Self {
        let mut s = Self {
            pdh: PdhCpu::new(),
            prev_idle: 0,
            prev_kernel: 0,
            prev_user: 0,
            initialized: false,
        };
        let _ = s.sample_fallback();
        s
    }

    pub fn sample(&mut self) -> u32 {
        if let Some(pdh) = &self.pdh {
            if let Some(v) = pdh.sample() {
                return v;
            }
        }
        self.sample_fallback()
    }

    fn sample_fallback(&mut self) -> u32 {
        let mut idle = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let mut kernel = idle;
        let mut user = idle;
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return 0;
        }
        let i = ft_to_u64(idle);
        let k = ft_to_u64(kernel);
        let u = ft_to_u64(user);
        if !self.initialized {
            self.prev_idle = i;
            self.prev_kernel = k;
            self.prev_user = u;
            self.initialized = true;
            return 0;
        }
        let di = i.saturating_sub(self.prev_idle);
        let dk = k.saturating_sub(self.prev_kernel);
        let du = u.saturating_sub(self.prev_user);
        self.prev_idle = i;
        self.prev_kernel = k;
        self.prev_user = u;

        let total = dk.saturating_add(du);
        if total == 0 {
            return 0;
        }
        let busy = total.saturating_sub(di);
        ((busy as f64 * 100.0) / total as f64)
            .round()
            .clamp(0.0, 100.0) as u32
    }
}

pub struct NetSampler {
    prev_in: u64,
    prev_out: u64,
    prev_at: Instant,
    initialized: bool,
}

impl NetSampler {
    pub fn new() -> Self {
        let mut s = Self {
            prev_in: 0,
            prev_out: 0,
            prev_at: Instant::now(),
            initialized: false,
        };
        let _ = s.sample();
        s
    }

    /// 返回 (上传字节/秒, 下载字节/秒)。
    pub fn sample(&mut self) -> (f64, f64) {
        let (rx, tx) = query_octets();
        let now = Instant::now();
        if !self.initialized {
            self.prev_in = rx;
            self.prev_out = tx;
            self.prev_at = now;
            self.initialized = true;
            return (0.0, 0.0);
        }
        let dt = now.duration_since(self.prev_at).as_secs_f64().max(0.1);
        let drx = rx.saturating_sub(self.prev_in) as f64 / dt;
        let dtx = tx.saturating_sub(self.prev_out) as f64 / dt;
        self.prev_in = rx;
        self.prev_out = tx;
        self.prev_at = now;
        (dtx, drx)
    }
}

fn query_octets() -> (u64, u64) {
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    if unsafe { GetIfTable2(&mut table) } != 0 || table.is_null() {
        return (0, 0);
    }
    let mut total_in = 0u64;
    let mut total_out = 0u64;
    unsafe {
        let count = (*table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), count);
        for r in rows {
            let flags = r.InterfaceAndOperStatusFlags._bitfield;
            let is_hw = (flags & 0x01) != 0;
            let is_filter = (flags & 0x02) != 0;
            // 仅统计硬件网卡且排除 NDIS 过滤层/回环/隧道，避免与 TrafficMonitor 相比出现倍增或虚拟网卡干扰
            if r.OperStatus == 1 && is_hw && !is_filter && r.Type != 24 && r.Type != 131 {
                total_in = total_in.saturating_add(r.InOctets);
                total_out = total_out.saturating_add(r.OutOctets);
            }
        }
        FreeMibTable(table as *const _);
    }
    (total_in, total_out)
}

pub fn fmt_speed(bytes_per_sec: f64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const KB: f64 = 1024.0;
    if bytes_per_sec >= MB {
        format!("{:.2} MB/s", bytes_per_sec / MB)
    } else {
        format!("{:.1} KB/s", bytes_per_sec / KB)
    }
}

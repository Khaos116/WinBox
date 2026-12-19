//! 网卡枚举、DNS 测速与切换。
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_UNSPEC, SOCKADDR_IN};

use crate::sysutil::{exe_dir, run_hidden};

const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
const IF_TYPE_TUNNEL: u32 = 131;
const IF_OPER_STATUS_UP: i32 = 1;

#[derive(Clone)]
pub struct Adapter {
    pub friendly_name: String,
    pub description: String,
    pub dns: Vec<String>,
}

unsafe fn wide_to_string(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *p.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

/// 列出已连接的物理网卡（跳过回环与隧道）。
pub fn list_adapters() -> Vec<Adapter> {
    let mut size = 16 * 1024u32;
    let mut buf = vec![0u8; size as usize];
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
    let mut rc = unsafe {
        GetAdaptersAddresses(
            AF_UNSPEC as u32,
            flags,
            std::ptr::null(),
            buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
            &mut size,
        )
    };
    if rc == 111 {
        // ERROR_BUFFER_OVERFLOW
        buf = vec![0u8; size as usize];
        rc = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC as u32,
                flags,
                std::ptr::null(),
                buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
                &mut size,
            )
        };
    }
    if rc != 0 {
        return Vec::new();
    }

    let mut out = Vec::new();
    unsafe {
        let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !cur.is_null() {
            let a = &*cur;
            let skip = a.OperStatus != IF_OPER_STATUS_UP as i32
                || a.IfType == IF_TYPE_SOFTWARE_LOOPBACK
                || a.IfType == IF_TYPE_TUNNEL;
            if !skip {
                let mut dns = Vec::new();
                let mut d = a.FirstDnsServerAddress;
                while !d.is_null() {
                    let sa = (*d).Address.lpSockaddr;
                    if !sa.is_null() && (*sa).sa_family == AF_INET {
                        let sin = &*(sa as *const SOCKADDR_IN);
                        let o = sin.sin_addr.S_un.S_addr.to_ne_bytes();
                        let ip = Ipv4Addr::new(o[0], o[1], o[2], o[3]);
                        if !ip.is_loopback() {
                            dns.push(ip.to_string());
                        }
                    }
                    d = (*d).Next;
                }
                out.push(Adapter {
                    friendly_name: wide_to_string(a.FriendlyName),
                    description: wide_to_string(a.Description),
                    dns,
                });
            }
            cur = a.Next;
        }
    }
    out
}

#[derive(Clone, Serialize, Deserialize)]
pub struct DnsEntry {
    pub name: String,
    pub primary: String,
    #[serde(default)]
    pub secondary: String,
}

impl DnsEntry {
    pub fn is_dhcp(&self) -> bool {
        self.primary.is_empty()
    }
}

pub fn builtin_dns() -> Vec<DnsEntry> {
    let make = |name: &str, p: &str, s: &str| DnsEntry {
        name: name.into(),
        primary: p.into(),
        secondary: s.into(),
    };
    vec![
        make("自动获取 (DHCP)", "", ""),
        make("阿里 DNS", "223.5.5.5", "223.6.6.6"),
        make("腾讯 DNSPod", "119.29.29.29", "182.254.116.116"),
        make("Cloudflare", "1.1.1.1", "1.0.0.1"),
        make("Google", "8.8.8.8", "8.8.4.4"),
        make("114 DNS", "114.114.114.114", "114.114.115.115"),
        make("Quad9", "9.9.9.9", "149.112.112.112"),
    ]
}

/// 读取同目录 `dns.json`，失败则回退内置列表。
pub fn load_dns_list() -> Vec<DnsEntry> {
    let path = exe_dir().join("dns.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<DnsEntry>>(&s).ok())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(builtin_dns)
}

/// 构造一个最小 DNS A 记录查询包。
fn query_packet(domain: &str, id: u16) -> Vec<u8> {
    let mut p = Vec::with_capacity(32);
    p.extend_from_slice(&id.to_be_bytes());
    p.extend_from_slice(&[0x01, 0x00]); // 标准查询，期望递归
    p.extend_from_slice(&[0x00, 0x01]); // QDCOUNT = 1
    p.extend_from_slice(&[0, 0, 0, 0, 0, 0]); // AN/NS/AR = 0
    for label in domain.split('.') {
        p.push(label.len() as u8);
        p.extend_from_slice(label.as_bytes());
    }
    p.push(0);
    p.extend_from_slice(&[0x00, 0x01]); // QTYPE = A
    p.extend_from_slice(&[0x00, 0x01]); // QCLASS = IN
    p
}

/// 向某个 DNS 服务器发查询并返回 RTT 毫秒；超时/失败返回 None。
pub fn probe(server: &str, timeout_ms: u64) -> Option<u32> {
    let ip: IpAddr = server.parse().ok()?;
    let sock = UdpSocket::bind(if ip.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).ok()?;
    sock.set_read_timeout(Some(Duration::from_millis(timeout_ms))).ok()?;
    let id = (std::process::id() as u16) ^ 0x5a5a;
    let pkt = query_packet("www.baidu.com", id);
    let addr = SocketAddr::new(ip, 53);
    let t0 = Instant::now();
    sock.send_to(&pkt, addr).ok()?;
    let mut buf = [0u8; 512];
    loop {
        let (n, from) = sock.recv_from(&mut buf).ok()?;
        if from.ip() == ip && n >= 2 && buf[0..2] == id.to_be_bytes() {
            return Some(t0.elapsed().as_millis() as u32);
        }
        if t0.elapsed() > Duration::from_millis(timeout_ms) {
            return None;
        }
    }
}

/// 切换指定网卡的 DNS，需要管理员权限。
pub fn apply_dns(iface: &str, entry: &DnsEntry) -> Result<String, String> {
    let mut log = String::new();
    if entry.is_dhcp() {
        let o = run_hidden(
            "netsh",
            &["interface", "ipv4", "set", "dnsservers", &format!("name={iface}"), "source=dhcp"],
        )
        .map_err(|e| e.to_string())?;
        log.push_str(&o);
    } else {
        let o = run_hidden(
            "netsh",
            &[
                "interface",
                "ipv4",
                "set",
                "dnsservers",
                &format!("name={iface}"),
                "static",
                &entry.primary,
                "primary",
                "validate=no",
            ],
        )
        .map_err(|e| e.to_string())?;
        log.push_str(&o);
        if !entry.secondary.is_empty() {
            let o = run_hidden(
                "netsh",
                &[
                    "interface",
                    "ipv4",
                    "add",
                    "dnsservers",
                    &format!("name={iface}"),
                    &entry.secondary,
                    "index=2",
                    "validate=no",
                ],
            )
            .map_err(|e| e.to_string())?;
            log.push_str(&o);
        }
    }
    let t = log.trim();
    if t.is_empty() {
        Ok("已应用".into())
    } else if t.contains("须以管理员") || t.to_lowercase().contains("requires elevation") {
        Err(t.to_string())
    } else {
        Ok(t.to_string())
    }
}

pub fn flush_cache() -> String {
    match run_hidden("ipconfig", &["/flushdns"]) {
        Ok(s) if !s.trim().is_empty() => s.trim().to_string(),
        Ok(_) => "DNS 缓存已刷新".into(),
        Err(e) => e.to_string(),
    }
}

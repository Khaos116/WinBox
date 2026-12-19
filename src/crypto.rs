//! 币安现货/合约 24h 行情抓取（基于 WinHTTP，自动使用系统代理，零额外 TLS 依赖）。
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
};

use crate::sysutil::wide;

#[derive(Clone, Serialize, Deserialize)]
pub struct CoinConfig {
    pub symbol: String,
    pub futures: bool,
    pub decimals: u8,
}

#[derive(Clone, Default)]
pub struct CoinQuote {
    pub last_price: f64,
    pub prev_price: Option<f64>,
    pub change_pct: f64,
    pub high: f64,
    pub low: f64,
    pub ok: bool,
}

pub struct CryptoShared {
    pub enabled: bool,
    pub interval_secs: u64,
    pub configs: [CoinConfig; 4],
    pub quotes: [CoinQuote; 4],
    pub last_err: String,
}

impl Default for CryptoShared {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_secs: 2,
            configs: [
                CoinConfig {
                    symbol: "BTCUSDT".into(),
                    futures: false,
                    decimals: 2,
                },
                CoinConfig {
                    symbol: "ETHUSDT".into(),
                    futures: false,
                    decimals: 2,
                },
                CoinConfig {
                    symbol: "BNBUSDT".into(),
                    futures: false,
                    decimals: 2,
                },
                CoinConfig {
                    symbol: "PAXGUSDT".into(),
                    futures: false,
                    decimals: 2,
                },
            ],
            quotes: Default::default(),
            last_err: String::new(),
        }
    }
}

pub fn fmt_price(v: f64, decimals: u8) -> String {
    format!("{v:.*}", decimals as usize)
}

pub fn start_poller(ctx: egui::Context, shared: Arc<Mutex<CryptoShared>>) {
    std::thread::spawn(move || {
        let agent = wide("WinBox/1.0");
        let session = unsafe {
            WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                std::ptr::null(),
                std::ptr::null(),
                0,
            )
        };
        if session.is_null() {
            return;
        }
        unsafe {
            WinHttpSetTimeouts(session, 3000, 3000, 3000, 4000);
        }

        loop {
            let (enabled, interval, configs) = {
                let s = shared.lock().unwrap();
                (s.enabled, s.interval_secs.max(1), s.configs.clone())
            };
            if !enabled {
                std::thread::sleep(Duration::from_millis(400));
                continue;
            }

            let mut any_err = String::new();
            for (idx, cfg) in configs.iter().enumerate() {
                let sym = cfg.symbol.trim().to_uppercase();
                if sym.is_empty() {
                    continue;
                }
                match fetch_24hr(session, &sym, cfg.futures) {
                    Ok((last, pct, high, low)) => {
                        let mut s = shared.lock().unwrap();
                        let prev = if s.quotes[idx].ok {
                            Some(s.quotes[idx].last_price)
                        } else {
                            None
                        };
                        s.quotes[idx] = CoinQuote {
                            last_price: last,
                            prev_price: prev,
                            change_pct: pct,
                            high,
                            low,
                            ok: true,
                        };
                    }
                    Err(e) => {
                        any_err = format!("{sym}: {e}");
                    }
                }
            }
            {
                let mut s = shared.lock().unwrap();
                s.last_err = any_err;
            }
            ctx.request_repaint();
            std::thread::sleep(Duration::from_secs(interval));
        }
        #[allow(unreachable_code)]
        unsafe {
            WinHttpCloseHandle(session);
        }
    });
}

fn fetch_24hr(
    session: *mut core::ffi::c_void,
    symbol: &str,
    futures: bool,
) -> Result<(f64, f64, f64, f64), &'static str> {
    let (host, path) = if futures {
        (
            "fapi.binance.com",
            format!("/fapi/v1/ticker/24hr?symbol={symbol}"),
        )
    } else {
        (
            "api.binance.com",
            format!("/api/v3/ticker/24hr?symbol={symbol}"),
        )
    };
    let host_w = wide(host);
    let path_w = wide(&path);
    let verb_w = wide("GET");

    unsafe {
        let conn = WinHttpConnect(session, host_w.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0);
        if conn.is_null() {
            return Err("连接失败");
        }
        let req = WinHttpOpenRequest(
            conn,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if req.is_null() {
            WinHttpCloseHandle(conn);
            return Err("创建请求失败");
        }

        let ok = WinHttpSendRequest(req, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) != 0
            && WinHttpReceiveResponse(req, std::ptr::null_mut()) != 0;
        if !ok {
            WinHttpCloseHandle(req);
            WinHttpCloseHandle(conn);
            return Err("请求超时或被拒绝");
        }

        let mut body = Vec::with_capacity(1024);
        loop {
            let mut avail = 0u32;
            if WinHttpQueryDataAvailable(req, &mut avail) == 0 || avail == 0 {
                break;
            }
            let mut buf = vec![0u8; avail as usize];
            let mut read = 0u32;
            if WinHttpReadData(req, buf.as_mut_ptr() as *mut _, avail, &mut read) == 0 || read == 0 {
                break;
            }
            body.extend_from_slice(&buf[..read as usize]);
        }

        WinHttpCloseHandle(req);
        WinHttpCloseHandle(conn);

        let v: Value = serde_json::from_slice(&body).map_err(|_| "JSON 解析失败")?;
        let parse_f = |k: &str| -> Option<f64> { v.get(k)?.as_str()?.parse::<f64>().ok() };
        let last = parse_f("lastPrice").ok_or("缺少 lastPrice")?;
        let pct = parse_f("priceChangePercent").ok_or("缺少涨跌幅")?;
        let high = parse_f("highPrice").ok_or("缺少最高价")?;
        let low = parse_f("lowPrice").ok_or("缺少最低价")?;
        Ok((last, pct, high, low))
    }
}

//! WebDAV 配置同步（基于 WinHTTP，自动使用系统代理，零额外依赖）。
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
    WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE,
    WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

use crate::sysutil::wide;

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct WebDavConfig {
    pub url: String,
    pub username: String,
    pub password: String,
}

struct ParsedUrl {
    https: bool,
    host: String,
    port: u16,
    path: String,
}

fn parse_webdav_url(raw: &str) -> Result<ParsedUrl, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("请先填写 WebDAV 服务器地址".into());
    }
    let (https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("WebDAV 地址需以 https:// 或 http:// 开头".into());
    };

    let (host_port, raw_path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if host_port.is_empty() {
        return Err("WebDAV 地址缺少主机名".into());
    }

    let (host, port) = if let Some(colon) = host_port.rfind(':') {
        let h = &host_port[..colon];
        let p_str = &host_port[colon + 1..];
        if let Ok(p) = p_str.parse::<u16>() {
            (h.to_string(), p)
        } else {
            (host_port.to_string(), if https { 443 } else { 80 })
        }
    } else {
        (host_port.to_string(), if https { 443 } else { 80 })
    };

    let mut path = raw_path.to_string();
    if !path.to_ascii_lowercase().ends_with(".json") {
        if !path.ends_with('/') {
            path.push('/');
        }
        path.push_str("config.json");
    }

    Ok(ParsedUrl {
        https,
        host,
        port,
        path,
    })
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn build_headers(cfg: &WebDavConfig, content_type: Option<&str>) -> String {
    let mut h = String::new();
    if !cfg.username.is_empty() || !cfg.password.is_empty() {
        let cred = format!("{}:{}", cfg.username, cfg.password);
        let b64 = base64_encode(cred.as_bytes());
        h.push_str(&format!("Authorization: Basic {b64}\r\n"));
    }
    if let Some(ct) = content_type {
        h.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    h
}

unsafe fn query_status_code(req: *mut core::ffi::c_void) -> u32 {
    let mut status: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    WinHttpQueryHeaders(
        req,
        WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
        std::ptr::null(),
        &mut status as *mut u32 as *mut _,
        &mut size,
        std::ptr::null_mut(),
    );
    status
}

pub fn upload_config(cfg: &WebDavConfig, json_body: &str) -> Result<(), String> {
    let parsed = parse_webdav_url(&cfg.url)?;
    let ua = wide("WinBox/1.0");
    let host_w = wide(&parsed.host);
    let path_w = wide(&parsed.path);
    let verb_w = wide("PUT");
    let headers = build_headers(cfg, Some("application/json; charset=utf-8"));
    let headers_w = wide(&headers);
    let bytes = json_body.as_bytes();

    unsafe {
        let session = WinHttpOpen(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        );
        if session.is_null() {
            return Err("初始化 WinHTTP 失败".into());
        }
        WinHttpSetTimeouts(session, 5000, 5000, 10000, 15000);

        let conn = WinHttpConnect(session, host_w.as_ptr(), parsed.port, 0);
        if conn.is_null() {
            WinHttpCloseHandle(session);
            return Err("连接 WebDAV 服务器失败".into());
        }
        let flags = if parsed.https { WINHTTP_FLAG_SECURE } else { 0 };
        let req = WinHttpOpenRequest(
            conn,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        );
        if req.is_null() {
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
            return Err("创建 WebDAV 请求失败".into());
        }

        if !headers.is_empty() {
            WinHttpAddRequestHeaders(
                req,
                headers_w.as_ptr(),
                u32::MAX,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            );
        }

        let ok = WinHttpSendRequest(
            req,
            std::ptr::null(),
            0,
            bytes.as_ptr() as *const _,
            bytes.len() as u32,
            bytes.len() as u32,
            0,
        ) != 0
            && WinHttpReceiveResponse(req, std::ptr::null_mut()) != 0;

        if !ok {
            WinHttpCloseHandle(req);
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
            return Err("WebDAV 上传请求失败或超时".into());
        }

        let status = query_status_code(req);
        WinHttpCloseHandle(req);
        WinHttpCloseHandle(conn);
        WinHttpCloseHandle(session);

        if (200..300).contains(&status) {
            Ok(())
        } else if status == 401 || status == 403 {
            Err(format!("认证失败 (HTTP {status})，请检查用户名和密码"))
        } else if status == 409 {
            Err("HTTP 409: 请确认 WebDAV 目标目录已存在".into())
        } else {
            Err(format!("上传失败 (HTTP {status})"))
        }
    }
}

pub fn download_config(cfg: &WebDavConfig) -> Result<String, String> {
    let parsed = parse_webdav_url(&cfg.url)?;
    let ua = wide("WinBox/1.0");
    let host_w = wide(&parsed.host);
    let path_w = wide(&parsed.path);
    let verb_w = wide("GET");
    let headers = build_headers(cfg, None);
    let headers_w = wide(&headers);

    unsafe {
        let session = WinHttpOpen(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        );
        if session.is_null() {
            return Err("初始化 WinHTTP 失败".into());
        }
        WinHttpSetTimeouts(session, 5000, 5000, 10000, 15000);

        let conn = WinHttpConnect(session, host_w.as_ptr(), parsed.port, 0);
        if conn.is_null() {
            WinHttpCloseHandle(session);
            return Err("连接 WebDAV 服务器失败".into());
        }
        let flags = if parsed.https { WINHTTP_FLAG_SECURE } else { 0 };
        let req = WinHttpOpenRequest(
            conn,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        );
        if req.is_null() {
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
            return Err("创建 WebDAV 请求失败".into());
        }

        if !headers.is_empty() {
            WinHttpAddRequestHeaders(
                req,
                headers_w.as_ptr(),
                u32::MAX,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            );
        }

        let ok = WinHttpSendRequest(req, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) != 0
            && WinHttpReceiveResponse(req, std::ptr::null_mut()) != 0;

        if !ok {
            WinHttpCloseHandle(req);
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
            return Err("WebDAV 拉取请求失败或超时".into());
        }

        let status = query_status_code(req);
        if !(200..300).contains(&status) {
            WinHttpCloseHandle(req);
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
            return if status == 401 || status == 403 {
                Err(format!("认证失败 (HTTP {status})，请检查用户名和密码"))
            } else if status == 404 {
                Err("远端配置文件不存在 (HTTP 404)".into())
            } else {
                Err(format!("拉取失败 (HTTP {status})"))
            };
        }

        let mut body = Vec::with_capacity(4096);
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
        WinHttpCloseHandle(session);

        String::from_utf8(body).map_err(|_| "远端配置不是有效的 UTF-8 文本".into())
    }
}

pub fn test_connection(cfg: &WebDavConfig) -> Result<String, String> {
    let parsed = parse_webdav_url(&cfg.url)?;
    let dir_path = match parsed.path.rfind('/') {
        Some(idx) => &parsed.path[..=idx],
        None => "/",
    };
    let ua = wide("WinBox/1.0");
    let host_w = wide(&parsed.host);
    let path_w = wide(dir_path);
    let verb_w = wide("PROPFIND");
    let mut headers = build_headers(cfg, None);
    headers.push_str("Depth: 0\r\n");
    let headers_w = wide(&headers);

    unsafe {
        let session = WinHttpOpen(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        );
        if session.is_null() {
            return Err("初始化 WinHTTP 失败".into());
        }
        WinHttpSetTimeouts(session, 5000, 5000, 10000, 15000);

        let conn = WinHttpConnect(session, host_w.as_ptr(), parsed.port, 0);
        if conn.is_null() {
            WinHttpCloseHandle(session);
            return Err("连接 WebDAV 服务器失败".into());
        }
        let flags = if parsed.https { WINHTTP_FLAG_SECURE } else { 0 };
        let req = WinHttpOpenRequest(
            conn,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        );
        if req.is_null() {
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
            return Err("创建 WebDAV 请求失败".into());
        }

        WinHttpAddRequestHeaders(
            req,
            headers_w.as_ptr(),
            u32::MAX,
            WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
        );

        let ok = WinHttpSendRequest(req, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) != 0
            && WinHttpReceiveResponse(req, std::ptr::null_mut()) != 0;

        if !ok {
            WinHttpCloseHandle(req);
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
            return Err("WebDAV 连接失败或超时".into());
        }

        let status = query_status_code(req);
        WinHttpCloseHandle(req);
        WinHttpCloseHandle(conn);
        WinHttpCloseHandle(session);

        if (200..300).contains(&status) {
            Ok(format!("WebDAV 连接成功 (HTTP {status})"))
        } else if status == 401 || status == 403 {
            Err(format!("认证失败 (HTTP {status})，请检查用户名和密码"))
        } else if status == 404 {
            Err(format!("目录不存在 (HTTP 404)：{dir_path}"))
        } else {
            Err(format!("连接异常 (HTTP {status})"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_and_base64() {
        let u1 = parse_webdav_url("https://dav.jianguoyun.com/dav/winbox").unwrap();
        assert!(u1.https);
        assert_eq!(u1.host, "dav.jianguoyun.com");
        assert_eq!(u1.port, 443);
        assert_eq!(u1.path, "/dav/winbox/config.json");

        let u2 = parse_webdav_url("http://192.168.1.10:5005/backup/my.json").unwrap();
        assert!(!u2.https);
        assert_eq!(u2.host, "192.168.1.10");
        assert_eq!(u2.port, 5005);
        assert_eq!(u2.path, "/backup/my.json");

        assert_eq!(base64_encode(b"user:pass"), "dXNlcjpwYXNz");
    }
}

//! 本机回环 HTTP 解析层：严格校验 Host / Origin / 256-bit Bearer Token / 头部与请求体上限。

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

use super::handlers;
use super::{constant_time_eq, MAX_BODY_BYTES, MAX_HEADER_BYTES};
use crate::state::AppState;

fn is_valid_local_host(host: &str, port: u16) -> bool {
    let trimmed = host.trim().to_ascii_lowercase();
    trimmed == format!("127.0.0.1:{port}")
        || trimmed == format!("localhost:{port}")
        || trimmed == "127.0.0.1"
        || trimmed == "localhost"
}

fn extract_bearer_token(auth_header: &str) -> Option<&str> {
    let (scheme, token) = auth_header.trim().split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") {
        let tok = token.trim();
        if !tok.is_empty() {
            return Some(tok);
        }
    }
    None
}

pub(super) fn handle_client(mut stream: TcpStream, app: &AppHandle, expected_token: &str, port: u16) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let (method, path, _headers, body) =
        match read_and_auth_http_request(&mut stream, expected_token, port) {
            Ok(req) => req,
            Err((status, msg)) => {
                write_json_response(&mut stream, status, &json!({ "ok": false, "error": msg }));
                return;
            }
        };

    // 检查是否在设置中禁用了 CLI 接入（ping 保持可见以便返回明确状态）
    let route = path.split('?').next().unwrap_or(path.as_str());
    let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");

    if route == "/api/ping" && method == "GET" {
        let state = app.state::<AppState>();
        let ui_ready = state.ui_ready.load(Ordering::SeqCst);
        write_json_response(
            &mut stream,
            200,
            &json!({
                "ok": true,
                "pid": std::process::id(),
                "port": port,
                "version": env!("CARGO_PKG_VERSION"),
                "elevated": state.elevated,
                "ui_ready": ui_ready,
            }),
        );
        return;
    }

    let cli_allowed = app
        .state::<AppState>()
        .engine
        .lock()
        .map(|e| e.settings.cli_enabled)
        .unwrap_or(true);
    if !cli_allowed {
        write_json_response(
            &mut stream,
            403,
            &json!({ "ok": false, "error": "已在设置中关闭 CLI 远程操控，请先在游改工坊「设置」页开启" }),
        );
        return;
    }

    let payload: Value = if body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(e) => {
                write_json_response(
                    &mut stream,
                    400,
                    &json!({ "ok": false, "error": format!("请求体不是合法 JSON: {e}") }),
                );
                return;
            }
        }
    };

    let (status, resp) = handlers::dispatch(app, &method, route, query, &payload, port);
    write_json_response(&mut stream, status, &resp);
}

fn read_and_auth_http_request(
    stream: &mut TcpStream,
    expected_token: &str,
    port: u16,
) -> Result<(String, String, HashMap<String, String>, Vec<u8>), (u16, String)> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut reader = BufReader::new(stream);
    let mut header_raw = Vec::with_capacity(512);
    let mut found_end = false;

    while header_raw.len() < MAX_HEADER_BYTES {
        let Some(rem_time) = deadline.checked_duration_since(Instant::now()) else {
            return Err((408, "读取 HTTP 请求头超时".to_string()));
        };
        if rem_time.is_zero() {
            return Err((408, "读取 HTTP 请求头超时".to_string()));
        }
        let _ = reader.get_mut().set_read_timeout(Some(rem_time));

        let before = header_raw.len();
        let remaining = (MAX_HEADER_BYTES - before) as u64;
        let n = (&mut reader)
            .take(remaining)
            .read_until(b'\n', &mut header_raw)
            .map_err(|e| {
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) {
                    (408, "读取 HTTP 请求头超时".to_string())
                } else {
                    (400, format!("读取请求头失败: {e}"))
                }
            })?;
        if n == 0 {
            break;
        }
        let line = &header_raw[before..];
        if line == b"\r\n" || line == b"\n" {
            found_end = true;
            break;
        }
    }

    if header_raw.is_empty() {
        return Err((400, "空连接".to_string()));
    }
    if !found_end {
        if header_raw.len() >= MAX_HEADER_BYTES {
            return Err((431, "请求头超出 16KB 限制".to_string()));
        }
        return Err((400, "HTTP 请求头不完整".to_string()));
    }

    let head_str = std::str::from_utf8(&header_raw)
        .map_err(|_| (400, "HTTP 请求头包含非法 UTF-8".to_string()))?;
    let mut lines = head_str.lines();
    let request_line = lines.next().unwrap_or("");
    let parts: Vec<&str> = request_line.trim().split_whitespace().collect();
    if parts.len() < 2 {
        return Err((400, "无效的 HTTP 请求行".to_string()));
    }
    let method = parts[0].to_uppercase();
    let path = parts[1].to_string();

    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    // 阻止浏览器跨域访问与 DNS Rebinding
    if headers.contains_key("origin")
        || headers
            .get("sec-fetch-site")
            .map(|v| v.trim().eq_ignore_ascii_case("cross-site"))
            .unwrap_or(false)
    {
        return Err((403, "禁止浏览器跨域访问本机控制接口".to_string()));
    }
    match headers.get("host") {
        Some(host) if is_valid_local_host(host, port) => {}
        _ => return Err((403, "缺少或非法的 Host 头".to_string())),
    }

    let auth_ok = headers
        .get("authorization")
        .and_then(|v| extract_bearer_token(v))
        .map(|tok| constant_time_eq(tok, expected_token))
        .unwrap_or(false);
    if !auth_ok {
        return Err((401, "本机控制 Token 校验失败（请通过 gt-ctl 调用）".to_string()));
    }

    let content_len: usize = match headers.get("content-length") {
        None => 0,
        Some(raw) => raw
            .trim()
            .parse::<usize>()
            .map_err(|_| (400, "无效的 Content-Length".to_string()))?,
    };
    if content_len > MAX_BODY_BYTES {
        return Err((413, "请求体超过 4MB 限制".to_string()));
    }

    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        let mut read_so_far = 0usize;
        while read_so_far < content_len {
            let Some(rem_time) = deadline.checked_duration_since(Instant::now()) else {
                return Err((408, "读取请求体超时".to_string()));
            };
            let _ = reader.get_mut().set_read_timeout(Some(rem_time));
            let n = reader
                .read(&mut body[read_so_far..])
                .map_err(|e| (400, format!("读取请求体失败: {e}")))?;
            if n == 0 {
                return Err((400, "连接意外断开".to_string()));
            }
            read_so_far += n;
        }
    }

    Ok((method, path, headers, body))
}

pub(super) fn write_json_response(stream: &mut TcpStream, status: u16, payload: &Value) {
    let body = serde_json::to_vec(payload).unwrap_or_else(|_| b"{\"ok\":false}".to_vec());
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
    let _ = stream.flush();
}

#[cfg(test)]
mod tests {
    use super::super::{constant_time_eq, generate_session_token};
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn token_is_256bit_hex_and_unique() {
        let a = generate_session_token();
        let b = generate_session_token();
        assert_eq!(a.len(), 64);
        assert_eq!(b.len(), 64);
        assert_ne!(a, b);
        assert!(constant_time_eq(&a, &a));
        assert!(!constant_time_eq(&a, &b));
    }

    #[test]
    fn control_http_rejects_origin_bad_host_and_oversized_header() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let tok = "test_secret_token_123456";

        let c1 = std::thread::spawn(move || {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let _ = s.write_all(
                format!(
                    "GET /api/ping HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.test\r\nAuthorization: Bearer {tok}\r\n\r\n"
                )
                .as_bytes(),
            );
        });
        let (mut srv1, _) = listener.accept().unwrap();
        assert_eq!(read_and_auth_http_request(&mut srv1, tok, port).unwrap_err().0, 403);
        c1.join().unwrap();

        let c2 = std::thread::spawn(move || {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let _ = s.write_all(&vec![b'X'; 20 * 1024]);
        });
        let (mut srv2, _) = listener.accept().unwrap();
        assert_eq!(read_and_auth_http_request(&mut srv2, tok, port).unwrap_err().0, 431);
        c2.join().unwrap();
    }
}

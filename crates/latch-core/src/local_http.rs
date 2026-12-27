//! Minimal loopback-only HTTP/1.1 client used for the optional local vision
//! server. There is no TLS and no way to address a non-loopback host.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

/// Parse and validate a loopback HTTP origin. Returns a normalized origin with
/// no trailing slash. Paths, query strings, userinfo and non-loopback hosts
/// are rejected.
pub fn validate_base_url(url: &str) -> Result<String, String> {
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("HTTP://"))
        .ok_or_else(|| format!("only http:// loopback origins are allowed (got {url})"))?;
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if authority.is_empty()
        || authority.contains('/')
        || authority.contains('?')
        || authority.contains('#')
    {
        return Err(format!(
            "vision server URL must be an origin without path (got {url})"
        ));
    }
    if authority.contains('@') {
        return Err("userinfo is not allowed in vision server URL".into());
    }
    let (host, port) = split_host_port(authority)?;
    let host_lower = host.to_ascii_lowercase();
    let loopback = matches!(
        host_lower.as_str(),
        "127.0.0.1" | "localhost" | "::1" | "[::1]"
    );
    if !loopback {
        return Err(format!(
            "vision server must be loopback (127.0.0.1, localhost or ::1); refusing {host}"
        ));
    }
    if port == 0 {
        return Err("vision server port must not be zero".into());
    }
    Ok(format!("http://{authority}"))
}

fn split_host_port(authority: &str) -> Result<(String, u16), String> {
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest
            .find(']')
            .ok_or_else(|| "unterminated IPv6 literal".to_string())?;
        let host = format!("[{}]", &rest[..end]);
        let after = &rest[end + 1..];
        let port = if let Some(p) = after.strip_prefix(':') {
            p.parse::<u16>().map_err(|_| "invalid port".to_string())?
        } else if after.is_empty() {
            80
        } else {
            return Err("unexpected characters after IPv6 literal".into());
        };
        return Ok((host, port));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() => {
            let port = port
                .parse::<u16>()
                .map_err(|_| "invalid port".to_string())?;
            Ok((host.to_string(), port))
        }
        Some(_) => Err("missing host".into()),
        None => Ok((authority.to_string(), 80)),
    }
}

fn connect(base: &str) -> Result<(TcpStream, String), String> {
    let authority = base
        .strip_prefix("http://")
        .ok_or_else(|| "not an http origin".to_string())?;
    let (host, port) = split_host_port(authority)?;
    let connect_host = host.trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<SocketAddr> = (connect_host, port)
        .to_socket_addrs()
        .map_err(|e| format!("could not resolve {authority}: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("no address for {authority}"));
    }
    let mut last_err = None;
    for addr in addrs {
        if !addr.ip().is_loopback() {
            return Err(format!("refusing non-loopback address {addr}"));
        }
        match TcpStream::connect_timeout(&addr, Duration::from_secs(2)) {
            Ok(stream) => return Ok((stream, authority.to_string())),
            Err(e) => last_err = Some(e),
        }
    }
    Err(format!(
        "could not connect to {authority}: {}",
        last_err.map(|e| e.to_string()).unwrap_or_default()
    ))
}

/// POST a JSON body to `base + path` and return the response body on HTTP 2xx.
pub fn post_json(
    base_url: &str,
    path: &str,
    json_body: &str,
    timeout: Duration,
) -> Result<String, String> {
    let base = validate_base_url(base_url)?;
    if !path.starts_with('/') {
        return Err("request path must start with /".into());
    }
    let (mut stream, authority) = connect(&base)?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout.max(Duration::from_secs(2))));
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {authority}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json_body}",
        json_body.len()
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("write failed: {e}"))?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| {
        format!(
            "read failed or timed out after {} ms: {e}",
            timeout.as_millis()
        )
    })?;
    parse_http_response(&raw)
}

fn parse_http_response(raw: &[u8]) -> Result<String, String> {
    let header_end = find_subslice(raw, b"\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response (no header terminator)".to_string())?;
    let headers = String::from_utf8_lossy(&raw[..header_end]);
    let mut lines = headers.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("malformed HTTP status line: {status_line:?}"))?;
    let mut chunked = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
        }
    }
    let body = &raw[header_end + 4..];
    let decoded = if chunked {
        decode_chunked(body)?
    } else {
        body.to_vec()
    };
    if !(200..300).contains(&status) {
        let text = String::from_utf8_lossy(&decoded);
        return Err(format!("HTTP {status}: {}", truncate(&text, 500)));
    }
    String::from_utf8(decoded).map_err(|e| format!("response was not UTF-8: {e}"))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn decode_chunked(mut body: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let line_end =
            find_subslice(body, b"\r\n").ok_or_else(|| "malformed chunked response".to_string())?;
        let size_line = String::from_utf8_lossy(&body[..line_end]);
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| format!("invalid chunk size {size_hex:?}"))?;
        body = &body[line_end + 2..];
        if size == 0 {
            break;
        }
        if body.len() < size + 2 {
            return Err("truncated chunked response".into());
        }
        out.extend_from_slice(&body[..size]);
        body = &body[size + 2..];
    }
    Ok(out)
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect::<String>() + "…"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn only_loopback_origins_are_accepted() {
        assert_eq!(
            validate_base_url("http://127.0.0.1:8080/").unwrap(),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            validate_base_url("http://localhost:8080").unwrap(),
            "http://localhost:8080"
        );
        assert_eq!(
            validate_base_url("http://[::1]:8080").unwrap(),
            "http://[::1]:8080"
        );
        for bad in [
            "https://127.0.0.1:8080",
            "http://192.168.1.20:8080",
            "http://example.com",
            "http://127.0.0.1:8080/v1",
            "http://user@127.0.0.1:8080",
            "http://127.0.0.1.evil.test:8080",
            "ftp://127.0.0.1:21",
        ] {
            assert!(validate_base_url(bad).is_err(), "accepted {bad}");
        }
    }

    #[test]
    fn posts_json_and_reads_content_length_response() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(req.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
            assert!(req.contains("\"x\":1"));
            let body = "{\"ok\":true}";
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        });
        let out = post_json(
            &format!("http://{addr}"),
            "/v1/chat/completions",
            "{\"x\":1}",
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(out, "{\"ok\":true}");
        handle.join().unwrap();
    }

    #[test]
    fn decodes_chunked_responses() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n{\"a\"\r\n3\r\n:1}\r\n0\r\n\r\n";
        assert_eq!(parse_http_response(raw).unwrap(), "{\"a\":1}");
    }

    #[test]
    fn reports_http_errors() {
        let raw = b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 4\r\n\r\nbusy";
        let err = parse_http_response(raw).unwrap_err();
        assert!(err.contains("503"));
        assert!(err.contains("busy"));
    }
}

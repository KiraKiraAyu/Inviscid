//! Controlled, host-allowlisted HTTP proxy for `protocol_v1` plugins.

use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use gpui::http_client::Url;
use gpui::http_client::http::{HeaderName, HeaderValue, Method};

use crate::export::assets::encode_base64;
use crate::http::read_limited_bytes;

use super::manager::decode_base64;

pub const MAX_HTTP_BODY_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB
pub const MAX_HTTP_TIMEOUT_SECS: u64 = 30;
pub const MAX_HTTP_REDIRECTS: usize = 5;
const DEFAULT_HTTP_TIMEOUT_SECS: u64 = 15;

fn normalize_host(host: &str) -> String {
    host.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase()
}

/// Returns true when `host` matches an exact entry or strict dot-boundary `*.suffix` entry.
pub fn host_matches_allowlist(host: &str, allowlist: &[String]) -> bool {
    let target = normalize_host(host);
    if target.is_empty() {
        return false;
    }
    allowlist.iter().any(|pattern| {
        let pat = normalize_host(pattern);
        if let Some(suffix) = pat.strip_prefix("*.") {
            if suffix.is_empty() {
                return false;
            }
            target.len() > suffix.len() + 1
                && target.ends_with(suffix)
                && target.as_bytes()[target.len() - suffix.len() - 1] == b'.'
        } else {
            target == pat
        }
    })
}

fn is_loopback_host(host: &str) -> bool {
    let normalized = normalize_host(host);
    if normalized == "localhost" {
        return true;
    }
    normalized
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

fn is_disallowed_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let is_cgnat = octets[0] == 100 && (64..=127).contains(&octets[1]);
    ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || is_cgnat
}

fn is_disallowed_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_disallowed_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_disallowed_ipv4(mapped);
            }
            let seg0 = v6.segments()[0];
            let is_link_local = (seg0 & 0xffc0) == 0xfe80;
            let is_ula = (seg0 & 0xfe00) == 0xfc00;
            v6.is_unspecified() || v6.is_loopback() || v6.is_multicast() || is_link_local || is_ula
        }
    }
}

/// Validates a URL against the plugin's `http_hosts` allowlist and SSRF IP restrictions.
pub fn validate_proxy_url(raw_url: &str, allowlist: &[String]) -> Result<Url> {
    if allowlist.is_empty() {
        bail!("Plugin does not declare any 'http_hosts' permissions");
    }
    let url = Url::parse(raw_url.trim()).with_context(|| format!("Invalid URL '{raw_url}'"))?;
    if !url.username().is_empty() || url.password().is_some() {
        bail!("Credentials embedded in URL are not allowed");
    }
    let host = url
        .host_str()
        .ok_or_else(|| anyhow!("URL '{raw_url}' must include a host"))?;
    if !host_matches_allowlist(host, allowlist) {
        bail!("Host '{host}' is not allowed by plugin http_hosts");
    }

    let loopback = is_loopback_host(host);
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        "http" => bail!("Plain HTTP is only allowed for explicitly allowlisted loopback hosts"),
        other => bail!("Unsupported URL scheme '{other}' in http.request"),
    }

    if !loopback {
        let port = url.port_or_known_default().unwrap_or(443);
        let bare_host = normalize_host(host);
        let addrs: Vec<_> = (bare_host.as_str(), port)
            .to_socket_addrs()
            .with_context(|| format!("Failed to resolve host '{bare_host}'"))?
            .collect();
        if addrs.is_empty() {
            bail!("Host '{bare_host}' resolved to no addresses");
        }
        for addr in addrs {
            if is_disallowed_ip(addr.ip()) {
                bail!(
                    "Host '{bare_host}' resolved to disallowed IP address {}",
                    addr.ip()
                );
            }
        }
    }

    Ok(url)
}

fn is_hop_by_hop_header(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "upgrade"
            | "host"
            | "content-length"
    )
}

fn url_origin(url: &Url) -> (&str, String, Option<u16>) {
    (
        url.scheme(),
        url.host_str().map(normalize_host).unwrap_or_default(),
        url.port_or_known_default(),
    )
}

fn parse_method(raw: Option<&str>) -> Result<Method> {
    let m = raw.unwrap_or("GET").trim().to_ascii_uppercase();
    match m.as_str() {
        "GET" => Ok(Method::GET),
        "POST" => Ok(Method::POST),
        "PUT" => Ok(Method::PUT),
        "PATCH" => Ok(Method::PATCH),
        "DELETE" => Ok(Method::DELETE),
        "HEAD" => Ok(Method::HEAD),
        other => bail!("Unsupported HTTP method '{other}'"),
    }
}

/// Executes a bounded, allowlisted HTTP request on behalf of a `protocol_v1` plugin.
pub fn execute_proxied_http_request(
    request: &serde_json::Value,
    allowlist: &[String],
) -> Result<serde_json::Value> {
    let raw_url = request
        .get("url")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("http.request requires string field 'url'"))?;
    let mut current_url = validate_proxy_url(raw_url, allowlist)?;
    let mut method = parse_method(request.get("method").and_then(|v| v.as_str()))?;
    let timeout_secs = request
        .get("timeout_secs")
        .and_then(|v| v.as_u64())
        .unwrap_or(DEFAULT_HTTP_TIMEOUT_SECS)
        .clamp(1, MAX_HTTP_TIMEOUT_SECS);
    let timeout = Duration::from_secs(timeout_secs);

    let response_mode = request
        .get("response_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("auto");
    if !matches!(response_mode, "auto" | "base64" | "text") {
        bail!("Invalid response_mode '{response_mode}' (expected auto, base64, or text)");
    }

    let mut headers: Vec<(HeaderName, HeaderValue)> = Vec::new();
    if let Some(obj) = request.get("headers").and_then(|v| v.as_object()) {
        for (k, v) in obj {
            let lower = k.trim().to_ascii_lowercase();
            if is_hop_by_hop_header(&lower) {
                continue;
            }
            let Some(val_str) = v.as_str() else {
                bail!("Header '{k}' value must be a string");
            };
            let name = HeaderName::from_bytes(lower.as_bytes())
                .with_context(|| format!("Invalid header name '{k}'"))?;
            let value = HeaderValue::from_str(val_str)
                .with_context(|| format!("Invalid header value for '{k}'"))?;
            headers.push((name, value));
        }
    }

    let mut body_bytes = if let Some(b64) = request.get("body_base64").and_then(|v| v.as_str()) {
        decode_base64(b64).context("Invalid base64 in http.request body_base64")?
    } else if let Some(text) = request.get("body_text").and_then(|v| v.as_str()) {
        text.as_bytes().to_vec()
    } else {
        Vec::new()
    };
    if body_bytes.len() as u64 > MAX_HTTP_BODY_BYTES {
        bail!(
            "Request body ({} bytes) exceeds limit of {MAX_HTTP_BODY_BYTES} bytes",
            body_bytes.len()
        );
    }

    let req_agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .new_agent();
    let mut redirects = 0usize;

    loop {
        let mut builder = gpui::http_client::http::Request::builder()
            .method(method.clone())
            .uri(current_url.as_str());
        for (name, val) in &headers {
            builder = builder.header(name, val);
        }

        let resp = if body_bytes.is_empty() {
            let req = builder.body(()).context("Failed to build HTTP request")?;
            req_agent
                .run(req)
                .map_err(|e| anyhow!("HTTP request failed: {e}"))
        } else {
            let req = builder
                .body(body_bytes.clone())
                .context("Failed to build HTTP request")?;
            req_agent
                .run(req)
                .map_err(|e| anyhow!("HTTP request failed: {e}"))
        };
        let resp = resp?;

        let status = resp.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308)
            && let Some(loc_val) = resp
                .headers()
                .get(gpui::http_client::http::header::LOCATION)
            && let Ok(loc_str) = loc_val.to_str()
        {
            if redirects >= MAX_HTTP_REDIRECTS {
                bail!("Too many redirects (exceeded {MAX_HTTP_REDIRECTS})");
            }
            let next_raw = current_url
                .join(loc_str.trim())
                .with_context(|| format!("Invalid redirect Location '{loc_str}'"))?;
            let next_url = validate_proxy_url(next_raw.as_str(), allowlist)?;
            if url_origin(&next_url) != url_origin(&current_url) {
                headers.retain(|(name, _)| {
                    let s = name.as_str();
                    s != "authorization" && s != "cookie"
                });
            }
            if status == 303 || (matches!(status, 301 | 302) && method == Method::POST) {
                method = Method::GET;
                body_bytes.clear();
            }
            current_url = next_url;
            redirects += 1;
            continue;
        }

        let mut resp_headers = serde_json::Map::new();
        for (name, value) in resp.headers() {
            if let Ok(val_str) = value.to_str() {
                resp_headers.insert(
                    name.as_str().to_ascii_lowercase(),
                    serde_json::Value::String(val_str.to_string()),
                );
            }
        }

        let raw_body = read_limited_bytes(resp.into_body().into_reader(), MAX_HTTP_BODY_BYTES)
            .context("Reading proxied HTTP response body")?;

        let mut out = serde_json::Map::new();
        out.insert("status".to_string(), serde_json::json!(status));
        out.insert(
            "url".to_string(),
            serde_json::Value::String(current_url.to_string()),
        );
        out.insert(
            "headers".to_string(),
            serde_json::Value::Object(resp_headers),
        );

        match response_mode {
            "base64" => {
                out.insert(
                    "body_base64".to_string(),
                    serde_json::Value::String(encode_base64(&raw_body)),
                );
            }
            "text" => {
                let text = String::from_utf8(raw_body)
                    .context("Response body is not valid UTF-8 for response_mode='text'")?;
                out.insert("body_text".to_string(), serde_json::Value::String(text));
            }
            _ => match String::from_utf8(raw_body) {
                Ok(text) => {
                    out.insert("body_text".to_string(), serde_json::Value::String(text));
                }
                Err(err) => {
                    out.insert(
                        "body_base64".to_string(),
                        serde_json::Value::String(encode_base64(&err.into_bytes())),
                    );
                }
            },
        }

        return Ok(serde_json::Value::Object(out));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn allowlist_matches_exact_and_strict_wildcard() {
        let allow = vec![
            "api.example.com".to_string(),
            "*.docs.example.com".to_string(),
            "::1".to_string(),
        ];
        assert!(host_matches_allowlist("API.EXAMPLE.COM", &allow));
        assert!(host_matches_allowlist("v1.docs.example.com", &allow));
        assert!(host_matches_allowlist("a.b.docs.example.com", &allow));
        assert!(host_matches_allowlist("[::1]", &allow));

        assert!(!host_matches_allowlist("docs.example.com", &allow));
        assert!(!host_matches_allowlist("evil-docs.example.com", &allow));
        assert!(!host_matches_allowlist("other.example.com", &allow));
    }

    #[test]
    fn validate_proxy_url_blocks_ssrf_and_disallowed_schemes() {
        let allow = vec![
            "169.254.169.254".to_string(),
            "10.0.0.1".to_string(),
            "example.com".to_string(),
        ];
        assert!(validate_proxy_url("http://127.0.0.1:8080/", &allow).is_err());
        assert!(validate_proxy_url("https://169.254.169.254/latest", &allow).is_err());
        assert!(validate_proxy_url("https://10.0.0.1/secret", &allow).is_err());
        assert!(validate_proxy_url("http://example.com/", &allow).is_err());
        assert!(validate_proxy_url("file:///etc/passwd", &allow).is_err());
        assert!(validate_proxy_url("https://user:pass@example.com/", &allow).is_err());
        assert!(validate_proxy_url("https://example.com/", &[]).is_err());

        let loopback_allow = vec!["127.0.0.1".to_string()];
        assert!(validate_proxy_url("http://127.0.0.1:8080/ok", &loopback_allow).is_ok());
    }

    #[test]
    fn execute_proxied_request_handles_get_post_and_redirect_stripping() {
        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        let target_addr = target.local_addr().unwrap();
        let target_thread = std::thread::spawn(move || {
            let (mut stream, _) = target.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = if req.to_ascii_lowercase().contains("authorization:") {
                "LEAKED"
            } else {
                "CLEAN"
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(resp.as_bytes()).unwrap();
        });

        let origin = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin_addr = origin.local_addr().unwrap();
        let origin_thread = std::thread::spawn(move || {
            // 1. POST echo (read full headers + Content-Length body across TCP chunks)
            let (mut s1, _) = origin.accept().unwrap();
            let mut req_bytes = Vec::new();
            let mut chunk = [0u8; 4096];
            let header_end = loop {
                let n = s1.read(&mut chunk).unwrap();
                if n == 0 {
                    break req_bytes.len();
                }
                req_bytes.extend_from_slice(&chunk[..n]);
                if let Some(pos) = req_bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let header_str = String::from_utf8_lossy(&req_bytes[..header_end]).to_string();
            assert!(header_str.starts_with("POST /echo "));
            let content_len = header_str
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            while req_bytes.len() < header_end + content_len {
                let n = s1.read(&mut chunk).unwrap();
                if n == 0 {
                    break;
                }
                req_bytes.extend_from_slice(&chunk[..n]);
            }
            let body = &req_bytes[header_end..req_bytes.len().min(header_end + content_len)];
            let header = format!(
                "HTTP/1.1 201 Created\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            s1.write_all(header.as_bytes()).unwrap();
            s1.write_all(body).unwrap();

            // 2. Cross-port redirect (different origin -> strips Authorization)
            let (mut s2, _) = origin.accept().unwrap();
            let _ = s2.read(&mut chunk).unwrap();
            let resp2 = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{target_addr}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            s2.write_all(resp2.as_bytes()).unwrap();
        });

        let allow = vec!["127.0.0.1".to_string()];
        let post_res = execute_proxied_http_request(
            &serde_json::json!({
                "url": format!("http://{origin_addr}/echo"),
                "method": "POST",
                "headers": { "Content-Type": "text/plain", "Connection": "keep-alive" },
                "body_text": "hello-proxy"
            }),
            &allow,
        )
        .unwrap();
        assert_eq!(post_res["status"], 201);
        assert_eq!(post_res["body_text"], "hello-proxy");

        let redir_res = execute_proxied_http_request(
            &serde_json::json!({
                "url": format!("http://{origin_addr}/redir"),
                "headers": { "Authorization": "Bearer secret-token" }
            }),
            &allow,
        )
        .unwrap();
        assert_eq!(redir_res["status"], 200);
        assert_eq!(redir_res["body_text"], "CLEAN");

        origin_thread.join().unwrap();
        target_thread.join().unwrap();
    }

    #[test]
    fn execute_proxied_request_rejects_redirect_to_disallowed_host() {
        let origin = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin_addr = origin.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (mut s, _) = origin.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf).unwrap();
            s.write_all(
                b"HTTP/1.1 302 Found\r\nLocation: https://evil.example.com/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        });
        let err = execute_proxied_http_request(
            &serde_json::json!({ "url": format!("http://{origin_addr}/start") }),
            &["127.0.0.1".to_string()],
        )
        .unwrap_err();
        assert!(err.to_string().contains("not allowed"));
        t.join().unwrap();
    }
}

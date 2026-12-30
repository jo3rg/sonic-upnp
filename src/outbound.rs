//! Minimal outbound HTTP for webhooks and scrobbling.
//!
//! Plain `http://` uses a Tokio socket. `https://` is handed to the system `curl`, which QTS ships
//! together with a maintained CA bundle; that keeps a TLS stack out of this binary.

use crate::radio::decode_chunked;
use anyhow::{Context, Result, anyhow, bail};
use std::path::Path;
use std::process::Stdio;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::time::{Duration, timeout};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_RESPONSE: u64 = 256 * 1024;
const USER_AGENT: &str = concat!("SonicUPnP/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

impl HttpResponse {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

#[derive(Debug, PartialEq)]
struct ParsedUrl<'a> {
    https: bool,
    authority: &'a str,
    host: &'a str,
    port: u16,
    path: &'a str,
}

fn parse_url(url: &str) -> Result<ParsedUrl<'_>> {
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        bail!("URL must not contain spaces or control characters");
    }
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        bail!("URL must start with http:// or https://");
    };
    let rest = rest.split('#').next().unwrap_or("");
    let split = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(split);
    if authority.contains('@') {
        bail!("URL must not contain a username or password");
    }
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (h, p) = v6.split_once(']').context("invalid IPv6 address in URL")?;
        (h, p.strip_prefix(':'))
    } else {
        match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        }
    };
    if host.is_empty() {
        bail!("URL has no host name");
    }
    let port = match port {
        Some(p) => p.parse().map_err(|_| anyhow!("invalid port in URL"))?,
        None if https => 443,
        None => 80,
    };
    Ok(ParsedUrl {
        https,
        authority,
        host,
        port,
        path,
    })
}

pub fn validate_url(url: &str) -> Result<()> {
    parse_url(url).map(|_| ())
}

/// Send one request. `body` of `None` means GET, otherwise POST with the given content type.
/// Redirects are not followed, so credentials never leave the configured host.
pub async fn request(
    url: &str,
    headers: &[(&str, &str)],
    body: Option<(&str, &str)>,
) -> Result<HttpResponse> {
    let parsed = parse_url(url)?;
    if headers
        .iter()
        .any(|(k, v)| k.chars().chain(v.chars()).any(char::is_control))
    {
        bail!("header values must not contain control characters");
    }
    let fut = async {
        if parsed.https {
            request_curl(url, headers, body).await
        } else {
            request_plain(&parsed, headers, body).await
        }
    };
    timeout(TOTAL_TIMEOUT + Duration::from_secs(2), fut)
        .await
        .map_err(|_| anyhow!("request timed out"))?
}

async fn request_plain(
    url: &ParsedUrl<'_>,
    headers: &[(&str, &str)],
    body: Option<(&str, &str)>,
) -> Result<HttpResponse> {
    let mut stream = timeout(CONNECT_TIMEOUT, TcpStream::connect((url.host, url.port)))
        .await
        .map_err(|_| anyhow!("connection to {} timed out", url.authority))?
        .with_context(|| format!("could not connect to {}", url.authority))?;
    let slash = if url.path.starts_with('/') { "" } else { "/" };
    let method = if body.is_some() { "POST" } else { "GET" };
    let mut req = format!(
        "{method} {slash}{} HTTP/1.1\r\nHost: {}\r\nUser-Agent: {USER_AGENT}\r\nAccept: */*\r\nConnection: close\r\n",
        url.path, url.authority
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some((content_type, data)) = body {
        req.push_str(&format!(
            "Content-Type: {content_type}\r\nContent-Length: {}\r\n\r\n{data}",
            data.len()
        ));
    } else {
        req.push_str("\r\n");
    }
    stream.write_all(req.as_bytes()).await?;
    let mut raw = Vec::new();
    let read = timeout(TOTAL_TIMEOUT, stream.take(MAX_RESPONSE).read_to_end(&mut raw)).await;
    // Some small servers ignore `Connection: close`; keep a response that already arrived.
    if raw.is_empty() {
        read.map_err(|_| anyhow!("no response from {}", url.authority))??;
    }
    parse_response(&raw)
}

fn parse_response(raw: &[u8]) -> Result<HttpResponse> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .context("incomplete HTTP response")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
    let status = head
        .strip_prefix("http/1.")
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .context("invalid HTTP status line")?;
    let payload = &raw[split + 4..];
    let body = if head.contains("transfer-encoding: chunked") {
        decode_chunked(payload)
    } else {
        String::from_utf8_lossy(payload).into_owned()
    };
    Ok(HttpResponse { status, body })
}

fn find_curl() -> Option<&'static str> {
    ["/sbin/curl", "/usr/bin/curl", "/usr/local/bin/curl", "/opt/bin/curl"]
        .into_iter()
        .find(|p| Path::new(p).is_file())
}

fn curl_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Everything goes through curl's stdin config so tokens never appear in the process list.
async fn request_curl(
    url: &str,
    headers: &[(&str, &str)],
    body: Option<(&str, &str)>,
) -> Result<HttpResponse> {
    let curl = find_curl().context("HTTPS needs the system curl binary, which was not found")?;
    let mut conf = format!(
        "url = {}\ngloboff\nsilent\nshow-error\nproto = \"=https\"\nconnect-timeout = {}\nmax-time = {}\nmax-filesize = {MAX_RESPONSE}\nuser-agent = {}\nwrite-out = \"\\n%{{http_code}}\"\n",
        curl_quote(url),
        CONNECT_TIMEOUT.as_secs(),
        TOTAL_TIMEOUT.as_secs(),
        curl_quote(USER_AGENT),
    );
    for (k, v) in headers {
        conf.push_str(&format!("header = {}\n", curl_quote(&format!("{k}: {v}"))));
    }
    if let Some((content_type, data)) = body {
        let ct = format!("Content-Type: {content_type}");
        conf.push_str(&format!("header = {}\n", curl_quote(&ct)));
        conf.push_str(&format!("data-raw = {}\n", curl_quote(data)));
    }
    let mut child = Command::new(curl)
        .args(["-q", "-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("could not start curl")?;
    let mut stdin = child.stdin.take().context("curl stdin unavailable")?;
    stdin.write_all(conf.as_bytes()).await?;
    drop(stdin);
    let out = child.wait_with_output().await?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("{}", err.trim().trim_start_matches("curl: "));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, status) = text.rsplit_once('\n').context("unexpected curl output")?;
    Ok(HttpResponse {
        status: status.trim().parse().context("unexpected curl status")?,
        body: body.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_parsed_and_unsafe_ones_rejected() {
        let u = parse_url("http://ha.local:8123/api/webhook/x?y=1#frag").unwrap();
        assert_eq!((u.host, u.port, u.path), ("ha.local", 8123, "/api/webhook/x?y=1"));
        let v6 = parse_url("http://[::1]:80").unwrap();
        assert_eq!((v6.host, v6.port, v6.path), ("::1", 80, ""));
        assert_eq!(parse_url("https://example.org").unwrap().port, 443);
        for bad in [
            "ftp://x/",
            "file:///etc/passwd",
            "http://",
            "http://a b/",
            "http://a/\r\nX: y",
            "http://u:p@h/",
            "http://h:99999/",
        ] {
            assert!(parse_url(bad).is_err(), "{bad} must be rejected");
        }
    }

    #[test]
    fn responses_are_parsed_including_chunked_multibyte() {
        let raw = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nö!\r\n1\r\nx\r\n0\r\n\r\n";
        let r = parse_response(raw.as_bytes()).unwrap();
        assert_eq!((r.status, r.body.as_str()), (200, "ö!x"));
        assert!(parse_response(b"garbage").is_err());
    }

    #[test]
    fn curl_config_values_cannot_break_out_of_quotes() {
        assert_eq!(curl_quote("a\"\nurl = \\x"), "\"a\\\"\\nurl = \\\\x\"");
    }
}

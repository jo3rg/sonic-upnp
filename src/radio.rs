use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{Duration, timeout};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RadioStation {
    pub name: String,
    pub url: String,
    pub genre: String,
    pub bitrate: u32,
    pub codec: String,
    pub favicon: String,
}

pub fn parse_user_radio_stations(text: &str) -> Vec<RadioStation> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((url, name)) = line.split_once('|') {
            let u = url.trim();
            let n = name.trim();
            if !u.is_empty() {
                out.push(RadioStation {
                    name: if n.is_empty() { u.to_string() } else { n.to_string() },
                    url: u.to_string(),
                    genre: "Internet Radio".to_string(),
                    bitrate: 128,
                    codec: "MP3".to_string(),
                    favicon: String::new(),
                });
            }
        }
    }
    out
}

#[derive(Deserialize)]
struct RbStation {
    name: Option<String>,
    url_resolved: Option<String>,
    url: Option<String>,
    tags: Option<String>,
    bitrate: Option<u32>,
    codec: Option<String>,
    favicon: Option<String>,
}

/// Lightweight zero-dependency HTTP/1.1 client for Radio-Browser API (all.api.radio-browser.info).
pub async fn fetch_radio_browser_top(country_code: &str, limit: usize) -> Vec<RadioStation> {
    let path = if country_code.trim().is_empty() {
        format!("/json/stations/topvote/{}", limit.clamp(10, 100))
    } else {
        format!(
            "/json/stations/bycountrycodeexact/{}?limit={}&order=votes&reverse=true",
            country_code.trim().to_ascii_uppercase(),
            limit.clamp(10, 100)
        )
    };
    let Ok(body) = http_get_plain("all.api.radio-browser.info", 80, &path).await else {
        return Vec::new();
    };
    let Ok(items) = serde_json::from_str::<Vec<RbStation>>(&body) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|s| {
            let url = s.url_resolved.or(s.url)?;
            if !url.starts_with("http://") && !url.starts_with("https://") {
                return None;
            }
            let name = s.name.unwrap_or_default().trim().to_string();
            if name.is_empty() {
                return None;
            }
            Some(RadioStation {
                name,
                url,
                genre: s.tags.unwrap_or_else(|| "Internet Radio".to_string()),
                bitrate: s.bitrate.unwrap_or(128),
                codec: s.codec.unwrap_or_else(|| "MP3".to_string()),
                favicon: s.favicon.unwrap_or_default(),
            })
        })
        .collect()
}

/// Fetch TuneIn user presets via OPML API (opml.radiotime.com/Browse.ashx?c=presets&username=...).
pub async fn fetch_tunein_presets(username: &str) -> Vec<RadioStation> {
    let u = username.trim();
    if u.is_empty() {
        return Vec::new();
    }
    let encoded: String = u
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '@'))
        .collect();
    if encoded.is_empty() {
        return Vec::new();
    }
    let path = format!("/Browse.ashx?c=presets&username={encoded}");
    let Ok(xml) = http_get_plain("opml.radiotime.com", 80, &path).await else {
        return Vec::new();
    };
    parse_opml_audio_outlines(&xml)
}

pub fn parse_opml_audio_outlines(xml: &str) -> Vec<RadioStation> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(idx) = xml[pos..].find("<outline ") {
        let start = pos + idx;
        let Some(end_rel) = xml[start..].find('>') else {
            break;
        };
        let tag = &xml[start..start + end_rel + 1];
        pos = start + end_rel + 1;

        let typ = attr_val(tag, "type").unwrap_or_default();
        if !typ.eq_ignore_ascii_case("audio") {
            continue;
        }
        let Some(url) = attr_val(tag, "URL").or_else(|| attr_val(tag, "url")) else {
            continue;
        };
        let name = attr_val(tag, "text").unwrap_or_else(|| url.clone());
        let bitrate = attr_val(tag, "bitrate")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(128);
        let favicon = attr_val(tag, "image").unwrap_or_default();
        let genre = attr_val(tag, "subtext").unwrap_or_else(|| "TuneIn".to_string());
        out.push(RadioStation {
            name,
            url,
            genre,
            bitrate,
            codec: "MP3".to_string(),
            favicon,
        });
    }
    out
}

fn attr_val(tag: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=\"");
    let start = tag.find(&needle)? + needle.len();
    let end = tag[start..].find('"')?;
    Some(
        tag[start..start + end]
            .replace("&amp;", "&")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&lt;", "<")
            .replace("&gt;", ">"),
    )
}

async fn http_get_plain(host: &str, port: u16, path: &str) -> anyhow::Result<String> {
    let mut stream = timeout(Duration::from_secs(4), TcpStream::connect((host, port))).await??;
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: SonicUPnP\r\nAccept: */*\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await?;
    let mut raw = Vec::new();
    timeout(Duration::from_secs(5), stream.read_to_end(&mut raw)).await??;
    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Ok(String::new());
    };
    let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
    let body = &raw[split + 4..];
    if head.contains("transfer-encoding: chunked") {
        Ok(decode_chunked(body))
    } else {
        Ok(String::from_utf8_lossy(body).into_owned())
    }
}

/// Works on bytes: chunk sizes count bytes and may split a multi-byte character.
pub(crate) fn decode_chunked(body: &[u8]) -> String {
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(eol) = rest.windows(2).position(|w| w == b"\r\n") {
        let size_line = String::from_utf8_lossy(&rest[..eol]);
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let after = &rest[eol + 2..];
        let Ok(len) = usize::from_str_radix(hex_part, 16) else {
            break;
        };
        if len == 0 || after.len() < len {
            break;
        }
        out.extend_from_slice(&after[..len]);
        rest = after[len..].strip_prefix(b"\r\n").unwrap_or(&after[len..]);
    }
    String::from_utf8_lossy(&out).into_owned()
}

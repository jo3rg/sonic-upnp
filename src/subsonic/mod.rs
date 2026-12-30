//! OpenSubsonic API (`/rest/*`) for phone and desktop players, on top of the same library index,
//! artwork cache and FFmpeg pipeline as the UPnP server.

pub mod catalog;
mod library;
mod response;

use crate::config::{AppConfig, ReplayGainMode, StreamMode, SubsonicConfig, hash_api_key, hex_encode};
use crate::integrations::{handle_playback, md5};
use crate::model::Track;
use crate::playback::{PlaybackEvent, TrackInfo};
use crate::rules::ControlPointPolicy;
use crate::state::AppState;
use crate::stream::{Delivery, deliver};
use crate::transcode::{EffectiveStream, TranscodePlan, find_ffmpeg, plan_transcode};
use crate::upnp::server::client_info;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, RawQuery, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use chrono::Utc;
use library::Library;
use percent_encoding::percent_decode_str;
use rand::Rng;
use rand::rngs::OsRng;
use response::{ApiError, Format, render};
use serde_json::{Value, json};
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/rest/{method}", any(handle))
}

/// Easy to type on a phone: no look-alike characters, about 98 bits of randomness.
pub fn generate_password() -> String {
    const CHARS: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let pick = || CHARS[OsRng.gen_range(0..CHARS.len())] as char;
    (0..4).map(|_| (0..5).map(|_| pick()).collect::<String>()).collect::<Vec<_>>().join("-")
}

/// Query and form parameters; names may repeat.
pub(crate) struct Params(Vec<(String, String)>);

impl Params {
    fn parse(query: &str, form: &str) -> Self {
        let decode = |s: &str| {
            percent_decode_str(&s.replace('+', " ")).decode_utf8_lossy().into_owned()
        };
        let pairs = query.split('&').chain(form.split('&')).filter(|p| !p.is_empty());
        Self(
            pairs
                .map(|p| p.split_once('=').unwrap_or((p, "")))
                .map(|(k, v)| (decode(k), decode(v)))
                .collect(),
        )
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.0.iter().filter(move |(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub fn require(&self, name: &str) -> Result<&str, ApiError> {
        self.get(name).ok_or_else(|| ApiError::missing(name))
    }

    pub fn number<T: std::str::FromStr>(&self, name: &str) -> Option<T> {
        self.get(name)?.trim().parse().ok()
    }
}

fn authenticate(params: &Params, cfg: &SubsonicConfig) -> Result<(), ApiError> {
    // Hashing first makes the comparison independent of how much of a guess is right.
    let is_password = |p: &str| hash_api_key(p) == hash_api_key(&cfg.password);
    let wrong = || ApiError::new(40, "Wrong username or password");
    let (user, token) = (params.get("u"), params.get("t"));
    if cfg.password.is_empty() {
        return Err(wrong());
    }
    if let Some(key) = params.get("apiKey") {
        if user.is_some() || token.is_some() || params.get("p").is_some() {
            return Err(ApiError::new(43, "Multiple conflicting authentication mechanisms provided"));
        }
        return is_password(key).then_some(()).ok_or_else(|| ApiError::new(44, "Invalid API key"));
    }
    let user_ok = user.ok_or_else(|| ApiError::missing("u"))?.eq_ignore_ascii_case(&cfg.username);
    let ok = if let Some(token) = token {
        let salt = params.require("s")?;
        let expected = hex_encode(&md5(format!("{}{salt}", cfg.password).as_bytes()));
        token.eq_ignore_ascii_case(&expected)
    } else {
        let given = params.require("p")?;
        match given.strip_prefix("enc:") {
            Some(hex) => is_password(&decode_hex(hex).ok_or_else(wrong)?),
            None => is_password(given),
        }
    };
    (user_ok && ok).then_some(()).ok_or_else(wrong)
}

fn decode_hex(hex: &str) -> Option<String> {
    let digits: Option<Vec<u8>> = hex.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect();
    let digits = digits.filter(|d| d.len() % 2 == 0)?;
    String::from_utf8(digits.chunks(2).map(|c| c[0] << 4 | c[1]).collect()).ok()
}

async fn handle(
    State(state): State<Arc<AppState>>,
    AxumPath(endpoint): AxumPath<String>,
    RawQuery(query): RawQuery,
    method: Method,
    headers: HeaderMap,
    extensions: Extensions,
    body: Bytes,
) -> Response {
    let mut resp = if method == Method::OPTIONS {
        StatusCode::NO_CONTENT.into_response()
    } else {
        let form = String::from_utf8_lossy(&body);
        let params = Params::parse(query.as_deref().unwrap_or(""), &form);
        let endpoint = endpoint.strip_suffix(".view").unwrap_or(&endpoint);
        dispatch(&state, endpoint, params, &method, &headers, &extensions).await
    };
    // Browser-based players run on another origin. Nothing here relies on cookies, so allowing
    // every origin gives a foreign page no access it would not need the password for.
    let h = resp.headers_mut();
    h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    h.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, HeaderValue::from_static("*"));
    resp
}

async fn dispatch(
    state: &Arc<AppState>,
    endpoint: &str,
    params: Params,
    method: &Method,
    headers: &HeaderMap,
    extensions: &Extensions,
) -> Response {
    let format = match params.get("f") {
        Some("json") => Format::Json,
        _ => Format::Xml,
    };
    let cfg = state.config.read().unwrap().clone();
    if !cfg.subsonic.enabled {
        let off = "Access for music apps is turned off. Turn it on in Sonic UPnP under Integrations.";
        return render(format, Err(ApiError::new(50, off)));
    }
    // The one endpoint apps may call before signing in.
    if endpoint == "getOpenSubsonicExtensions" {
        let ext = |name: &str| json!({ "name": name, "versions": [1] });
        let list = [ext("apiKeyAuthentication"), ext("formPost"), ext("transcodeOffset")];
        return render(format, Ok(json!({ "openSubsonicExtensions": list })));
    }
    if let Err(e) = authenticate(&params, &cfg.subsonic) {
        return render(format, Err(e));
    }
    let (ip, user_agent) = client_info(headers, extensions);
    let client = params.get("c").filter(|c| !c.is_empty()).map_or(user_agent, str::to_string);
    let binary = match endpoint {
        "stream" | "download" => {
            let raw = endpoint == "download";
            stream(state, &cfg, &params, raw, (ip, client), method, headers).await
        }
        "getCoverArt" => cover_art(state, &cfg, params).await,
        "getAvatar" => Err(ApiError::not_found("Avatar")),
        "scrobble" => {
            let done = scrobble(state, &params, (ip, client)).await;
            return render(format, done.map(|()| Value::Null));
        }
        _ => {
            let library = Library::new(state.clone(), cfg);
            let endpoint = endpoint.to_string();
            let result = tokio::task::spawn_blocking(move || library.call(&endpoint, &params)).await;
            let result = result.unwrap_or_else(|e| Err(ApiError::new(0, e.to_string())));
            return render(format, result);
        }
    };
    binary.unwrap_or_else(|e| {
        let status = if e.code == 70 { StatusCode::NOT_FOUND } else { StatusCode::OK };
        let mut resp = render(format, Err(e));
        *resp.status_mut() = status;
        resp
    })
}

fn find_track(state: &AppState, id: &str) -> Result<Track, ApiError> {
    let index = state.index.load();
    let track = id.parse().ok().and_then(|id| index.get_track(id));
    track.cloned().ok_or_else(|| ApiError::not_found("Song"))
}

/// What to send for a stream request, and the MP3 bit rate where that applies.
fn choose_stream(
    track: &Track,
    cfg: &AppConfig,
    format: Option<&str>,
    max_kbps: u32,
    offset: bool,
) -> (EffectiveStream, u32) {
    let source_kbps = match (track.bitrate_kbps, track.duration_ms) {
        (0, ms) if ms > 0 => (track.size.saturating_mul(8) / ms) as u32,
        (kbps, _) => kbps,
    };
    let too_big = max_kbps > 0 && source_kbps > max_kbps;
    let mp3_kbps = if max_kbps > 0 { max_kbps.min(320) } else { cfg.mp3_bitrate_kbps };
    let mode = match format.map(str::to_ascii_lowercase).as_deref() {
        Some("raw") => return (EffectiveStream::Direct, mp3_kbps),
        Some(f) if f == track.format.ext() && !too_big => EffectiveStream::Direct,
        Some("flac") if max_kbps == 0 => EffectiveStream::Flac,
        Some("wav") if max_kbps == 0 => EffectiveStream::Wav,
        Some(f) if !f.is_empty() => EffectiveStream::Mp3,
        _ if too_big => EffectiveStream::Mp3,
        // Formats the owner marked for conversion stay lossless for apps.
        _ => match cfg.stream_formats.get(track.format.ext()) {
            None | Some(StreamMode::AsIs | StreamMode::AsIsSingle) => EffectiveStream::Direct,
            Some(StreamMode::Mp3) => EffectiveStream::Mp3,
            Some(_) => EffectiveStream::Flac,
        },
    };
    let mode = match mode {
        EffectiveStream::Direct if offset && track.format.is_lossless() => EffectiveStream::Flac,
        EffectiveStream::Direct if offset => EffectiveStream::Mp3,
        m => m,
    };
    (mode, mp3_kbps)
}

async fn stream(
    state: &AppState,
    cfg: &AppConfig,
    params: &Params,
    raw: bool,
    (client_ip, user_agent): (String, String),
    method: &Method,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let track = find_track(state, params.require("id")?)?;
    let offset = params.number::<u32>("timeOffset").unwrap_or(0);
    let mut cfg = cfg.clone();
    // Apps apply ReplayGain themselves, and the output caps are meant for UPnP renderers.
    cfg.replaygain_mode = ReplayGainMode::Off;
    (cfg.max_bits, cfg.max_frequency, cfg.max_channels) = (0, 0, 0);
    let mode = if raw || find_ffmpeg(&cfg).is_none() {
        EffectiveStream::Direct
    } else {
        let max_kbps = params.number("maxBitRate").unwrap_or(0);
        let (mode, kbps) =
            choose_stream(&track, &cfg, params.get("format"), max_kbps, offset > 0);
        cfg.mp3_bitrate_kbps = kbps;
        mode
    };
    let plan = TranscodePlan {
        start_secs: offset,
        // Phones cannot do much with the 352.8 kHz PCM that DSD decodes to.
        resample_to: track.format.is_dsd().then_some(if mode == EffectiveStream::Mp3 {
            44_100
        } else {
            176_400
        }),
        ..plan_transcode(&track, &cfg, &ControlPointPolicy::default())
    };
    let delivery = Delivery {
        track: &track,
        mode,
        plan,
        cfg: &cfg,
        client_ip,
        user_agent,
        dlna_features: None,
        self_reporting: true,
    };
    Ok(deliver(state, delivery, method, headers).await)
}

async fn cover_art(
    state: &Arc<AppState>,
    cfg: &AppConfig,
    params: Params,
) -> Result<Response, ApiError> {
    let id = params.require("id")?.to_string();
    let size = params.number("size");
    let library = Library::new(state.clone(), cfg.clone());
    let thumb = cfg.browse_artwork_size;
    let store = state.store.clone();
    // Resizing is CPU work; apps ask for dozens of covers at once.
    let _permit = state.artwork_slots.acquire().await;
    let art = tokio::task::spawn_blocking(move || {
        store.get_artwork_sized(&library.artwork_key(&id)?, size, thumb)
    })
    .await;
    let (bytes, mime) = art.ok().flatten().ok_or_else(|| ApiError::not_found("Cover art"))?;
    let mime = HeaderValue::from_str(&mime).map_err(|e| ApiError::new(0, e.to_string()))?;
    let cache = HeaderValue::from_static("private, max-age=86400");
    Ok(([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, cache)], bytes).into_response())
}

/// Apps report plays themselves. That feeds play counts, webhooks and scrobbling exactly like
/// plays observed on UPnP players.
async fn scrobble(
    state: &Arc<AppState>,
    params: &Params,
    (client_ip, user_agent): (String, String),
) -> Result<(), ApiError> {
    params.require("id")?;
    let submission = params.get("submission") != Some("false");
    let now = Utc::now().timestamp();
    let mut times = params.all("time").map(|t| t.parse::<i64>().map_or(0, |ms| ms / 1000));
    let mut known = false;
    for id in params.all("id") {
        let started_at = times.next().filter(|t| (1..=now).contains(t)).unwrap_or(now);
        let Ok(track) = find_track(state, id) else {
            continue;
        };
        known = true;
        let (client_ip, user_agent) = (client_ip.clone(), user_agent.clone());
        let info = TrackInfo::from(&track);
        let event = if submission {
            let st = state.clone();
            let recorded = tokio::task::spawn_blocking(move || {
                st.record_track_play_at(track.id, &track.path, started_at);
            });
            let _ = recorded.await;
            PlaybackEvent::Listened { client_ip, user_agent, track: info, started_at }
        } else {
            PlaybackEvent::Started { client_ip, user_agent, track: info, started_at }
        };
        handle_playback(state, event).await;
    }
    known.then_some(()).ok_or_else(|| ApiError::not_found("Song"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> SubsonicConfig {
        SubsonicConfig { enabled: true, username: "sonic".into(), password: "sesame".into() }
    }

    fn auth(query: &str) -> Result<(), u32> {
        authenticate(&Params::parse(query, ""), &cfg()).map_err(|e| e.code)
    }

    #[test]
    fn every_sign_in_method_works_and_mistakes_get_the_specified_codes() {
        // Token example from the Subsonic API documentation.
        assert_eq!(auth("u=sonic&t=26719a1196d2a940705a59634eb18eab&s=c19b2d"), Ok(()));
        assert_eq!(auth("u=Sonic&p=sesame"), Ok(()));
        assert_eq!(auth("u=sonic&p=enc:736573616d65"), Ok(()));
        assert_eq!(auth("apiKey=sesame"), Ok(()));
        assert_eq!(auth("u=other&p=sesame"), Err(40));
        assert_eq!(auth("u=sonic&p=wrong"), Err(40));
        assert_eq!(auth("u=sonic&p=enc:zz%C3%A9"), Err(40));
        assert_eq!(auth("u=sonic&t=26719a1196d2a940705a59634eb18eab&s=other"), Err(40));
        assert_eq!(auth("u=sonic"), Err(10));
        assert_eq!(auth(""), Err(10));
        assert_eq!(auth("apiKey=nope"), Err(44));
        assert_eq!(auth("apiKey=sesame&u=sonic"), Err(43));
        let unset = SubsonicConfig { password: String::new(), ..cfg() };
        assert!(authenticate(&Params::parse("u=sonic&p=", ""), &unset).is_err());
        assert!(authenticate(&Params::parse("apiKey=", ""), &unset).is_err());
    }

    #[test]
    fn parameters_decode_and_repeat() {
        let p = Params::parse("query=AC%2FDC+live&id=1&id=2", "id=3&name=B%C3%B6rk");
        assert_eq!(p.get("query"), Some("AC/DC live"));
        assert_eq!(p.all("id").collect::<Vec<_>>(), ["1", "2", "3"]);
        assert_eq!(p.get("name"), Some("Börk"));
    }
}

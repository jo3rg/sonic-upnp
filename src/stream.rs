//! Audio delivery shared by the UPnP and Subsonic front ends: direct files with `Range` support,
//! DoP and live FFmpeg transcodes.

use crate::config::AppConfig;
use crate::model::{AudioFormat, Track};
use crate::playback::{StreamFormat, StreamRequest, TrackInfo};
use crate::state::AppState;
use crate::transcode::{
    EffectiveStream, TranscodePlan, encode_dff_to_dop_wav, encode_dsf_to_dop_wav, find_ffmpeg,
    output_format, source_format, spawn_ffmpeg_transcode,
};
use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use std::path::PathBuf;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};
use tokio::process::ChildStdout;
use tokio_util::io::ReaderStream;
use tracing::warn;

pub struct Delivery<'a> {
    pub track: &'a Track,
    pub mode: EffectiveStream,
    pub plan: TranscodePlan,
    pub cfg: &'a AppConfig,
    pub client_ip: String,
    pub user_agent: String,
    /// `contentFeatures.dlna.org` value for DLNA renderers.
    pub dlna_features: Option<String>,
    pub self_reporting: bool,
}

fn describe_stream(track: &Track, mode: EffectiveStream, plan: &TranscodePlan) -> StreamFormat {
    let processing = match mode {
        EffectiveStream::Direct => "direct",
        EffectiveStream::Dop => "dop",
        _ => "transcode",
    };
    StreamFormat {
        source: source_format(track),
        output: output_format(track, mode, plan),
        processing,
        gain_db: plan.gain_db.filter(|_| processing == "transcode"),
    }
}

pub async fn deliver(
    state: &AppState,
    delivery: Delivery<'_>,
    method: &Method,
    headers: &HeaderMap,
) -> Response {
    let Delivery {
        track,
        mode,
        plan,
        cfg,
        client_ip,
        user_agent,
        dlna_features,
        self_reporting,
    } = delivery;
    let mime = mode.mime_type(track.format, track.sample_rate, track.channels);
    let mut base_headers = HeaderMap::new();
    base_headers.insert(header::CONTENT_TYPE, HeaderValue::from_str(&mime).unwrap());
    if let Some(features) = dlna_features {
        base_headers.insert("transferMode.dlna.org", HeaderValue::from_static("Streaming"));
        base_headers.insert(
            "contentFeatures.dlna.org",
            HeaderValue::from_str(&features).unwrap(),
        );
    }
    let open_stream = |mode, total: Option<u64>, start: u64, len: Option<u64>| {
        state.shared.playback.open(StreamRequest {
            client_ip: client_ip.clone(),
            user_agent: user_agent.clone(),
            track: TrackInfo::from(track),
            format: describe_stream(track, mode, &plan),
            total_bytes: total,
            response_bytes: len,
            range_start: start,
            self_reporting,
        })
    };

    // Native Rust DSD-over-PCM (DoP) mode for both DSF and DFF files
    if mode == EffectiveStream::Dop && track.format.is_dsd() {
        let p = PathBuf::from(&track.path);
        let fmt = track.format;
        let encoded = tokio::task::spawn_blocking(move || {
            if fmt == AudioFormat::Dsf {
                encode_dsf_to_dop_wav(&p)
            } else {
                encode_dff_to_dop_wav(&p)
            }
        })
        .await;
        if let Ok(Ok(bytes)) = encoded {
            let total = bytes.len() as u64;
            let mut resp_headers = base_headers.clone();
            resp_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
            if method == Method::HEAD {
                resp_headers.insert(header::CONTENT_LENGTH, HeaderValue::from(total));
                return (StatusCode::OK, resp_headers, Body::empty()).into_response();
            }
            if let Some((start, end)) = parse_range_header(headers, total) {
                let len = end - start + 1;
                resp_headers.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
                resp_headers.insert(
                    header::CONTENT_RANGE,
                    HeaderValue::from_str(&format!("bytes {start}-{end}/{total}")).unwrap(),
                );
                let guard = open_stream(mode, Some(total), start, Some(len));
                let mut cursor = std::io::Cursor::new(bytes);
                cursor.set_position(start);
                let stream = ReaderStream::with_capacity(guard.wrap(cursor.take(len)), 128 * 1024);
                return (StatusCode::PARTIAL_CONTENT, resp_headers, Body::from_stream(stream))
                    .into_response();
            }
            resp_headers.insert(header::CONTENT_LENGTH, HeaderValue::from(total));
            let guard = open_stream(mode, Some(total), 0, Some(total));
            let stream =
                ReaderStream::with_capacity(guard.wrap(std::io::Cursor::new(bytes)), 128 * 1024);
            return (StatusCode::OK, resp_headers, Body::from_stream(stream)).into_response();
        }
    }

    // FFmpeg on-the-fly transcoding / ReplayGain DSP mode
    if mode != EffectiveStream::Direct {
        if let Some(ffmpeg) = find_ffmpeg(cfg) {
            let resp_headers = base_headers.clone();
            if method == Method::HEAD {
                return (StatusCode::OK, resp_headers, Body::empty()).into_response();
            }
            if let Some((first, rest)) = start_transcode(&ffmpeg, track, mode, cfg, &plan).await {
                let audio = std::io::Cursor::new(first).chain(rest);
                let stream = ReaderStream::with_capacity(
                    open_stream(mode, None, 0, None).wrap(audio),
                    64 * 1024,
                );
                return (StatusCode::OK, resp_headers, Body::from_stream(stream)).into_response();
            }
            warn!("FFmpeg cannot convert {}; sending the original file", track.path);
        }
        // Whatever follows is the file itself, so label it as such.
        let original = HeaderValue::from_static(track.format.mime_type());
        base_headers.insert(header::CONTENT_TYPE, original);
    }

    // Zero-copy direct async file streaming with full HTTP Range support
    let Ok(mut file) = tokio::fs::File::open(&track.path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(meta) = file.metadata().await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let total_len = meta.len();

    let mut resp_headers = base_headers.clone();
    resp_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));

    if method == Method::HEAD {
        resp_headers.insert(header::CONTENT_LENGTH, HeaderValue::from(total_len));
        return (StatusCode::OK, resp_headers, Body::empty()).into_response();
    }

    if let Some((start, end)) = parse_range_header(headers, total_len) {
        let len = end - start + 1;
        if file.seek(SeekFrom::Start(start)).await.is_err() {
            return StatusCode::RANGE_NOT_SATISFIABLE.into_response();
        }
        resp_headers.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
        resp_headers.insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {start}-{end}/{total_len}")).unwrap(),
        );
        let guard = open_stream(EffectiveStream::Direct, Some(total_len), start, Some(len));
        let stream = ReaderStream::with_capacity(guard.wrap(file.take(len)), 128 * 1024);
        return (StatusCode::PARTIAL_CONTENT, resp_headers, Body::from_stream(stream))
            .into_response();
    }

    resp_headers.insert(header::CONTENT_LENGTH, HeaderValue::from(total_len));
    let guard = open_stream(EffectiveStream::Direct, Some(total_len), 0, Some(total_len));
    let stream = ReaderStream::with_capacity(guard.wrap(file), 128 * 1024);
    (StatusCode::OK, resp_headers, Body::from_stream(stream)).into_response()
}

/// Start FFmpeg and wait for its first output. QTS ships builds without AAC, AC3 and DTS decoders;
/// they exit at once, and an empty stream would be useless to the player.
async fn start_transcode(
    ffmpeg: &str,
    track: &Track,
    mode: EffectiveStream,
    cfg: &AppConfig,
    plan: &TranscodePlan,
) -> Option<(Vec<u8>, ChildStdout)> {
    let mut child = spawn_ffmpeg_transcode(ffmpeg, track, mode, cfg, plan).ok()?;
    let mut stdout = child.stdout.take()?;
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    let mut first = vec![0; 16 * 1024];
    let n = stdout.read(&mut first).await.ok().filter(|n| *n > 0)?;
    first.truncate(n);
    Some((first, stdout))
}

fn parse_range_header(headers: &HeaderMap, total: u64) -> Option<(u64, u64)> {
    if total == 0 {
        return None;
    }
    let val = headers.get(header::RANGE)?.to_str().ok()?;
    let spec = val.strip_prefix("bytes=")?;
    let first = spec.split(',').next()?.trim();
    let (s_str, e_str) = first.split_once('-')?;
    if s_str.is_empty() {
        let suffix: u64 = e_str.parse().ok()?;
        let start = total.saturating_sub(suffix);
        return Some((start, total - 1));
    }
    let start: u64 = s_str.parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if e_str.is_empty() {
        total - 1
    } else {
        e_str.parse::<u64>().ok()?.min(total - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

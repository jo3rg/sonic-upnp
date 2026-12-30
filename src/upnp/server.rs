use crate::browse::{browse_object, search_upnp};
use crate::icons::render_category_icon_png;
use crate::model::{AudioFormat, Track};
use crate::playback::{StreamFormat, StreamRequest, TrackInfo};
use crate::rules::{evaluate_cp_overrides, is_control_point_allowed};
use crate::state::AppState;
use crate::transcode::{
    EffectiveStream, TranscodePlan, encode_dff_to_dop_wav, encode_dsf_to_dop_wav, find_ffmpeg,
    output_format,
    plan_transcode, resolve_stream_mode, source_format, spawn_ffmpeg_transcode,
};
use crate::upnp::xml::{
    CONNECTION_MANAGER_SCPD, CONTENT_DIRECTORY_SCPD, SOURCE_PROTOCOL_INFO, device_description_xml,
    extract_xml_tag, render_didl_lite, soap_envelope, soap_fault, xml_escape,
};
use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Path as AxumPath, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};
use tokio_util::io::ReaderStream;
use uuid::Uuid;

const ICON_PNG: &[u8] = include_bytes!("../../assets/icon-120.png");

#[derive(Deserialize)]
pub struct StreamQuery {
    pub stream: Option<String>,
}

#[derive(Deserialize)]
pub struct ArtQuery {
    pub thumb: Option<u8>,
}

pub fn build_upnp_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/DeviceDescription.xml", get(get_device_description))
        .route("/scpd/ContentDirectory.xml", get(get_cd_scpd))
        .route("/scpd/ConnectionManager.xml", get(get_cm_scpd))
        .route("/control/ContentDirectory", post(post_content_directory))
        .route("/control/ConnectionManager", post(post_connection_manager))
        .route("/event/ContentDirectory", any(handle_event_sub))
        .route("/event/ConnectionManager", any(handle_event_sub))
        .route("/content/{id_ext}", get(serve_content).head(serve_content))
        .route("/aa/{hash}", get(serve_artwork).head(serve_artwork))
        .route("/icon-120.png", get(serve_icon))
        .route("/icon/cat/{slug}", get(serve_category_icon))
        .route("/icon/user/{name}", get(serve_user_icon))
        .with_state(state)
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

fn client_info(headers: &HeaderMap, extensions: &Extensions) -> (String, String) {
    let ip = extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(a)| a.ip().to_string())
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    (ip, ua)
}

fn base_url_from_headers(headers: &HeaderMap, state: &AppState) -> String {
    if let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
        if !host.trim().is_empty() {
            return format!("http://{}", host.trim());
        }
    }
    let port = state.config.read().unwrap().upnp_port;
    format!("http://{}:{port}", state.lan_ip)
}

async fn get_device_description(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    extensions: Extensions,
) -> Response {
    let (ip, ua) = client_info(&headers, &extensions);
    state.record_control_point(&ip, &ua);
    let cfg = state.config.read().unwrap().clone();
    if !is_control_point_allowed(&cfg.allowed_control_points, &cfg.blocked_control_points, &ua, &ip) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let base = base_url_from_headers(&headers, &state);
    let body = device_description_xml(&cfg, &base);
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/xml; charset=utf-8")],
        body,
    )
        .into_response()
}

async fn get_cd_scpd() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/xml; charset=utf-8")],
        CONTENT_DIRECTORY_SCPD,
    )
        .into_response()
}

async fn get_cm_scpd() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/xml; charset=utf-8")],
        CONNECTION_MANAGER_SCPD,
    )
        .into_response()
}

async fn serve_icon() -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        ICON_PNG,
    )
        .into_response()
}

async fn serve_category_icon(AxumPath(slug_ext): AxumPath<String>) -> Response {
    let slug = slug_ext.trim_end_matches(".png");
    let png = render_category_icon_png(slug);
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=604800, immutable"),
        ],
        png,
    )
        .into_response()
}

async fn serve_user_icon(
    State(state): State<Arc<AppState>>,
    AxumPath(name_enc): AxumPath<String>,
) -> Response {
    let name = percent_decode_str(&name_enc).decode_utf8_lossy().to_string();
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let path = state.paths.user_images_dir.join(&name);
    let Ok(bytes) = std::fs::read(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = if name.to_ascii_lowercase().ends_with(".png") {
        "image/png"
    } else if name.to_ascii_lowercase().ends_with(".webp") {
        "image/webp"
    } else {
        "image/jpeg"
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        bytes,
    )
        .into_response()
}

async fn handle_event_sub(
    State(state): State<Arc<AppState>>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let mut resp_headers = HeaderMap::new();
    if method.as_str().eq_ignore_ascii_case("SUBSCRIBE") {
        let existing_sid = headers
            .get("SID")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let sid = existing_sid.unwrap_or_else(|| format!("uuid:{}", Uuid::new_v4()));
        if let Some(cb) = headers.get("CALLBACK").and_then(|v| v.to_str().ok()) {
            state.add_gena_subscriber(sid.clone(), cb.to_string());
            let st = state.clone();
            let uid = state.play_counters.system_update_id();
            tokio::spawn(async move {
                st.notify_gena_subscribers(uid).await;
            });
        }
        resp_headers.insert("SID", HeaderValue::from_str(&sid).unwrap());
        resp_headers.insert("TIMEOUT", HeaderValue::from_static("Second-1800"));
        resp_headers.insert(
            header::SERVER,
            HeaderValue::from_static("SonicUPnP/0.4 UPnP/1.0"),
        );
    } else if method.as_str().eq_ignore_ascii_case("UNSUBSCRIBE") {
        if let Some(sid) = headers.get("SID").and_then(|v| v.to_str().ok()) {
            state.remove_gena_subscriber(sid);
        }
    }
    (StatusCode::OK, resp_headers, "").into_response()
}

async fn post_content_directory(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    extensions: Extensions,
    body: String,
) -> Response {
    let (ip, ua) = client_info(&headers, &extensions);
    state.record_control_point(&ip, &ua);

    let cfg = state.config.read().unwrap().clone();
    if !is_control_point_allowed(&cfg.allowed_control_points, &cfg.blocked_control_points, &ua, &ip) {
        return (
            StatusCode::FORBIDDEN,
            [(header::CONTENT_TYPE, "text/xml; charset=utf-8")],
            soap_fault(401, "Control point blocked"),
        )
            .into_response();
    }
    let cp_policy = evaluate_cp_overrides(&cfg.control_point_overrides, &ua, &ip);

    let soap_action = headers
        .get("SOAPACTION")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim_matches('"');
    let action = soap_action.rsplit('#').next().unwrap_or("").trim();

    let service = "urn:schemas-upnp-org:service:ContentDirectory:1";
    let update_id = state.play_counters.system_update_id();

    let xml_resp = match action {
        "GetSearchCapabilities" => soap_envelope(
            service,
            "GetSearchCapabilities",
            "<SearchCaps>dc:title,dc:creator,upnp:artist,upnp:albumArtist,upnp:album,upnp:genre,upnp:composer,upnp:class</SearchCaps>",
        ),
        "GetSortCapabilities" => soap_envelope(
            service,
            "GetSortCapabilities",
            "<SortCaps>dc:title,upnp:artist,upnp:album,upnp:originalTrackNumber,dc:date</SortCaps>",
        ),
        "GetSystemUpdateID" => soap_envelope(
            service,
            "GetSystemUpdateID",
            &format!("<Id>{update_id}</Id>"),
        ),
        "Browse" => {
            let object_id = extract_xml_tag(&body, "ObjectID").unwrap_or_else(|| "0".to_string());
            let browse_flag = extract_xml_tag(&body, "BrowseFlag")
                .unwrap_or_else(|| "BrowseDirectChildren".to_string());
            let start_idx: usize = extract_xml_tag(&body, "StartingIndex")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let req_cnt: usize = extract_xml_tag(&body, "RequestedCount")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let sort_criteria = extract_xml_tag(&body, "SortCriteria").unwrap_or_default();

            let tree = state.browse_tree.read().unwrap().clone();
            let radio_cache = state.radio_browser_cache.read().unwrap().clone();
            let tunein_cache = state.tunein_cache.read().unwrap().clone();
            let index = state.index.load();
            let res = browse_object(
                &object_id,
                browse_flag.eq_ignore_ascii_case("BrowseMetadata"),
                start_idx,
                req_cnt,
                &sort_criteria,
                &tree,
                &index,
                &state.play_counters,
                &cfg,
                &cp_policy,
                &radio_cache,
                &tunein_cache,
                Some(&state.paths.user_images_dir),
            );
            let base = base_url_from_headers(&headers, &state);
            let didl = render_didl_lite(&res.entries, &base, &cfg, &cp_policy);
            soap_envelope(
                service,
                "Browse",
                &format!(
                    "<Result>{}</Result><NumberReturned>{}</NumberReturned><TotalMatches>{}</TotalMatches><UpdateID>{update_id}</UpdateID>",
                    xml_escape(&didl),
                    res.entries.len(),
                    res.total_matches
                ),
            )
        }
        "Search" => {
            let criteria =
                extract_xml_tag(&body, "SearchCriteria").unwrap_or_else(|| "*".to_string());
            let start_idx: usize = extract_xml_tag(&body, "StartingIndex")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let req_cnt: usize = extract_xml_tag(&body, "RequestedCount")
                .and_then(|s| s.parse().ok())
                .unwrap_or(200);
            let sort_criteria = extract_xml_tag(&body, "SortCriteria").unwrap_or_default();
            let index = state.index.load();
            let res = search_upnp(
                &criteria,
                &sort_criteria,
                start_idx,
                req_cnt,
                &index,
                &cfg,
                &cp_policy,
                Some(&state.paths.user_images_dir),
            );
            let base = base_url_from_headers(&headers, &state);
            let didl = render_didl_lite(&res.entries, &base, &cfg, &cp_policy);
            soap_envelope(
                service,
                "Search",
                &format!(
                    "<Result>{}</Result><NumberReturned>{}</NumberReturned><TotalMatches>{}</TotalMatches><UpdateID>{update_id}</UpdateID>",
                    xml_escape(&didl),
                    res.entries.len(),
                    res.total_matches
                ),
            )
        }
        _ => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(header::CONTENT_TYPE, "text/xml; charset=utf-8")],
                soap_fault(401, "Invalid Action"),
            )
                .into_response();
        }
    };

    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/xml; charset=utf-8"),
            (header::HeaderName::from_static("ext"), ""),
        ],
        xml_resp,
    )
        .into_response()
}

async fn post_connection_manager(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    extensions: Extensions,
) -> Response {
    let (ip, ua) = client_info(&headers, &extensions);
    state.record_control_point(&ip, &ua);

    let soap_action = headers
        .get("SOAPACTION")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim_matches('"');
    let action = soap_action.rsplit('#').next().unwrap_or("").trim();
    let service = "urn:schemas-upnp-org:service:ConnectionManager:1";

    let xml_resp = match action {
        "GetProtocolInfo" => soap_envelope(
            service,
            "GetProtocolInfo",
            &format!("<Source>{}</Source><Sink></Sink>", xml_escape(SOURCE_PROTOCOL_INFO)),
        ),
        "GetCurrentConnectionIDs" => {
            soap_envelope(service, "GetCurrentConnectionIDs", "<ConnectionIDs>0</ConnectionIDs>")
        }
        "GetCurrentConnectionInfo" => soap_envelope(
            service,
            "GetCurrentConnectionInfo",
            "<RcsID>-1</RcsID><AVTransportID>-1</AVTransportID><ProtocolInfo></ProtocolInfo><PeerConnectionManager></PeerConnectionManager><PeerConnectionID>-1</PeerConnectionID><Direction>Output</Direction><Status>OK</Status>",
        ),
        _ => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(header::CONTENT_TYPE, "text/xml; charset=utf-8")],
                soap_fault(401, "Invalid Action"),
            )
                .into_response();
        }
    };

    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/xml; charset=utf-8")],
        xml_resp,
    )
        .into_response()
}

async fn serve_content(
    State(state): State<Arc<AppState>>,
    AxumPath(id_ext): AxumPath<String>,
    Query(query): Query<StreamQuery>,
    method: Method,
    headers: HeaderMap,
    extensions: Extensions,
) -> Response {
    let (ip, ua) = client_info(&headers, &extensions);
    state.record_control_point(&ip, &ua);

    let cfg = state.config.read().unwrap().clone();
    if !is_control_point_allowed(&cfg.allowed_control_points, &cfg.blocked_control_points, &ua, &ip) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let cp_policy = evaluate_cp_overrides(&cfg.control_point_overrides, &ua, &ip);

    let id_part = id_ext.split('.').next().unwrap_or("");
    let Ok(track_id) = id_part.parse::<u64>() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let track = {
        let idx = state.index.load();
        match idx.get_track(track_id) {
            Some(t) => t.clone(),
            None => return StatusCode::NOT_FOUND.into_response(),
        }
    };

    let explicit = EffectiveStream::from_query(query.stream.as_deref());
    let mode = resolve_stream_mode(&track, &cfg, &cp_policy, explicit);
    let mime = mode.mime_type(track.format, track.sample_rate, track.channels);
    let dlna_features = mode
        .protocol_info(track.format, track.sample_rate, track.channels)
        .rsplit(':')
        .next()
        .unwrap_or("DLNA.ORG_OP=01;DLNA.ORG_CI=0")
        .to_string();

    if method == Method::GET {
        let range_start_zero = headers
            .get(header::RANGE)
            .and_then(|v| v.to_str().ok())
            .map(|r| r.starts_with("bytes=0-"))
            .unwrap_or(true);
        if range_start_zero {
            let st = state.clone();
            let path = track.path.clone();
            tokio::task::spawn_blocking(move || st.record_track_play(track_id, &path));
        }
    }

    let plan = plan_transcode(&track, &cfg, &cp_policy);
    let open_stream = |mode, total: Option<u64>, start: u64, len: Option<u64>| {
        state.shared.playback.open(StreamRequest {
            client_ip: ip.clone(),
            user_agent: ua.clone(),
            track: TrackInfo::from(&track),
            format: describe_stream(&track, mode, &plan),
            total_bytes: total,
            response_bytes: len,
            range_start: start,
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
            let mut resp_headers = HeaderMap::new();
            resp_headers.insert(header::CONTENT_TYPE, HeaderValue::from_str(&mime).unwrap());
            resp_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
            resp_headers.insert("transferMode.dlna.org", HeaderValue::from_static("Streaming"));
            resp_headers.insert(
                "contentFeatures.dlna.org",
                HeaderValue::from_str(&dlna_features).unwrap(),
            );
            if method == Method::HEAD {
                resp_headers.insert(header::CONTENT_LENGTH, HeaderValue::from(total));
                return (StatusCode::OK, resp_headers, Body::empty()).into_response();
            }
            if let Some((start, end)) = parse_range_header(&headers, total) {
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
        if let Some(ffmpeg) = find_ffmpeg(&cfg) {
            let mut resp_headers = HeaderMap::new();
            resp_headers.insert(header::CONTENT_TYPE, HeaderValue::from_str(&mime).unwrap());
            resp_headers.insert("transferMode.dlna.org", HeaderValue::from_static("Streaming"));
            resp_headers.insert(
                "contentFeatures.dlna.org",
                HeaderValue::from_str(&dlna_features).unwrap(),
            );
            if method == Method::HEAD {
                return (StatusCode::OK, resp_headers, Body::empty()).into_response();
            }
            if let Ok(mut child) = spawn_ffmpeg_transcode(&ffmpeg, &track, mode, &cfg, &plan) {
                if let Some(stdout) = child.stdout.take() {
                    tokio::spawn(async move {
                        let _ = child.wait().await;
                    });
                    let stream = ReaderStream::with_capacity(
                        open_stream(mode, None, 0, None).wrap(stdout),
                        64 * 1024,
                    );
                    return (StatusCode::OK, resp_headers, Body::from_stream(stream)).into_response();
                }
            }
        }
    }

    // Zero-copy direct async file streaming with full HTTP Range support
    let Ok(mut file) = tokio::fs::File::open(&track.path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(meta) = file.metadata().await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let total_len = meta.len();

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(header::CONTENT_TYPE, HeaderValue::from_str(&mime).unwrap());
    resp_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    resp_headers.insert("transferMode.dlna.org", HeaderValue::from_static("Streaming"));
    resp_headers.insert(
        "contentFeatures.dlna.org",
        HeaderValue::from_str(&dlna_features).unwrap(),
    );

    if method == Method::HEAD {
        resp_headers.insert(header::CONTENT_LENGTH, HeaderValue::from(total_len));
        return (StatusCode::OK, resp_headers, Body::empty()).into_response();
    }

    if let Some((start, end)) = parse_range_header(&headers, total_len) {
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

async fn serve_artwork(
    State(state): State<Arc<AppState>>,
    AxumPath(hash): AxumPath<String>,
    Query(q): Query<ArtQuery>,
    method: Method,
) -> Response {
    let want_thumb = q.thumb.unwrap_or(0) != 0;
    let art = if want_thumb {
        state.store.get_artwork_thumb(&hash)
    } else {
        state.store.get_artwork(&hash)
    };
    let Some((bytes, mime)) = art else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_str(&mime).unwrap());
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=604800, immutable"),
    );
    headers.insert(
        header::ETAG,
        HeaderValue::from_str(&format!("\"{hash}-{want_thumb}\"")).unwrap(),
    );
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(bytes.len() as u64));
    if method == Method::HEAD {
        return (StatusCode::OK, headers, Body::empty()).into_response();
    }
    (StatusCode::OK, headers, Body::from(bytes)).into_response()
}

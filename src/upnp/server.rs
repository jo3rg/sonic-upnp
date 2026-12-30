use crate::browse::{browse_object, search_upnp};
use crate::icons::render_category_icon_png;
use crate::rules::{evaluate_cp_overrides, is_control_point_allowed};
use crate::state::AppState;
use crate::stream::{Delivery, deliver};
use crate::transcode::{EffectiveStream, plan_transcode, resolve_stream_mode};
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
use std::sync::Arc;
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

pub(crate) fn client_info(headers: &HeaderMap, extensions: &Extensions) -> (String, String) {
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
            HeaderValue::from_static(concat!("SonicUPnP/", env!("CARGO_PKG_VERSION"), " UPnP/1.0")),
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
    let delivery = Delivery {
        track: &track,
        mode,
        plan,
        cfg: &cfg,
        client_ip: ip,
        user_agent: ua,
        dlna_features: Some(dlna_features),
        self_reporting: false,
    };
    deliver(&state, delivery, &method, &headers).await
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

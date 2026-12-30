use crate::browse::{parse_browse_tree, serialize_browse_tree};
use crate::config::{AppConfig, BROWSE_OPTIONS, DEFAULT_CONTROL_POINT_OVERRIDES, SubInstanceConfig, hash_api_key, hash_pin};
use crate::model::{BrowseTreeNode, ControlPointRecord, LibraryStats, ScanStatus};
use crate::state::AppState;
use crate::transcode::find_ffmpeg;
use axum::Router;
use axum::extract::{Multipart, Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::Json;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use uuid::Uuid;

const INDEX_HTML: &str = include_str!("../../web/index.html");
const APP_CSS: &str = include_str!("../../web/app.css");
const APP_JS: &str = include_str!("../../web/app.js");
const FAVICON_SVG: &str = include_str!("../../assets/favicon.svg");
const FAVICON_ICO: &[u8] = include_bytes!("../../assets/favicon.ico");
const BRAND_ICON_SVG: &str = include_str!("../../assets/brand/sonic-upnp-app-icon.svg");

pub fn build_web_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(serve_index))
        .route("/app.css", get(serve_css))
        .route("/app.js", get(serve_js))
        .route("/favicon.svg", get(serve_favicon_svg))
        .route("/favicon.ico", get(serve_favicon_ico))
        .route("/brand-icon.svg", get(serve_brand_icon_svg))
        .route("/api/auth/status", get(auth_status))
        .route("/api/auth/login", post(auth_login))
        .route("/api/auth/pin", post(auth_set_pin))
        .route("/api/status", get(api_status))
        .route("/api/config", get(api_get_config).post(api_save_config))
        .route("/api/rescan", post(api_rescan))
        .route("/api/rescan-full", post(api_rescan_full))
        .route("/api/browsetree", get(api_get_browsetree).post(api_save_browsetree))
        .route("/api/browsetree/defaults", post(api_reset_browsetree))
        .route("/api/fs/list", get(api_fs_list))
        .route("/api/control-points/clear", post(api_clear_control_points))
        .route("/api/overrides/defaults", post(api_reset_overrides))
        .route("/api/errors", get(api_get_errors).delete(api_clear_errors))
        .route("/api/radio/refresh", post(api_refresh_radio))
        .route("/api/images", get(api_list_images).post(api_upload_image))
        .route("/api/images/{name}", get(api_get_image).delete(api_delete_image))
        .route("/api/instances", post(api_add_instance))
        .route("/api/instances/{id}", put(api_update_instance).delete(api_delete_instance))
        .route("/api/backup/export", get(api_export_backup))
        .route("/api/backup/import", post(api_import_backup))
        .merge(super::integrations::routes())
        .merge(crate::subsonic::routes())
        .with_state(state)
}

/// Browser session: PIN cookie, or no PIN configured.
pub(super) fn check_pin(state: &AppState, headers: &HeaderMap) -> bool {
    let cfg = state.config.read().unwrap();
    let Some(expected) = cfg.pin_hash.as_deref() else {
        return true;
    };
    let cookie = headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    for part in cookie.split(';') {
        if let Some((k, v)) = part.trim().split_once('=') {
            if k == "sonic_upnp_pin" && v == expected {
                return true;
            }
        }
    }
    false
}

/// Browser session or API key (`Authorization: Bearer <key>` / `X-API-Key: <key>`).
pub(super) fn authorized(state: &AppState, headers: &HeaderMap) -> bool {
    check_pin(state, headers) || has_api_key(state, headers)
}

fn has_api_key(state: &AppState, headers: &HeaderMap) -> bool {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, key)| key);
    let Some(key) = bearer.or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok())) else {
        return false;
    };
    let hash = hash_api_key(key.trim());
    state.config.read().unwrap().api_keys.iter().any(|k| k.hash == hash)
}

pub(super) fn error(status: StatusCode, message: impl ToString) -> Response {
    (status, Json(serde_json::json!({ "error": message.to_string() }))).into_response()
}

/// API keys must not be able to mint further keys or replace the PIN.
pub(super) fn forbidden_for_keys(state: &AppState, headers: &HeaderMap) -> Response {
    if has_api_key(state, headers) {
        error(StatusCode::FORBIDDEN, "Sign in with the PIN to manage the PIN, API keys or app passwords")
    } else {
        unauthorized()
    }
}

pub(super) fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({ "error": "PIN or API key required" })),
    )
        .into_response()
}

async fn serve_index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn serve_css() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        APP_CSS,
    )
        .into_response()
}

async fn serve_js() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
        APP_JS,
    )
        .into_response()
}

async fn serve_favicon_svg() -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        FAVICON_SVG,
    )
        .into_response()
}

async fn serve_favicon_ico() -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "image/x-icon"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        FAVICON_ICO,
    )
        .into_response()
}

async fn serve_brand_icon_svg() -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        BRAND_ICON_SVG,
    )
        .into_response()
}

async fn auth_status(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let pin_enabled = state.config.read().unwrap().pin_hash.is_some();
    let authenticated = authorized(&state, &headers);
    Json(serde_json::json!({
        "pin_enabled": pin_enabled,
        "authenticated": authenticated
    }))
    .into_response()
}

#[derive(Deserialize)]
struct PinLoginReq {
    pin: String,
}

async fn auth_login(
    State(state): State<Arc<AppState>>,
    Json(req): Json<PinLoginReq>,
) -> Response {
    let expected = state.config.read().unwrap().pin_hash.clone();
    let Some(exp) = expected else {
        return Json(serde_json::json!({ "ok": true })).into_response();
    };
    let got = hash_pin(&req.pin);
    if got != exp {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "Incorrect PIN code" })),
        )
            .into_response();
    }
    let mut headers = HeaderMap::new();
    headers.insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&format!(
            "sonic_upnp_pin={exp}; Path=/; HttpOnly; SameSite=Lax; Max-Age=2592000"
        ))
        .unwrap(),
    );
    (StatusCode::OK, headers, Json(serde_json::json!({ "ok": true }))).into_response()
}

#[derive(Deserialize)]
struct SetPinReq {
    current_pin: String,
    new_pin: String,
}

async fn auth_set_pin(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<SetPinReq>,
) -> Response {
    if !check_pin(&state, &headers) {
        return forbidden_for_keys(&state, &headers);
    }
    let mut cfg = state.config.write().unwrap();
    if let Some(ref existing) = cfg.pin_hash {
        if hash_pin(&req.current_pin) != *existing {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": "Current PIN does not match" })),
            )
                .into_response();
        }
    }
    if req.new_pin.trim().is_empty() {
        cfg.pin_hash = None;
    } else {
        cfg.pin_hash = Some(hash_pin(req.new_pin.trim()));
    }
    let saved = cfg.clone();
    drop(cfg);
    if let Err(e) = state.paths.save_config(&saved) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response();
    }
    let mut resp_headers = HeaderMap::new();
    if let Some(ref h) = saved.pin_hash {
        resp_headers.insert(
            header::SET_COOKIE,
            HeaderValue::from_str(&format!(
                "sonic_upnp_pin={h}; Path=/; HttpOnly; SameSite=Lax; Max-Age=2592000"
            ))
            .unwrap(),
        );
    }
    (
        StatusCode::OK,
        resp_headers,
        Json(serde_json::json!({ "ok": true, "pin_enabled": saved.pin_hash.is_some() })),
    )
        .into_response()
}

#[derive(Serialize)]
struct StatusResponse {
    version: &'static str,
    friendly_name: String,
    udn: String,
    lan_ip: String,
    upnp_port: u16,
    web_port: u16,
    device_description_url: String,
    started_at: String,
    ffmpeg_detected: Option<String>,
    stats: LibraryStats,
    scan: ScanStatus,
    indexing_error_count: usize,
    radio_browser_count: usize,
    tunein_count: usize,
    control_points: Vec<ControlPointRecord>,
    sub_instances_count: usize,
}

async fn api_status(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let cfg = state.config.read().unwrap().clone();
    let idx = state.index.load();
    let scan = state.scan_status.lock().unwrap().clone();
    let err_cnt = state.indexing_errors.read().unwrap().len();
    let rb_cnt = state.radio_browser_cache.read().unwrap().len();
    let ti_cnt = state.tunein_cache.read().unwrap().len();
    let mut cps: Vec<ControlPointRecord> = state
        .control_points
        .read()
        .unwrap()
        .values()
        .cloned()
        .collect();
    cps.sort_by(|a, b| b.last_seen.cmp(&a.last_seen));

    let resp = StatusResponse {
        version: env!("CARGO_PKG_VERSION"),
        friendly_name: cfg.friendly_name.clone(),
        udn: cfg.udn.clone(),
        lan_ip: state.lan_ip.clone(),
        upnp_port: cfg.upnp_port,
        web_port: cfg.web_port,
        device_description_url: format!(
            "http://{}:{}/DeviceDescription.xml",
            state.lan_ip, cfg.upnp_port
        ),
        started_at: state.started_at.clone(),
        ffmpeg_detected: find_ffmpeg(&cfg),
        stats: idx.stats.clone(),
        scan,
        indexing_error_count: err_cnt,
        radio_browser_count: rb_cnt,
        tunein_count: ti_cnt,
        control_points: cps,
        sub_instances_count: cfg.sub_instances.len(),
    };
    Json(resp).into_response()
}

async fn api_get_config(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let mut cfg = state.config.read().unwrap().clone();
    cfg.redact();
    Json(cfg).into_response()
}

async fn api_save_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(mut incoming): Json<AppConfig>,
) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let (rescan_needed, watch_changed) = {
        let cur = state.config.read().unwrap();
        let w_changed = cur.media_folders != incoming.media_folders
            || cur.playlist_folders != incoming.playlist_folders
            || cur.watch_folders != incoming.watch_folders;
        let changed = w_changed
            || cur.playlist_path_remaps != incoming.playlist_path_remaps
            || cur.the_handling != incoming.the_handling
            || cur.sort_ignore_articles != incoming.sort_ignore_articles
            || cur.multi_disc_handling != incoming.multi_disc_handling
            || cur.fill_missing_album_artist != incoming.fill_missing_album_artist
            || cur.fill_missing_artist != incoming.fill_missing_artist
            || cur.album_defined_by_folder != incoming.album_defined_by_folder
            || cur.combine_similar_artists != incoming.combine_similar_artists
            || cur.tpe2_as_orchestra != incoming.tpe2_as_orchestra
            || cur.database_fields != incoming.database_fields
            || cur.include_formats != incoming.include_formats
            || cur.exclusions != incoming.exclusions
            || cur.tag_renames != incoming.tag_renames;
        (changed, w_changed)
    };
    if incoming.udn.trim().is_empty() {
        incoming.udn = format!("uuid:{}", Uuid::new_v4());
    }
    let saved = state.update_config(|cfg| {
        incoming.adopt_secrets(cfg);
        *cfg = incoming;
    });
    if let Err(e) = saved {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e);
    }

    if watch_changed {
        let next = state.watch_reload_tx.borrow().wrapping_add(1);
        let _ = state.watch_reload_tx.send(next);
    }

    if rescan_needed {
        let st = state.clone();
        tokio::spawn(async move {
            let _ = st.trigger_scan(false).await;
        });
    }

    Json(serde_json::json!({ "ok": true, "rescan_triggered": rescan_needed })).into_response()
}

async fn api_rescan(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let st = state.clone();
    tokio::spawn(async move {
        let _ = st.trigger_scan(false).await;
    });
    Json(serde_json::json!({ "ok": true, "mode": "incremental" })).into_response()
}

async fn api_rescan_full(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let st = state.clone();
    tokio::spawn(async move {
        let _ = st.trigger_scan(true).await;
    });
    Json(serde_json::json!({ "ok": true, "mode": "full" })).into_response()
}

#[derive(Serialize)]
struct BrowseTreeResp {
    nodes: Vec<BrowseTreeNode>,
    raw: String,
    options: Vec<String>,
}

fn browse_options_for(state: &AppState) -> Vec<String> {
    let mut opts: Vec<String> = BROWSE_OPTIONS.iter().map(|s| (*s).to_string()).collect();
    let custom = state.config.read().unwrap().custom_database_field_list();
    for f in custom {
        if !opts.iter().any(|o| o.eq_ignore_ascii_case(&f)) {
            opts.push(f);
        }
    }
    opts
}

async fn api_get_browsetree(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let nodes = state.browse_tree.read().unwrap().clone();
    let raw = state.browse_tree_raw.read().unwrap().clone();
    Json(BrowseTreeResp {
        nodes,
        raw,
        options: browse_options_for(&state),
    })
    .into_response()
}

#[derive(Deserialize)]
struct SaveBrowseTreeReq {
    nodes: Option<Vec<BrowseTreeNode>>,
    raw: Option<String>,
}

async fn api_save_browsetree(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<SaveBrowseTreeReq>,
) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let text = if let Some(nodes) = req.nodes {
        serialize_browse_tree(&nodes)
    } else if let Some(raw) = req.raw {
        raw
    } else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "Provide nodes or raw text" })),
        )
            .into_response();
    };
    if let Err(e) = state.update_browse_tree_text(&text) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response();
    }
    let nodes = state.browse_tree.read().unwrap().clone();
    let raw = state.browse_tree_raw.read().unwrap().clone();
    Json(BrowseTreeResp {
        nodes,
        raw,
        options: browse_options_for(&state),
    })
    .into_response()
}

async fn api_reset_browsetree(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    match state.reset_browse_tree_defaults() {
        Ok(raw) => {
            let nodes = parse_browse_tree(&raw);
            Json(BrowseTreeResp {
                nodes,
                raw,
                options: browse_options_for(&state),
            })
            .into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct FsListQuery {
    path: Option<String>,
}

#[derive(Serialize)]
struct FsEntry {
    name: String,
    path: String,
}

async fn api_fs_list(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<FsListQuery>,
) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let cur = q
        .path
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| {
            if Path::new("/share").is_dir() {
                "/share".to_string()
            } else {
                "/".to_string()
            }
        });
    let path = Path::new(&cur);
    let parent = path
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .filter(|s| !s.is_empty());

    let mut dirs = Vec::new();
    let mut file_count = 0usize;
    match fs::read_dir(path) {
        Ok(rd) => {
            for entry in rd.flatten() {
                if let Ok(ft) = entry.file_type() {
                    if ft.is_dir() || ft.is_symlink() {
                        let p = entry.path();
                        if p.is_dir() {
                            let name = entry.file_name().to_string_lossy().to_string();
                            if !name.starts_with('.') {
                                dirs.push(FsEntry {
                                    name,
                                    path: p.to_string_lossy().to_string(),
                                });
                            }
                        }
                    } else if ft.is_file() {
                        file_count += 1;
                    }
                }
            }
            dirs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            Json(serde_json::json!({
                "path": cur,
                "parent": parent,
                "dirs": dirs,
                "file_count": file_count
            }))
            .into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "path": cur,
                "parent": parent,
                "dirs": [],
                "error": format!("Cannot list directory: {e}")
            })),
        )
            .into_response(),
    }
}

async fn api_clear_control_points(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    state.control_points.write().unwrap().clear();
    Json(serde_json::json!({ "ok": true })).into_response()
}

async fn api_reset_overrides(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let saved = {
        let mut cfg = state.config.write().unwrap();
        cfg.control_point_overrides = DEFAULT_CONTROL_POINT_OVERRIDES.to_string();
        cfg.clone()
    };
    let _ = state.paths.save_config(&saved);
    Json(serde_json::json!({ "overrides": DEFAULT_CONTROL_POINT_OVERRIDES })).into_response()
}

async fn api_get_errors(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let errs = state.indexing_errors.read().unwrap().clone();
    Json(serde_json::json!({ "errors": errs })).into_response()
}

async fn api_clear_errors(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    state.indexing_errors.write().unwrap().clear();
    Json(serde_json::json!({ "ok": true })).into_response()
}

async fn api_refresh_radio(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    state.refresh_radio_browser().await;
    let cnt = state.radio_browser_cache.read().unwrap().len();
    let ti = state.tunein_cache.read().unwrap().len();
    Json(serde_json::json!({ "ok": true, "stations": cnt, "tunein": ti })).into_response()
}

async fn api_list_images(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let mut names = Vec::new();
    if let Ok(rd) = fs::read_dir(&state.paths.user_images_dir) {
        for e in rd.flatten() {
            if e.path().is_file() {
                if let Some(n) = e.file_name().to_str() {
                    names.push(n.to_string());
                }
            }
        }
    }
    names.sort();
    Json(serde_json::json!({ "images": names })).into_response()
}

async fn api_upload_image(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let mut saved_names = Vec::new();
    while let Ok(Some(field)) = multipart.next_field().await {
        let Some(fname) = field.file_name().map(String::from) else {
            continue;
        };
        let safe: String = fname
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' '))
            .collect();
        if safe.is_empty() || safe.contains("..") {
            continue;
        }
        if let Ok(data) = field.bytes().await {
            if data.len() <= 10 * 1024 * 1024 {
                let target = state.paths.user_images_dir.join(&safe);
                if fs::write(&target, &data).is_ok() {
                    saved_names.push(safe);
                }
            }
        }
    }
    Json(serde_json::json!({ "ok": true, "saved": saved_names })).into_response()
}

async fn api_get_image(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let path = state.paths.user_images_dir.join(&name);
    let Ok(bytes) = fs::read(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = if name.to_ascii_lowercase().ends_with(".png") {
        "image/png"
    } else if name.to_ascii_lowercase().ends_with(".webp") {
        "image/webp"
    } else {
        "image/jpeg"
    };
    (StatusCode::OK, [(header::CONTENT_TYPE, mime)], bytes).into_response()
}

async fn api_delete_image(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(name): AxumPath<String>,
) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let path = state.paths.user_images_dir.join(&name);
    let _ = fs::remove_file(path);
    Json(serde_json::json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
struct NewInstanceReq {
    name: String,
    upnp_port: Option<u16>,
    media_folders: Option<Vec<String>>,
    exclusions: Option<String>,
    browse_tree: Option<String>,
}

async fn api_add_instance(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<NewInstanceReq>,
) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let saved = {
        let mut cfg = state.config.write().unwrap();
        let next_id = cfg
            .sub_instances
            .iter()
            .map(|i| i.id)
            .max()
            .unwrap_or(0)
            + 1;
        let port = req.upnp_port.unwrap_or(cfg.upnp_port + next_id as u16);
        let default_folders = cfg.media_folders.clone();
        cfg.sub_instances.push(SubInstanceConfig {
            id: next_id,
            name: req.name.trim().to_string(),
            enabled: true,
            udn: format!("uuid:{}", Uuid::new_v4()),
            upnp_port: port,
            media_folders: req.media_folders.unwrap_or(default_folders),
            exclusions: req.exclusions.unwrap_or_default(),
            browse_tree: req.browse_tree,
        });
        cfg.clone()
    };
    let _ = state.paths.save_config(&saved);
    Json(serde_json::json!({ "ok": true, "instances": saved.sub_instances })).into_response()
}

#[derive(Deserialize)]
struct UpdateInstanceReq {
    name: Option<String>,
    enabled: Option<bool>,
    upnp_port: Option<u16>,
    media_folders: Option<Vec<String>>,
    exclusions: Option<String>,
    browse_tree: Option<String>,
}

async fn api_update_instance(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<u32>,
    Json(req): Json<UpdateInstanceReq>,
) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let saved = {
        let mut cfg = state.config.write().unwrap();
        if let Some(inst) = cfg.sub_instances.iter_mut().find(|i| i.id == id) {
            if let Some(n) = req.name {
                inst.name = n.trim().to_string();
            }
            if let Some(e) = req.enabled {
                inst.enabled = e;
            }
            if let Some(p) = req.upnp_port {
                inst.upnp_port = p;
            }
            if let Some(mf) = req.media_folders {
                inst.media_folders = mf;
            }
            if let Some(ex) = req.exclusions {
                inst.exclusions = ex;
            }
            if let Some(bt) = req.browse_tree {
                inst.browse_tree = if bt.trim().is_empty() { None } else { Some(bt) };
            }
        }
        cfg.clone()
    };
    let _ = state.paths.save_config(&saved);
    Json(serde_json::json!({ "ok": true, "instances": saved.sub_instances })).into_response()
}

async fn api_delete_instance(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<u32>,
) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let saved = {
        let mut cfg = state.config.write().unwrap();
        cfg.sub_instances.retain(|i| i.id != id);
        cfg.clone()
    };
    let _ = state.paths.save_config(&saved);
    Json(serde_json::json!({ "ok": true, "instances": saved.sub_instances })).into_response()
}

#[derive(Serialize, Deserialize)]
struct BackupBundle {
    version: u32,
    config: AppConfig,
    browse_tree: String,
}

async fn api_export_backup(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let mut cfg = state.config.read().unwrap().clone();
    cfg.redact();
    let tree = state.browse_tree_raw.read().unwrap().clone();
    let bundle = BackupBundle {
        version: 1,
        config: cfg,
        browse_tree: tree,
    };
    let body = serde_json::to_string_pretty(&bundle).unwrap_or_default();
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/json; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"sonic-upnp-backup.json\"",
            ),
        ],
        body,
    )
        .into_response()
}

async fn api_import_backup(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(mut bundle): Json<BackupBundle>,
) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let saved = state.update_config(|cfg| {
        bundle.config.adopt_secrets(cfg);
        *cfg = bundle.config;
    });
    if let Err(e) = saved {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    let _ = state.update_browse_tree_text(&bundle.browse_tree);
    let st = state.clone();
    tokio::spawn(async move {
        let _ = st.trigger_scan(false).await;
    });
    Json(serde_json::json!({ "ok": true })).into_response()
}

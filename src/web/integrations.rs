//! REST endpoints for live streams, library health, integrations and API keys.

use super::server::{authorized, check_pin, error, forbidden_for_keys, unauthorized};
use crate::config::{
    ApiKeyConfig, DEFAULT_LISTENBRAINZ_URL, WEBHOOK_EVENTS, WebhookConfig, hash_api_key, hex_encode,
};
use crate::health::audit_library;
use crate::integrations::{lastfm_begin, lastfm_finish, test_webhook, verify_listenbrainz};
use crate::outbound::validate_url;
use crate::state::AppState;
use crate::store::ScrobbleService;
use crate::subsonic::generate_password;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::Utc;
use rand::RngCore;
use rand::rngs::OsRng;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

const MAX_WEBHOOKS: usize = 20;
const MAX_API_KEYS: usize = 20;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/streams", get(api_streams))
        .route("/api/health", get(api_health))
        .route("/api/integrations", get(api_integrations).post(api_save_integrations))
        .route("/api/integrations/webhooks/test", post(api_test_webhook))
        .route("/api/integrations/listenbrainz/verify", post(api_verify_listenbrainz))
        .route("/api/integrations/lastfm/start", post(api_lastfm_start))
        .route("/api/integrations/lastfm/finish", post(api_lastfm_finish))
        .route("/api/subsonic", get(api_subsonic).post(api_save_subsonic))
        .route("/api/keys", get(api_list_keys).post(api_create_key))
        .route("/api/keys/{id}", delete(api_delete_key))
}

async fn api_streams(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    Json(json!({ "sessions": state.shared.playback.sessions() })).into_response()
}

async fn api_health(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let index = state.index.load_full();
    let unreadable = state.indexing_errors.read().unwrap().len();
    match tokio::task::spawn_blocking(move || audit_library(&index.tracks)).await {
        Ok(report) => Json(json!({
            "report": report,
            "unreadable_files": unreadable,
            "generated_at": Utc::now().to_rfc3339(),
        }))
        .into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// Credentials are reported only as present or absent.
fn integrations_view(state: &AppState) -> Value {
    let c = state.config.read().unwrap().integrations.clone();
    let queue = state.store.queued_scrobbles().unwrap_or_default();
    let queued = |s| queue.iter().filter(|(_, i)| i.service == s).count();
    let webhooks: Vec<Value> = c
        .webhooks
        .iter()
        .map(|h| {
            json!({
                "name": h.name,
                "url": h.url,
                "enabled": h.enabled,
                "events": h.events,
                "last_delivery": state.shared.webhook_status(&h.url),
            })
        })
        .collect();
    json!({
        "listenbrainz": {
            "enabled": c.listenbrainz_enabled,
            "url": c.listenbrainz_url,
            "token_set": !c.listenbrainz_token.is_empty(),
            "queued": queued(ScrobbleService::ListenBrainz),
            "last_result": state.shared.service_status(ScrobbleService::ListenBrainz),
        },
        "lastfm": {
            "enabled": c.lastfm_enabled,
            "credentials_set": !c.lastfm_api_key.is_empty() && !c.lastfm_shared_secret.is_empty(),
            "username": (!c.lastfm_session_key.is_empty()).then_some(c.lastfm_username),
            "queued": queued(ScrobbleService::LastFm),
            "last_result": state.shared.service_status(ScrobbleService::LastFm),
        },
        "webhooks": webhooks,
        "webhook_events": WEBHOOK_EVENTS,
    })
}

async fn api_integrations(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    Json(integrations_view(&state)).into_response()
}

/// Absent fields stay unchanged; an empty string clears a credential.
#[derive(Deserialize)]
struct SaveIntegrationsReq {
    listenbrainz_enabled: Option<bool>,
    listenbrainz_url: Option<String>,
    listenbrainz_token: Option<String>,
    lastfm_enabled: Option<bool>,
    lastfm_api_key: Option<String>,
    lastfm_shared_secret: Option<String>,
    webhooks: Option<Vec<WebhookConfig>>,
}

fn check_webhooks(hooks: &mut [WebhookConfig]) -> Result<(), String> {
    if hooks.len() > MAX_WEBHOOKS {
        return Err(format!("At most {MAX_WEBHOOKS} webhooks are supported"));
    }
    for h in hooks {
        h.name = h.name.trim().to_string();
        h.url = h.url.trim().to_string();
        validate_url(&h.url).map_err(|e| format!("Webhook “{}”: {e}", h.name))?;
        if let Some(bad) = h.events.iter().find(|e| !WEBHOOK_EVENTS.contains(&e.as_str())) {
            return Err(format!("Webhook “{}”: unknown event {bad}", h.name));
        }
    }
    Ok(())
}

async fn api_save_integrations(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(mut req): Json<SaveIntegrationsReq>,
) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    if let Some(Err(e)) = req.webhooks.as_deref_mut().map(check_webhooks) {
        return error(StatusCode::BAD_REQUEST, e);
    }
    let new_url = req.listenbrainz_url.map(|u| match u.trim().trim_end_matches('/') {
        "" => DEFAULT_LISTENBRAINZ_URL.to_string(),
        u => u.to_string(),
    });
    if let Some(Err(e)) = new_url.as_deref().map(validate_url) {
        return error(StatusCode::BAD_REQUEST, format!("ListenBrainz server: {e}"));
    }
    let trim = |s: String| s.trim().to_string();
    let saved = state.update_config(|cfg| {
        let c = &mut cfg.integrations;
        if let Some(url) = new_url {
            // A stored token must never be sent to a server it was not entered for.
            if url != c.listenbrainz_url {
                c.listenbrainz_token.clear();
            }
            c.listenbrainz_url = url;
        }
        if let Some(t) = req.listenbrainz_token {
            c.listenbrainz_token = trim(t);
            state.shared.clear_service_status(ScrobbleService::ListenBrainz);
        }
        if let Some(e) = req.listenbrainz_enabled {
            c.listenbrainz_enabled = e;
        }
        if req.lastfm_api_key.is_some() || req.lastfm_shared_secret.is_some() {
            // A session key only works with the API account it was issued for.
            c.lastfm_session_key.clear();
            c.lastfm_username.clear();
            state.shared.clear_service_status(ScrobbleService::LastFm);
        }
        if let Some(k) = req.lastfm_api_key {
            c.lastfm_api_key = trim(k);
        }
        if let Some(s) = req.lastfm_shared_secret {
            c.lastfm_shared_secret = trim(s);
        }
        if let Some(e) = req.lastfm_enabled {
            c.lastfm_enabled = e;
        }
        if let Some(h) = req.webhooks {
            c.webhooks = h;
        }
    });
    if let Err(e) = saved {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    state.shared.wake_queue();
    Json(integrations_view(&state)).into_response()
}

#[derive(Deserialize)]
struct TestWebhookReq {
    url: String,
}

async fn api_test_webhook(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<TestWebhookReq>,
) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    match test_webhook(&state, req.url.trim()).await {
        Ok(message) => Json(json!({ "ok": true, "message": message })).into_response(),
        Err(e) => error(StatusCode::BAD_GATEWAY, e),
    }
}

async fn api_verify_listenbrainz(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let cfg = state.config.read().unwrap().integrations.clone();
    match verify_listenbrainz(&cfg).await {
        Ok(user) => Json(json!({ "ok": true, "username": user })).into_response(),
        Err(e) => error(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

async fn api_lastfm_start(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    match lastfm_begin(&state).await {
        Ok(url) => Json(json!({ "auth_url": url })).into_response(),
        Err(e) => error(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

async fn api_lastfm_finish(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !authorized(&state, &headers) {
        return unauthorized();
    }
    let (user, key) = match lastfm_finish(&state).await {
        Ok(v) => v,
        Err(e) => return error(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    };
    let saved = state.update_config(|cfg| {
        cfg.integrations.lastfm_username = user;
        cfg.integrations.lastfm_session_key = key;
        cfg.integrations.lastfm_enabled = true;
    });
    if let Err(e) = saved {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    state.shared.clear_service_status(ScrobbleService::LastFm);
    state.shared.wake_queue();
    Json(integrations_view(&state)).into_response()
}

/// The password is readable on purpose: it has to be typed into every app. API keys cannot read it.
fn subsonic_view(state: &AppState) -> Response {
    let c = state.config.read().unwrap().subsonic.clone();
    Json(json!({ "enabled": c.enabled, "username": c.username, "password": c.password }))
        .into_response()
}

async fn api_subsonic(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_pin(&state, &headers) {
        return forbidden_for_keys(&state, &headers);
    }
    subsonic_view(&state)
}

#[derive(Deserialize)]
struct SaveSubsonicReq {
    enabled: Option<bool>,
    #[serde(default)]
    new_password: bool,
}

async fn api_save_subsonic(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<SaveSubsonicReq>,
) -> Response {
    if !check_pin(&state, &headers) {
        return forbidden_for_keys(&state, &headers);
    }
    let saved = state.update_config(|cfg| {
        let c = &mut cfg.subsonic;
        c.enabled = req.enabled.unwrap_or(c.enabled);
        if req.new_password || (c.enabled && c.password.is_empty()) {
            c.password = generate_password();
        }
    });
    if let Err(e) = saved {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    subsonic_view(&state)
}

fn keys_view(state: &AppState) -> Value {
    let cfg = state.config.read().unwrap();
    let keys: Vec<Value> = cfg
        .api_keys
        .iter()
        .map(|k| json!({ "id": k.id, "name": k.name, "prefix": k.prefix, "created_at": k.created_at }))
        .collect();
    json!({ "keys": keys, "pin_enabled": cfg.pin_hash.is_some() })
}

async fn api_list_keys(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_pin(&state, &headers) {
        return forbidden_for_keys(&state, &headers);
    }
    Json(keys_view(&state)).into_response()
}

#[derive(Deserialize)]
struct NewKeyReq {
    name: String,
}

async fn api_create_key(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<NewKeyReq>,
) -> Response {
    if !check_pin(&state, &headers) {
        return forbidden_for_keys(&state, &headers);
    }
    let name = req.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 60 {
        return error(StatusCode::BAD_REQUEST, "Give the key a name of up to 60 characters");
    }
    if state.config.read().unwrap().api_keys.len() >= MAX_API_KEYS {
        return error(StatusCode::BAD_REQUEST, format!("At most {MAX_API_KEYS} API keys are supported"));
    }
    let mut raw = [0u8; 32];
    OsRng.fill_bytes(&mut raw);
    let key = format!("sa_{}", hex_encode(&raw));
    let saved = state.update_config(|cfg| {
        cfg.api_keys.push(ApiKeyConfig {
            id: Uuid::new_v4().to_string(),
            name,
            hash: hash_api_key(&key),
            prefix: key[..9].to_string(),
            created_at: Utc::now().to_rfc3339(),
        });
    });
    if let Err(e) = saved {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    let mut view = keys_view(&state);
    view["key"] = key.into();
    Json(view).into_response()
}

async fn api_delete_key(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !check_pin(&state, &headers) {
        return forbidden_for_keys(&state, &headers);
    }
    if let Err(e) = state.update_config(|cfg| cfg.api_keys.retain(|k| k.id != id)) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(keys_view(&state)).into_response()
}

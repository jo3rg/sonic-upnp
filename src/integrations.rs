//! Scrobbling (ListenBrainz, Last.fm) and outbound webhooks.

use crate::config::{IntegrationsConfig, hex_encode};
use crate::outbound::{self, HttpResponse};
use crate::playback::{PlaybackEvent, PlaybackTracker, TrackInfo};
use crate::state::AppState;
use crate::store::{QueuedScrobble, ScrobbleService};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::{Duration, MissedTickBehavior, interval, sleep};
use tracing::{info, warn};

const RETRY_INTERVAL: Duration = Duration::from_secs(300);
const FORM: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');

#[derive(Debug, Clone)]
pub struct ServerEvent {
    pub name: &'static str,
    pub at: DateTime<Utc>,
    pub data: Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeliveryStatus {
    pub ok: bool,
    pub message: String,
    pub at: String,
}

impl DeliveryStatus {
    fn new(result: &Result<String, String>) -> Self {
        let (ok, message) = match result {
            Ok(m) => (true, m.clone()),
            Err(m) => (false, m.clone()),
        };
        Self {
            ok,
            message,
            at: Utc::now().to_rfc3339(),
        }
    }
}

/// Runtime state shared by the primary instance and all sub-instances.
pub struct Shared {
    pub playback: Arc<PlaybackTracker>,
    events_tx: mpsc::Sender<ServerEvent>,
    events_rx: Mutex<Option<mpsc::Receiver<ServerEvent>>>,
    queue_changed: Notify,
    service_status: Mutex<HashMap<ScrobbleService, DeliveryStatus>>,
    webhook_status: Mutex<HashMap<String, DeliveryStatus>>,
    lastfm_token: Mutex<Option<String>>,
}

impl Default for Shared {
    fn default() -> Self {
        let (events_tx, events_rx) = mpsc::channel(256);
        Self {
            playback: Arc::default(),
            events_tx,
            events_rx: Mutex::new(Some(events_rx)),
            queue_changed: Notify::new(),
            service_status: Mutex::default(),
            webhook_status: Mutex::default(),
            lastfm_token: Mutex::default(),
        }
    }
}

impl Shared {
    /// Never blocks; events are dropped if nobody consumes them.
    pub fn emit(&self, name: &'static str, data: Value) {
        let _ = self.events_tx.try_send(ServerEvent {
            name,
            at: Utc::now(),
            data,
        });
    }

    pub fn wake_queue(&self) {
        self.queue_changed.notify_one();
    }

    pub fn service_status(&self, service: ScrobbleService) -> Option<DeliveryStatus> {
        self.service_status.lock().unwrap().get(&service).cloned()
    }

    pub fn clear_service_status(&self, service: ScrobbleService) {
        self.service_status.lock().unwrap().remove(&service);
    }

    pub fn webhook_status(&self, url: &str) -> Option<DeliveryStatus> {
        self.webhook_status.lock().unwrap().get(url).cloned()
    }

    fn set_service_status(&self, service: ScrobbleService, result: &Result<String, String>) {
        self.service_status
            .lock()
            .unwrap()
            .insert(service, DeliveryStatus::new(result));
    }
}

/// Drive session tracking, webhooks and the scrobble queue until shutdown.
pub async fn run_integrations(state: Arc<AppState>, mut shutdown: watch::Receiver<bool>) {
    let Some(mut events) = state.shared.events_rx.lock().unwrap().take() else {
        return;
    };
    let sender = tokio::spawn(run_queue(state.clone()));
    let mut ticker = interval(Duration::from_secs(1));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            _ = ticker.tick() => {
                for event in state.shared.playback.tick() {
                    handle_playback(&state, event).await;
                }
            }
            Some(event) = events.recv() => dispatch_webhooks(&state, event),
        }
    }
    sender.abort();
}

async fn run_queue(state: Arc<AppState>) {
    loop {
        flush_queue(&state).await;
        tokio::select! {
            _ = state.shared.queue_changed.notified() => {}
            _ = sleep(RETRY_INTERVAL) => {}
        }
    }
}

fn is_scrobblable(t: &TrackInfo) -> bool {
    let known = |s: &str| !s.trim().is_empty() && !s.starts_with("[Unknown");
    known(&t.title) && known(&t.artist)
}

fn active_services(cfg: &IntegrationsConfig) -> Vec<ScrobbleService> {
    let mut out = Vec::new();
    if cfg.listenbrainz_enabled && !cfg.listenbrainz_token.is_empty() {
        out.push(ScrobbleService::ListenBrainz);
    }
    if cfg.lastfm_enabled && !cfg.lastfm_session_key.is_empty() {
        out.push(ScrobbleService::LastFm);
    }
    out
}

pub async fn handle_playback(state: &Arc<AppState>, event: PlaybackEvent) {
    let (name, client_ip, user_agent, track, started_at) = match event {
        PlaybackEvent::Started {
            client_ip,
            user_agent,
            track,
            started_at,
        } => ("playback.started", client_ip, user_agent, track, started_at),
        PlaybackEvent::Listened {
            client_ip,
            user_agent,
            track,
            started_at,
        } => ("playback.listened", client_ip, user_agent, track, started_at),
    };
    state.shared.emit(
        name,
        json!({
            "client_ip": client_ip,
            "user_agent": user_agent,
            "started_at": started_at,
            "track": track,
        }),
    );
    if !is_scrobblable(&track) {
        return;
    }
    let cfg = state.config.read().unwrap().integrations.clone();
    let services = active_services(&cfg);
    if services.is_empty() {
        return;
    }
    if name == "playback.started" {
        let shared = state.shared.clone();
        tokio::spawn(async move {
            for service in services {
                if let Err(e) = submit(service, &cfg, &track, None).await {
                    // Now-playing is ephemeral: report it, never retry it.
                    shared.set_service_status(service, &Err(e.to_string()));
                }
            }
        });
        return;
    }
    let store = state.store.clone();
    let queued = tokio::task::spawn_blocking(move || {
        services.into_iter().try_for_each(|service| {
            store.enqueue_scrobble(&QueuedScrobble {
                service,
                track: track.clone(),
                listened_at: started_at,
            })
        })
    })
    .await;
    if !matches!(queued, Ok(Ok(()))) {
        warn!("Could not store a listen in the scrobble queue: {queued:?}");
    }
    state.shared.wake_queue();
}

/// Submit pending listens, oldest first. Each service stops at its first temporary failure so
/// nothing is lost or reordered.
pub async fn flush_queue(state: &Arc<AppState>) {
    let cfg = state.config.read().unwrap().integrations.clone();
    let active = active_services(&cfg);
    if active.is_empty() {
        return;
    }
    let pending = match state.store.queued_scrobbles() {
        Ok(p) => p,
        Err(e) => {
            warn!("Could not read the scrobble queue: {e:#}");
            return;
        }
    };
    for service in active {
        for (id, item) in pending.iter().filter(|(_, i)| i.service == service) {
            let result = submit(service, &cfg, &item.track, Some(item.listened_at)).await;
            let done = match &result {
                Ok(()) => true,
                Err(SubmitError::Rejected(m)) => {
                    warn!("{service:?} rejected '{}': {m}", item.track.title);
                    true
                }
                Err(SubmitError::Temporary(_) | SubmitError::Auth(_)) => false,
            };
            let status = result
                .map(|()| format!("Submitted {} – {}", item.track.artist, item.track.title))
                .map_err(|e| e.to_string());
            state.shared.set_service_status(service, &status);
            if !done {
                break;
            }
            if let Err(e) = state.store.remove_scrobbles(&[*id]) {
                warn!("Could not update the scrobble queue: {e:#}");
                break; // submitting more would duplicate listens on the next run
            }
        }
    }
}

#[derive(Debug)]
pub enum SubmitError {
    /// Worth retrying later.
    Temporary(String),
    /// Credentials need attention; the listen stays queued.
    Auth(String),
    /// The service will never accept this listen.
    Rejected(String),
}

impl std::fmt::Display for SubmitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Temporary(m) => write!(f, "{m} (will retry)"),
            Self::Auth(m) => write!(f, "Sign-in problem: {m}"),
            Self::Rejected(m) => write!(f, "Rejected: {m}"),
        }
    }
}

/// Submit a finished listen, or "now playing" when `listened_at` is `None`.
async fn submit(
    service: ScrobbleService,
    cfg: &IntegrationsConfig,
    track: &TrackInfo,
    listened_at: Option<i64>,
) -> Result<(), SubmitError> {
    match service {
        ScrobbleService::ListenBrainz => submit_listenbrainz(cfg, track, listened_at).await,
        ScrobbleService::LastFm => submit_lastfm(cfg, track, listened_at).await,
    }
}

fn listenbrainz_payload(track: &TrackInfo, listened_at: Option<i64>) -> Value {
    let mut info = json!({
        "duration_ms": track.duration_ms,
        "media_player": "Sonic UPnP",
        "submission_client": "Sonic UPnP",
        "submission_client_version": env!("CARGO_PKG_VERSION"),
    });
    if let Some(n) = track.track_number {
        info["tracknumber"] = n.into();
    }
    let mut meta = json!({
        "artist_name": track.artist,
        "track_name": track.title,
        "additional_info": info,
    });
    if !track.album.is_empty() && !track.album.starts_with("[Unknown") {
        meta["release_name"] = track.album.as_str().into();
    }
    let mut listen = json!({ "track_metadata": meta });
    if let Some(ts) = listened_at {
        listen["listened_at"] = ts.into();
    }
    json!({
        "listen_type": if listened_at.is_some() { "single" } else { "playing_now" },
        "payload": [listen],
    })
}

async fn submit_listenbrainz(
    cfg: &IntegrationsConfig,
    track: &TrackInfo,
    listened_at: Option<i64>,
) -> Result<(), SubmitError> {
    let url = format!("{}/1/submit-listens", cfg.listenbrainz_url.trim_end_matches('/'));
    let auth = format!("Token {}", cfg.listenbrainz_token);
    let body = listenbrainz_payload(track, listened_at).to_string();
    let resp = outbound::request(
        &url,
        &[("Authorization", &auth)],
        Some(("application/json", &body)),
    )
    .await
    .map_err(|e| SubmitError::Temporary(format!("ListenBrainz: {e:#}")))?;
    let detail = || {
        serde_json::from_str::<Value>(&resp.body)
            .ok()
            .and_then(|v| v["error"].as_str().map(String::from))
            .unwrap_or_else(|| format!("HTTP {}", resp.status))
    };
    match resp.status {
        200..=299 => Ok(()),
        401 | 403 => Err(SubmitError::Auth(detail())),
        400 | 413 | 422 => Err(SubmitError::Rejected(detail())),
        _ => Err(SubmitError::Temporary(format!("ListenBrainz: {}", detail()))),
    }
}

/// Returns the ListenBrainz user name the configured token belongs to.
pub async fn verify_listenbrainz(cfg: &IntegrationsConfig) -> Result<String> {
    if cfg.listenbrainz_token.is_empty() {
        bail!("Enter a ListenBrainz user token first");
    }
    let url = format!("{}/1/validate-token", cfg.listenbrainz_url.trim_end_matches('/'));
    let auth = format!("Token {}", cfg.listenbrainz_token);
    let resp = outbound::request(&url, &[("Authorization", &auth)], None).await?;
    let v: Value = serde_json::from_str(&resp.body)
        .with_context(|| format!("unexpected answer from ListenBrainz (HTTP {})", resp.status))?;
    if v["valid"].as_bool() != Some(true) {
        bail!("ListenBrainz does not accept this token");
    }
    Ok(v["user_name"].as_str().unwrap_or("unknown user").to_string())
}

/// Last.fm request signature: MD5 over the sorted `name + value` pairs followed by the secret.
fn lastfm_signature(params: &BTreeMap<&str, String>, secret: &str) -> String {
    let mut s = String::new();
    for (k, v) in params {
        s.push_str(k);
        s.push_str(v);
    }
    s.push_str(secret);
    hex_encode(&md5(s.as_bytes()))
}

async fn lastfm_call(
    cfg: &IntegrationsConfig,
    method: &str,
    mut params: BTreeMap<&str, String>,
) -> Result<Value, SubmitError> {
    params.insert("method", method.to_string());
    params.insert("api_key", cfg.lastfm_api_key.clone());
    let sig = lastfm_signature(&params, &cfg.lastfm_shared_secret);
    params.insert("api_sig", sig);
    params.insert("format", "json".to_string());
    let body = params
        .iter()
        .map(|(k, v)| format!("{k}={}", utf8_percent_encode(v, FORM)))
        .collect::<Vec<_>>()
        .join("&");
    let resp = outbound::request(
        &cfg.lastfm_url,
        &[],
        Some(("application/x-www-form-urlencoded", &body)),
    )
    .await
    .map_err(|e| SubmitError::Temporary(format!("Last.fm: {e:#}")))?;
    parse_lastfm(&resp)
}

fn parse_lastfm(resp: &HttpResponse) -> Result<Value, SubmitError> {
    let v: Value = serde_json::from_str(&resp.body)
        .map_err(|_| SubmitError::Temporary(format!("Last.fm: HTTP {}", resp.status)))?;
    let Some(code) = v["error"].as_i64() else {
        return if resp.is_success() {
            Ok(v)
        } else {
            Err(SubmitError::Temporary(format!("Last.fm: HTTP {}", resp.status)))
        };
    };
    let msg = format!(
        "Last.fm: {} (error {code})",
        v["message"].as_str().unwrap_or("unknown error")
    );
    Err(match code {
        // auth failed, bad session, bad key, bad signature, unauthorized/expired token, suspended key
        4 | 9 | 10 | 13 | 14 | 15 | 26 => SubmitError::Auth(msg),
        // malformed or unknown parameters: retrying the same listen cannot help
        6 | 7 => SubmitError::Rejected(msg),
        _ => SubmitError::Temporary(msg),
    })
}

async fn submit_lastfm(
    cfg: &IntegrationsConfig,
    track: &TrackInfo,
    listened_at: Option<i64>,
) -> Result<(), SubmitError> {
    let mut p = BTreeMap::from([
        ("artist", track.artist.clone()),
        ("track", track.title.clone()),
        ("duration", (track.duration_ms / 1000).to_string()),
        ("sk", cfg.lastfm_session_key.clone()),
    ]);
    if !track.album.is_empty() && !track.album.starts_with("[Unknown") {
        p.insert("album", track.album.clone());
        if !track.album_artist.is_empty() && track.album_artist != track.artist {
            p.insert("albumArtist", track.album_artist.clone());
        }
    }
    if let Some(n) = track.track_number {
        p.insert("trackNumber", n.to_string());
    }
    let method = if let Some(ts) = listened_at {
        p.insert("timestamp", ts.to_string());
        "track.scrobble"
    } else {
        "track.updateNowPlaying"
    };
    lastfm_call(cfg, method, p).await.map(|_| ())
}

/// Step 1 of Last.fm sign-in: returns the page where the user approves access.
pub async fn lastfm_begin(state: &AppState) -> Result<String> {
    let cfg = state.config.read().unwrap().integrations.clone();
    if cfg.lastfm_api_key.is_empty() || cfg.lastfm_shared_secret.is_empty() {
        bail!("Save your Last.fm API key and shared secret first");
    }
    let v = lastfm_call(&cfg, "auth.getToken", BTreeMap::new())
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let token = v["token"]
        .as_str()
        .filter(|t| t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .context("Last.fm returned no token")?;
    *state.shared.lastfm_token.lock().unwrap() = Some(token.to_string());
    Ok(format!(
        "https://www.last.fm/api/auth/?api_key={}&token={token}",
        utf8_percent_encode(&cfg.lastfm_api_key, FORM)
    ))
}

/// Step 2 of Last.fm sign-in: returns `(user name, session key)` after approval.
pub async fn lastfm_finish(state: &AppState) -> Result<(String, String)> {
    let cfg = state.config.read().unwrap().integrations.clone();
    let token = state.shared.lastfm_token.lock().unwrap().clone();
    let token = token.context("Start the Last.fm sign-in first")?;
    let v = lastfm_call(&cfg, "auth.getSession", BTreeMap::from([("token", token)]))
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let key = v["session"]["key"].as_str().context("Last.fm returned no session")?;
    let user = v["session"]["name"].as_str().unwrap_or("");
    *state.shared.lastfm_token.lock().unwrap() = None;
    Ok((user.to_string(), key.to_string()))
}

fn webhook_body(state: &AppState, event: &ServerEvent) -> String {
    let server = state.config.read().unwrap().friendly_name.clone();
    json!({
        "event": event.name,
        "timestamp": event.at.to_rfc3339(),
        "server": { "name": server, "version": env!("CARGO_PKG_VERSION") },
        "data": event.data,
    })
    .to_string()
}

fn dispatch_webhooks(state: &Arc<AppState>, event: ServerEvent) {
    let hooks = state.config.read().unwrap().integrations.webhooks.clone();
    let mut hooks = hooks
        .into_iter()
        .filter(|h| h.enabled && h.events.iter().any(|e| e == event.name))
        .peekable();
    if hooks.peek().is_none() {
        return;
    }
    let body = webhook_body(state, &event);
    for hook in hooks {
        let (shared, body) = (state.shared.clone(), body.clone());
        tokio::spawn(async move {
            let mut result = post_webhook(&hook.url, &body).await;
            if result.is_err() {
                sleep(Duration::from_secs(3)).await;
                result = post_webhook(&hook.url, &body).await;
            }
            if let Err(e) = &result {
                info!("Webhook '{}' failed: {e}", hook.name);
            }
            let status = DeliveryStatus::new(&result);
            shared.webhook_status.lock().unwrap().insert(hook.url, status);
        });
    }
}

async fn post_webhook(url: &str, body: &str) -> Result<String, String> {
    match outbound::request(url, &[], Some(("application/json", body))).await {
        Ok(r) if r.is_success() => Ok(format!("HTTP {}", r.status)),
        Ok(r) => Err(format!("The receiver answered HTTP {}", r.status)),
        Err(e) => Err(format!("{e:#}")),
    }
}

pub async fn test_webhook(state: &AppState, url: &str) -> Result<String, String> {
    let event = ServerEvent {
        name: "test",
        at: Utc::now(),
        data: json!({ "message": "Test event from Sonic UPnP" }),
    };
    post_webhook(url, &webhook_body(state, &event)).await
}

/// MD5 (RFC 1321). Only used because Last.fm mandates it for request signatures.
pub fn md5(data: &[u8]) -> [u8; 16] {
    const S: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
    let mut h: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    let mut msg = data.to_vec();
    msg.push(0x80);
    msg.resize(msg.len().next_multiple_of(64), 0);
    if msg.len() - data.len() < 9 {
        msg.resize(msg.len() + 64, 0);
    }
    let end = msg.len() - 8;
    msg[end..].copy_from_slice(&(data.len() as u64).wrapping_mul(8).to_le_bytes());
    for block in msg.chunks_exact(64) {
        let word = |i: usize| u32::from_le_bytes([0, 1, 2, 3].map(|b| block[i * 4 + b]));
        let [mut a, mut b, mut c, mut d] = h;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let k = (((i + 1) as f64).sin().abs() * 4_294_967_296.0) as u32;
            let sum = a.wrapping_add(f).wrapping_add(k).wrapping_add(word(g));
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(sum.rotate_left(S[i / 16][i % 4]));
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0; 16];
    for (o, x) in out.chunks_exact_mut(4).zip(h) {
        o.copy_from_slice(&x.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_rfc_1321_vectors() {
        for (input, want) in [
            ("", "d41d8cd98f00b204e9800998ecf8427e"),
            ("abc", "900150983cd24fb0d6963f7d28e17f72"),
            (
                "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
                "d174ab98d277d9f5a5611c2c9f419d9f",
            ),
            (
                "12345678901234567890123456789012345678901234567890123456789012345678901234567890",
                "57edf4a22be3c955ac49da2e2107b67a",
            ),
        ] {
            assert_eq!(hex_encode(&md5(input.as_bytes())), want, "input {input:?}");
        }
    }

    #[test]
    fn lastfm_signature_sorts_parameters() {
        let p = BTreeMap::from([("token", "t".to_string()), ("api_key", "k".to_string())]);
        assert_eq!(lastfm_signature(&p, "s"), hex_encode(&md5(b"api_keyktokents")));
    }

    #[test]
    fn lastfm_errors_are_classified() {
        let r = |status, body: &str| {
            parse_lastfm(&HttpResponse {
                status,
                body: body.into(),
            })
        };
        assert!(r(200, "{}").is_ok());
        assert!(matches!(r(403, r#"{"error":9,"message":"x"}"#), Err(SubmitError::Auth(_))));
        assert!(matches!(r(400, r#"{"error":6}"#), Err(SubmitError::Rejected(_))));
        assert!(matches!(r(503, r#"{"error":16}"#), Err(SubmitError::Temporary(_))));
        assert!(matches!(r(502, "<html>"), Err(SubmitError::Temporary(_))));
    }
}

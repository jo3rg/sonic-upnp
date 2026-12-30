//! End-to-end checks for live streams, library health, integrations and API keys.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use sonic_upnp::config::{ConfigPaths, WebhookConfig};
use sonic_upnp::health::audit_library;
use sonic_upnp::integrations::{flush_queue, run_integrations};
use sonic_upnp::model::Track;
use sonic_upnp::playback::TrackInfo;
use sonic_upnp::state::AppState;
use sonic_upnp::store::{QueuedScrobble, ScrobbleService};
use sonic_upnp::upnp::server::build_upnp_router;
use sonic_upnp::web::server::build_web_router;
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tower::ServiceExt;

/// Records requests and answers each with the next scripted `(status, body)`, then `200 {}`.
async fn mock_server(script: Vec<(u16, &'static str)>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        let mut script = script.into_iter();
        while let Ok((mut s, _)) = listener.accept().await {
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = s.read(&mut buf).await.unwrap_or(0);
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw).to_string();
                let done = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                    let len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: "))
                        .map_or(0, |v| v.parse::<usize>().unwrap());
                    body.len() >= len
                });
                if done || n == 0 {
                    break;
                }
            }
            log.lock().unwrap().push(String::from_utf8_lossy(&raw).to_string());
            let (status, body) = script.next().unwrap_or((200, "{}"));
            let resp = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(resp.as_bytes()).await;
        }
    });
    (url, seen)
}

fn write_wav(path: &std::path::Path) {
    let data = 44_100u32 * 4;
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&44_100u32.to_le_bytes());
    b.extend_from_slice(&data.to_le_bytes());
    b.extend_from_slice(&4u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    b.resize(b.len() + data as usize, 0);
    fs::write(path, b).unwrap();
}

async fn state_with_wav(tmp: &TempDir) -> Arc<AppState> {
    let dir = tmp.path().join("Music/Artist/Album");
    fs::create_dir_all(&dir).unwrap();
    write_wav(&dir.join("01 - Song.wav"));
    let state = AppState::initialize(ConfigPaths::from_data_dir(tmp.path().join("data"))).unwrap();
    state.config.write().unwrap().media_folders =
        vec![tmp.path().join("Music").to_string_lossy().to_string()];
    state.trigger_scan(true).await.unwrap();
    state
}

async fn call(
    state: &Arc<AppState>,
    method: &str,
    uri: &str,
    auth: Option<(&str, &str)>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some((k, v)) = auth {
        req = req.header(k, v);
    }
    let body = match body {
        Some(b) => {
            req = req.header(header::CONTENT_TYPE, "application/json");
            Body::from(b.to_string())
        }
        None => Body::empty(),
    };
    let resp = build_web_router(state.clone())
        .oneshot(req.body(body).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn streams_are_listed_with_real_byte_counts_and_content_is_unchanged() {
    let tmp = TempDir::new().unwrap();
    let state = state_with_wav(&tmp).await;
    let track = state.index.load().tracks[0].clone();
    let original = fs::read(&track.path).unwrap();
    let upnp = build_upnp_router(state.clone());
    let get = |range: Option<&'static str>| {
        let mut r = Request::builder()
            .uri(format!("/content/{}.wav", track.id))
            .header(header::USER_AGENT, "WiiM Ultra");
        if let Some(range) = range {
            r = r.header(header::RANGE, range);
        }
        upnp.clone().oneshot(r.body(Body::empty()).unwrap())
    };

    let open = get(None).await.unwrap();
    let (_, v) = call(&state, "GET", "/api/streams", None, None).await;
    assert_eq!(v["sessions"][0]["state"], "streaming");
    assert_eq!(v["sessions"][0]["user_agent"], "WiiM Ultra");
    assert_eq!(v["sessions"][0]["format"]["processing"], "direct");
    let body = axum::body::to_bytes(open.into_body(), 1 << 24).await.unwrap();
    assert_eq!(body, original);
    let (_, v) = call(&state, "GET", "/api/streams", None, None).await;
    assert_eq!(v["sessions"][0]["state"], "sent");
    assert_eq!(v["sessions"][0]["bytes_sent"], original.len());

    let part = get(Some("bytes=100-299")).await.unwrap();
    assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(part.headers()[header::CONTENT_LENGTH], "200");
    let body = axum::body::to_bytes(part.into_body(), 1 << 24).await.unwrap();
    assert_eq!(body, original[100..300]);
}

#[tokio::test]
async fn api_keys_open_the_api_but_cannot_manage_access() {
    let tmp = TempDir::new().unwrap();
    let state = state_with_wav(&tmp).await;
    let (s, v) = call(&state, "POST", "/api/keys", None, Some(json!({"name": "HA"}))).await;
    assert_eq!(s, StatusCode::OK);
    let key = v["key"].as_str().unwrap().to_string();
    let id = v["keys"][0]["id"].as_str().unwrap().to_string();
    let pin = json!({"current_pin": "", "new_pin": "4242"});
    call(&state, "POST", "/api/auth/pin", None, Some(pin.clone())).await;

    let bearer = format!("Bearer {key}");
    let auth = Some(("authorization", bearer.as_str()));
    assert_eq!(call(&state, "GET", "/api/status", None, None).await.0, 401);
    assert_eq!(call(&state, "GET", "/api/status", Some(("authorization", "Bearer sa_no")), None).await.0, 401);
    assert_eq!(call(&state, "GET", "/api/status", auth, None).await.0, 200);
    assert_eq!(call(&state, "GET", "/api/status", Some(("x-api-key", &key)), None).await.0, 200);
    for uri in ["/api/streams", "/api/health", "/api/integrations"] {
        assert_eq!(call(&state, "GET", uri, None, None).await.0, 401, "{uri}");
        assert_eq!(call(&state, "GET", uri, auth, None).await.0, 200, "{uri}");
    }
    assert_eq!(call(&state, "GET", "/api/keys", auth, None).await.0, 403);
    assert_eq!(call(&state, "POST", "/api/keys", auth, Some(json!({"name": "x"}))).await.0, 403);
    assert_eq!(call(&state, "POST", "/api/auth/pin", auth, Some(pin)).await.0, 403);

    let saved = fs::read_to_string(&state.paths.config_file).unwrap();
    assert!(!saved.contains(&key), "the key itself must never be stored");
    let cookie = format!("sonic_upnp_pin={}", state.config.read().unwrap().pin_hash.clone().unwrap());
    let del = format!("/api/keys/{id}");
    assert_eq!(call(&state, "DELETE", &del, Some(("cookie", &cookie)), None).await.0, 200);
    assert_eq!(call(&state, "GET", "/api/status", auth, None).await.0, 401);
}

#[tokio::test]
async fn secrets_are_never_returned_and_survive_config_saves() {
    let tmp = TempDir::new().unwrap();
    let state = state_with_wav(&tmp).await;
    let body = json!({
        "listenbrainz_token": "SECRET-LB", "lastfm_api_key": "SECRET-K", "lastfm_shared_secret": "SECRET-S",
        "webhooks": [{"name": "h", "url": "http://ha/SECRET-HOOK", "enabled": true, "events": ["scan.failed"]}],
    });
    let (s, v) = call(&state, "POST", "/api/integrations", None, Some(body)).await;
    assert_eq!(s, 200);
    assert_eq!(v["listenbrainz"]["token_set"], true);
    assert!(!v.to_string().replace("SECRET-HOOK", "").contains("SECRET"));

    let (_, cfg) = call(&state, "GET", "/api/config", None, None).await;
    let (_, backup) = call(&state, "GET", "/api/backup/export", None, None).await;
    assert!(!cfg.to_string().contains("SECRET") && !backup.to_string().contains("SECRET"));
    assert_eq!(call(&state, "POST", "/api/config", None, Some(cfg)).await.0, 200);
    assert_eq!(call(&state, "POST", "/api/backup/import", None, Some(backup)).await.0, 200);
    let reloaded = state.paths.load_config().unwrap().integrations;
    assert_eq!(reloaded.listenbrainz_token, "SECRET-LB");
    assert_eq!(reloaded.webhooks.len(), 1);

    // Pointing at another server must not hand the stored token to it.
    let body = json!({"listenbrainz_url": "http://evil.example"});
    let (_, v) = call(&state, "POST", "/api/integrations", None, Some(body)).await;
    assert_eq!(v["listenbrainz"]["token_set"], false);
    for bad in [
        json!({"webhooks": [{"name": "h", "url": "file:///x", "enabled": true, "events": []}]}),
        json!({"webhooks": [{"name": "h", "url": "http://x", "enabled": true, "events": ["nope"]}]}),
        json!({"listenbrainz_url": "nonsense"}),
    ] {
        assert_eq!(call(&state, "POST", "/api/integrations", None, Some(bad)).await.0, 400);
    }
}

fn queued(service: ScrobbleService, title: &str) -> QueuedScrobble {
    QueuedScrobble {
        service,
        listened_at: 1_798_000_000,
        track: TrackInfo {
            id: 1,
            title: title.into(),
            artist: "Björk & Co".into(),
            album: "Homogenic".into(),
            album_artist: "Björk & Co".into(),
            track_number: Some(3),
            duration_ms: 240_000,
        },
    }
}

#[tokio::test]
async fn scrobble_queue_retries_outages_and_drops_only_rejected_listens() {
    let tmp = TempDir::new().unwrap();
    let state = state_with_wav(&tmp).await;
    let (lb, lb_seen) =
        mock_server(vec![(503, ""), (200, "{}"), (400, r#"{"error":"bad"}"#), (401, "{}")]).await;
    let (fm, fm_seen) = mock_server(vec![(200, r#"{"scrobbles":{}}"#)]).await;
    {
        let c = &mut state.config.write().unwrap().integrations;
        c.listenbrainz_enabled = true;
        c.listenbrainz_url = lb;
        c.listenbrainz_token = "tok".into();
        c.lastfm_enabled = true;
        c.lastfm_url = format!("{fm}/2.0/");
        c.lastfm_api_key = "k".into();
        c.lastfm_shared_secret = "s".into();
        c.lastfm_session_key = "sess".into();
    }
    for t in ["A", "B", "C"] {
        state.store.enqueue_scrobble(&queued(ScrobbleService::ListenBrainz, t)).unwrap();
    }
    state.store.enqueue_scrobble(&queued(ScrobbleService::LastFm, "A")).unwrap();

    flush_queue(&state).await; // ListenBrainz 503: keep all; Last.fm: delivered
    let left = |s| state.store.queued_scrobbles().unwrap().iter().filter(|(_, i)| i.service == s).count();
    assert_eq!((left(ScrobbleService::ListenBrainz), left(ScrobbleService::LastFm)), (3, 0));
    flush_queue(&state).await; // A accepted, B rejected for good, C kept because of the 401
    let rest = state.store.queued_scrobbles().unwrap();
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].1.track.title, "C");

    let req = lb_seen.lock().unwrap()[0].clone();
    assert!(req.starts_with("POST /1/submit-listens HTTP/1.1"));
    assert!(req.contains("Authorization: Token tok"));
    let body: Value = serde_json::from_str(req.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(body["listen_type"], "single");
    assert_eq!(body["payload"][0]["listened_at"], 1_798_000_000);
    assert_eq!(body["payload"][0]["track_metadata"]["artist_name"], "Björk & Co");
    let req = fm_seen.lock().unwrap()[0].clone();
    assert!(req.contains("artist=Bj%C3%B6rk%20%26%20Co&") && req.contains("method=track.scrobble"));
    assert!(req.contains("api_sig=") && req.contains("format=json"));
}

#[tokio::test]
async fn webhooks_deliver_subscribed_events_only() {
    let tmp = TempDir::new().unwrap();
    let state = state_with_wav(&tmp).await;
    let (url, seen) = mock_server(vec![]).await;
    let (quiet_url, quiet) = mock_server(vec![]).await;
    let hook = |url: &str, event: &str| WebhookConfig {
        name: "h".into(),
        url: format!("{url}/api/webhook/abc"),
        enabled: true,
        events: vec![event.into()],
    };
    state.config.write().unwrap().integrations.webhooks =
        vec![hook(&url, "scan.completed"), hook(&quiet_url, "scan.failed")];
    let (_tx, rx) = tokio::sync::watch::channel(false);
    tokio::spawn(run_integrations(state.clone(), rx));
    for _ in 0..50 {
        if !seen.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let req = seen.lock().unwrap().first().cloned().expect("webhook delivered");
    assert!(req.starts_with("POST /api/webhook/abc HTTP/1.1"));
    let body: Value = serde_json::from_str(req.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(body["event"], "scan.completed");
    assert_eq!(body["data"]["tracks"], 1);
    assert!(quiet.lock().unwrap().is_empty());

    let test = json!({"url": format!("{url}/t")});
    assert_eq!(call(&state, "POST", "/api/integrations/webhooks/test", None, Some(test)).await.0, 200);
    let dead = json!({"url": "http://127.0.0.1:1/"});
    assert_eq!(call(&state, "POST", "/api/integrations/webhooks/test", None, Some(dead)).await.0, 502);
}

#[tokio::test]
async fn health_audit_finds_each_problem_without_false_alarms() {
    let tmp = TempDir::new().unwrap();
    let base = state_with_wav(&tmp).await.index.load().tracks[0].clone();
    let track = |folder: &str, artist: &str, album: &str, title: &str, n: u32| Track {
        path: format!("{folder}/{title}.flac"),
        folder: folder.into(),
        artist: artist.into(),
        album_artist: artist.into(),
        album: album.into(),
        title: title.into(),
        track_number: Some(n),
        disc_number: Some(1),
        year: Some(1990),
        genre: "Rock".into(),
        art_hash: Some("x.jpg".into()),
        duration_ms: 200_000,
        ..base.clone()
    };
    let clean = vec![
        track("/m/a", "A", "Greatest Hits", "One", 1),
        track("/m/b", "B", "Greatest Hits", "One", 1),
        track("/m/a", "A", "Greatest Hits", "Two", 2),
        track("/m/a", "A", "Greatest Hits", "Two", 9), // reprise on the same disc
    ];
    let counts = |ts: &[Track]| -> Vec<(&'static str, usize)> {
        audit_library(ts).categories.iter().map(|c| (c.id, c.count)).collect()
    };
    assert!(counts(&clean).iter().all(|(_, n)| *n == 0), "{:?}", counts(&clean));

    let mut bad = vec![
        track("/m/c", "C", "Abbey Road", "One", 1),
        track("/m/c2", "C", "Abbey road!", "Two", 2),
        track("/m/d", "D", "Mixed", "One", 1),
        track("/m/d", "D feat. X", "Mixed", "Two", 2),
        track("/m/e", "E", "Dup", "One", 1),
        track("/m/e-copy", "E", "Dup", "One", 1),
        track("/m/f", "F", "Bare", "One", 1),
        track("/m/f", "F", "Bare", "Two", 2),
    ];
    for t in &mut bad[6..] {
        t.art_hash = None;
        t.year = None;
        t.genre = "[Unknown Genre]".into();
    }
    assert!(counts(&bad).iter().all(|(_, n)| *n == 1), "{:?}", counts(&bad));
}

//! End-to-end checks for the Subsonic API, app playlists and folder-only rescans.

use axum::body::{Body, Bytes};
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use sonic_upnp::config::ConfigPaths;
use sonic_upnp::scanner::{DirtyFolder, dirty_folders_for};
use sonic_upnp::state::AppState;
use sonic_upnp::web::server::build_web_router;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;

/// A silent 128 kbps MP3 of about `secs` seconds with ID3v2.3 tags.
fn write_mp3(path: &Path, secs: usize, tags: &[(&str, &str)]) {
    let mut frames = Vec::new();
    for (id, text) in tags {
        frames.extend_from_slice(id.as_bytes());
        frames.extend_from_slice(&(text.len() as u32 + 1).to_be_bytes());
        frames.extend_from_slice(&[0, 0, 0]);
        frames.extend_from_slice(text.as_bytes());
    }
    let n = frames.len() as u32;
    let mut out = b"ID3\x03\x00\x00".to_vec();
    out.extend([(n >> 21) & 127, (n >> 14) & 127, (n >> 7) & 127, n & 127].map(|b| b as u8));
    out.extend(frames);
    let mut frame = vec![0u8; 417];
    frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x00]);
    for _ in 0..secs * 44_100 / 1152 {
        out.extend_from_slice(&frame);
    }
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, out).unwrap();
}

fn song(root: &Path, artist: &str, album: &str, n: u32, title: &str, year: &str) -> PathBuf {
    let path = root.join(format!("Music/{artist}/{album}/{n:02} {title}.mp3"));
    let track = n.to_string();
    let tags =
        [("TIT2", title), ("TPE1", artist), ("TALB", album), ("TRCK", &track), ("TYER", year), ("TCON", "Rock & Pop")];
    write_mp3(&path, 40, &tags);
    path
}

fn open_state(tmp: &TempDir) -> Arc<AppState> {
    let state = AppState::initialize(ConfigPaths::from_data_dir(tmp.path().join("data"))).unwrap();
    let mut cfg = state.config.write().unwrap();
    cfg.media_folders = vec![tmp.path().join("Music").to_string_lossy().to_string()];
    cfg.subsonic.enabled = true;
    cfg.subsonic.password = "sesame".into();
    drop(cfg);
    state
}

/// Reopen the same data directory once background tasks have let go of the old state.
async fn restart(state: Arc<AppState>, tmp: &TempDir) -> Arc<AppState> {
    for _ in 0..100 {
        if Arc::strong_count(&state) == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    drop(state);
    open_state(tmp)
}

async fn library(tmp: &TempDir) -> Arc<AppState> {
    let root = tmp.path();
    song(root, "The Beatles", "Help!", 2, "Yesterday", "1965");
    song(root, "The Beatles", "Help!", 1, "Help", "1965");
    song(root, "The Beatles", "Abbey Road", 1, "Come Together", "1969");
    song(root, "Portishead", "Dummy", 1, "Roads", "1994");
    let state = open_state(tmp);
    state.trigger_scan(true).await.unwrap();
    state
}

async fn raw(state: &Arc<AppState>, req: Request<Body>) -> (StatusCode, header::HeaderMap, Bytes) {
    let resp = build_web_router(state.clone()).oneshot(req).await.unwrap();
    let (parts, body) = resp.into_parts();
    (parts.status, parts.headers, axum::body::to_bytes(body, 1 << 26).await.unwrap())
}

fn get(uri: &str) -> Request<Body> {
    Request::builder().uri(uri).body(Body::empty()).unwrap()
}

/// Calls an endpoint and returns the inner response object.
async fn api(state: &Arc<AppState>, call: &str) -> Value {
    let sep = if call.contains('?') { '&' } else { '?' };
    let uri = format!("/rest/{call}{sep}apiKey=sesame&v=1.16.1&c=Tester&f=json");
    let (status, _, body) = raw(state, get(&uri)).await;
    assert_eq!(status, 200, "{call}");
    let mut v: Value = serde_json::from_slice(&body).unwrap();
    v["subsonic-response"].take()
}

async fn ok(state: &Arc<AppState>, call: &str) -> Value {
    let v = api(state, call).await;
    assert_eq!(v["status"], "ok", "{call}: {v}");
    v
}

async fn error_code(state: &Arc<AppState>, call: &str) -> i64 {
    let v = api(state, call).await;
    assert_eq!(v["status"], "failed", "{call}: {v}");
    v["error"]["code"].as_i64().unwrap()
}

fn names(v: &Value, key: &str) -> Vec<String> {
    v.as_array().unwrap().iter().map(|a| a[key].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn app_access_is_off_until_enabled_and_its_password_stays_private() {
    let tmp = TempDir::new().unwrap();
    let state = AppState::initialize(ConfigPaths::from_data_dir(tmp.path().join("data"))).unwrap();
    assert_eq!(error_code(&state, "ping").await, 50);
    assert_eq!(error_code(&state, "getOpenSubsonicExtensions").await, 50);

    let post = |uri: &str, body: Value, auth: Option<&str>| {
        let mut r = Request::builder().method("POST").uri(uri).header("content-type", "application/json");
        if let Some(a) = auth {
            r = r.header("x-api-key", a);
        }
        r.body(Body::from(body.to_string())).unwrap()
    };
    let (_, _, b) = raw(&state, post("/api/subsonic", json!({"enabled": true}), None)).await;
    let v: Value = serde_json::from_slice(&b).unwrap();
    let password = v["password"].as_str().unwrap().to_string();
    assert_eq!(password.len(), 23);
    let ping = |p: &str| get(&format!("/rest/ping.view?u=sonic&p={p}&f=json"));
    let (_, h, b) = raw(&state, ping(&password)).await;
    assert!(String::from_utf8_lossy(&b).contains("\"status\":\"ok\""));
    assert_eq!(h[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");

    // Neither the config nor an API key reveals it, and saving the config keeps it.
    let (_, _, cfg) = raw(&state, get("/api/config")).await;
    let (_, _, backup) = raw(&state, get("/api/backup/export")).await;
    for b in [&cfg, &backup] {
        assert!(!String::from_utf8_lossy(b).contains(&password));
    }
    raw(&state, post("/api/config", serde_json::from_slice(&cfg).unwrap(), None)).await;
    assert_eq!(state.config.read().unwrap().subsonic.password, password);
    let (_, _, b) = raw(&state, post("/api/keys", json!({"name": "k"}), None)).await;
    let key = serde_json::from_slice::<Value>(&b).unwrap()["key"].as_str().unwrap().to_string();
    raw(&state, post("/api/auth/pin", json!({"current_pin": "", "new_pin": "1"}), None)).await;
    assert_eq!(raw(&state, get("/api/subsonic")).await.0, 401);
    assert_eq!(raw(&state, post("/api/subsonic", json!({}), Some(&key))).await.0, 403);
    // The app password in turn opens nothing but /rest.
    let status = Request::builder().uri("/api/status").header("x-api-key", &password);
    assert_eq!(raw(&state, status.body(Body::empty()).unwrap()).await.0, 401);

    raw(&state, ping("wrong")).await;
    let old = password;
    state.config.write().unwrap().pin_hash = None;
    raw(&state, post("/api/subsonic", json!({"new_password": true}), None)).await;
    let (_, _, b) = raw(&state, ping(&old)).await;
    assert!(String::from_utf8_lossy(&b).contains("\"code\":40"));
}

#[tokio::test]
async fn browsing_searching_and_lists() {
    let tmp = TempDir::new().unwrap();
    let state = library(&tmp).await;
    let v = ok(&state, "getArtists").await;
    let index = &v["artists"]["index"];
    assert_eq!(names(index, "name"), ["B", "P"], "articles are ignored for sorting");
    let beatles = &index[0]["artist"][0];
    assert_eq!((beatles["name"].as_str(), beatles["albumCount"].as_i64()), (Some("The Beatles"), Some(2)));

    let v = ok(&state, &format!("getArtist?id={}", beatles["id"].as_str().unwrap())).await;
    assert_eq!(names(&v["artist"]["album"], "name"), ["Abbey Road", "Help!"]);
    let help = v["artist"]["album"][1]["id"].as_str().unwrap().to_string();
    let v = ok(&state, &format!("getAlbum?id={help}")).await;
    assert_eq!(names(&v["album"]["song"], "title"), ["Help", "Yesterday"], "playing order");
    let s = &v["album"]["song"][0];
    assert_eq!(s["albumId"], help.as_str());
    assert_eq!((s["suffix"].as_str(), s["contentType"].as_str()), (Some("mp3"), Some("audio/mpeg")));
    assert!(s.get("bitDepth").is_none(), "meaningless for MP3");
    assert_eq!(s["path"], "The Beatles/Help!/01 Help.mp3");
    let v = ok(&state, &format!("getMusicDirectory?id={help}")).await;
    assert_eq!(v["directory"]["child"].as_array().unwrap().len(), 2);

    for (query, want) in [
        ("type=alphabeticalByName", vec!["Abbey Road", "Dummy", "Help!"]),
        ("type=alphabeticalByArtist", vec!["Abbey Road", "Help!", "Dummy"]),
        ("type=byYear&fromYear=1970&toYear=1960", vec!["Abbey Road", "Help!"]),
        ("type=alphabeticalByName&size=1&offset=1", vec!["Dummy"]),
        ("type=frequent", vec![]),
        ("type=starred", vec![]),
        ("type=byGenre&genre=rock%20%26%20pop&size=500", vec!["Abbey Road", "Dummy", "Help!"]),
    ] {
        let v = ok(&state, &format!("getAlbumList2?{query}")).await;
        assert_eq!(names(&v["albumList2"]["album"], "name"), want, "{query}");
    }

    let v = ok(&state, "search3?query=beatles+help&songCount=5").await;
    assert_eq!(names(&v["searchResult3"]["album"], "name"), ["Help!"]);
    assert_eq!(v["searchResult3"]["song"].as_array().unwrap().len(), 2);
    let mut synced = Vec::new();
    for offset in [0, 3, 6] {
        let v = ok(&state, &format!("search3?query=%22%22&songCount=3&songOffset={offset}")).await;
        synced.extend(names(&v["searchResult3"]["song"], "id"));
    }
    synced.dedup();
    assert_eq!(synced.len(), 4, "paging with an empty query returns every song once");

    assert_eq!(error_code(&state, "getAlbum?id=al-1").await, 70);
    assert_eq!(error_code(&state, "getAlbum").await, 10);
    assert_eq!(error_code(&state, "star?id=1").await, 0);
    let (_, h, xml) = raw(&state, get("/rest/getGenres.view?u=sonic&p=sesame")).await;
    assert_eq!(h[header::CONTENT_TYPE], "text/xml; charset=utf-8");
    let xml = String::from_utf8_lossy(&xml).to_string();
    assert!(xml.contains("<genre albumCount=\"3\" songCount=\"4\">Rock &amp; Pop</genre>"), "{xml}");
}

#[tokio::test]
async fn streaming_is_bit_exact_and_only_reported_plays_count() {
    let tmp = TempDir::new().unwrap();
    let state = library(&tmp).await;
    {
        let c = &mut state.config.write().unwrap().integrations;
        c.listenbrainz_enabled = true;
        c.listenbrainz_token = "t".into();
    }
    let track = state.index.load().tracks[0].clone();
    let original = fs::read(&track.path).unwrap();
    let uri = |ep: &str| format!("/rest/{ep}?id={}&apiKey=sesame&c=Tester", track.id);
    let (s, h, b) = raw(&state, get(&uri("stream"))).await;
    assert_eq!((s, &b[..]), (StatusCode::OK, &original[..]));
    assert!(!h.contains_key("contentfeatures.dlna.org"));
    let part = Request::builder().uri(uri("download")).header(header::RANGE, "bytes=10-19");
    let (s, _, b) = raw(&state, part.body(Body::empty()).unwrap()).await;
    assert_eq!((s, &b[..]), (StatusCode::PARTIAL_CONTENT, &original[10..20]));
    let sessions = state.shared.playback.sessions();
    assert_eq!((sessions[0].user_agent.as_str(), sessions[0].self_reporting), ("Tester", true));

    let plays = |v: Value| v["song"]["playCount"].as_i64().unwrap();
    let id = track.id;
    assert_eq!(plays(ok(&state, &format!("getSong?id={id}")).await), 0);
    ok(&state, &format!("scrobble?id={id}&submission=false")).await;
    assert_eq!(plays(ok(&state, &format!("getSong?id={id}")).await), 0);
    ok(&state, &format!("scrobble?id={id}&time=1700000002000")).await;
    ok(&state, &format!("scrobble?id={id}&time=1600000000000")).await; // late offline report
    let v = ok(&state, &format!("getSong?id={id}")).await;
    assert_eq!(v["song"]["played"], "2023-11-14T22:13:22Z");
    assert_eq!(plays(v), 2);
    let queue = state.store.queued_scrobbles().unwrap();
    assert_eq!(queue.iter().map(|q| q.1.listened_at).collect::<Vec<_>>(), [1_700_000_002, 1_600_000_000]);
    let v = ok(&state, "getAlbumList2?type=recent").await;
    assert_eq!(v["albumList2"]["album"].as_array().unwrap().len(), 1);
    assert_eq!(error_code(&state, "scrobble?id=5").await, 70);
    assert_eq!(raw(&state, get("/rest/stream?id=5&apiKey=sesame")).await.0, 404);
}

#[cfg(unix)]
#[tokio::test]
async fn transcoding_follows_the_apps_limits() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new().unwrap();
    let state = library(&tmp).await;
    let fake = tmp.path().join("ffmpeg");
    fs::write(&fake, "#!/bin/sh\necho \"$@\"\n").unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    state.config.write().unwrap().ffmpeg_path = fake.to_string_lossy().to_string();
    let id = state.index.load().tracks[0].id;
    let mut run = Vec::new();
    for q in ["", "maxBitRate=320", "format=raw&maxBitRate=64", "format=mp3", "maxBitRate=96", "format=opus&maxBitRate=64", "timeOffset=30", "format=flac"] {
        let (_, h, b) = raw(&state, get(&format!("/rest/stream?id={id}&apiKey=sesame&{q}"))).await;
        let args = String::from_utf8_lossy(&b[..b.len().min(400)]).to_string();
        let transcoded = args.contains("-hide_banner").then_some(args);
        run.push((q, h[header::CONTENT_TYPE].to_str().unwrap().to_string(), transcoded));
    }
    for (q, mime, args) in &run[..4] {
        assert_eq!((mime.as_str(), args), ("audio/mpeg", &None), "{q}: the original already fits");
    }
    let args = |i: usize| run[i].2.as_deref().unwrap();
    assert!(args(4).contains("libmp3lame -b:a 96k"));
    assert!(args(5).contains("libmp3lame -b:a 64k") && run[5].1 == "audio/mpeg");
    assert!(args(6).contains("-ss 30 -i") && args(6).contains("libmp3lame"));
    assert!(args(7).contains("-c:a flac") && run[7].1 == "audio/flac");

    // QTS builds of FFmpeg lack some decoders: no output, just an error exit.
    fs::write(&fake, "#!/bin/sh\nexit 1\n").unwrap();
    let original = fs::read(&state.index.load().tracks[0].path).unwrap();
    let (s, h, b) = raw(&state, get(&format!("/rest/stream?id={id}&apiKey=sesame&format=flac"))).await;
    assert_eq!((s, h[header::CONTENT_TYPE].to_str().unwrap()), (StatusCode::OK, "audio/mpeg"));
    assert_eq!(b, original, "the original is better than silence");
}

#[tokio::test]
async fn app_playlists_are_editable_persistent_and_visible_to_upnp() {
    let tmp = TempDir::new().unwrap();
    let state = library(&tmp).await;
    let m3u = tmp.path().join("Music/Mine.m3u");
    fs::write(&m3u, "Portishead/Dummy/01 Roads.mp3\n").unwrap();
    state.trigger_scan(false).await.unwrap();
    let ids: Vec<String> = state.index.load().tracks.iter().map(|t| t.id.to_string()).collect();

    let v = ok(&state, &format!("createPlaylist?name=Road%20trip&songId={}&songId={}&songId={}", ids[0], ids[1], ids[0])).await;
    let id = v["playlist"]["id"].as_str().unwrap().to_string();
    assert_eq!(v["playlist"]["songCount"], 3);
    let before = state.play_counters.system_update_id();
    ok(&state, &format!("updatePlaylist?playlistId={id}&name=Renamed&comment=Hi&songIndexToRemove=0&songIdToAdd={}", ids[3])).await;
    assert!(state.play_counters.system_update_id() > before, "UPnP players are told");
    let v = ok(&state, &format!("getPlaylist?id={id}")).await;
    assert_eq!(names(&v["playlist"]["entry"], "id"), [&ids[1], &ids[0], &ids[3]].map(|s| s.to_string()));
    assert_eq!((v["playlist"]["name"].as_str(), v["playlist"]["comment"].as_str()), (Some("Renamed"), Some("Hi")));

    let v = ok(&state, "getPlaylists").await;
    let lists = &v["playlists"]["playlist"];
    assert_eq!(names(lists, "name"), ["Mine", "Renamed"]);
    assert_eq!((&lists[0]["readonly"], &lists[1]["readonly"]), (&json!(true), &json!(false)));
    let mine = lists[0]["id"].as_str().unwrap();
    assert_eq!(error_code(&state, &format!("deletePlaylist?id={mine}")).await, 50);
    assert_eq!(error_code(&state, &format!("updatePlaylist?playlistId={mine}&name=x")).await, 50);
    assert!(m3u.exists());

    // Survives rescans, restarts and a temporarily missing track.
    state.trigger_scan(true).await.unwrap();
    let state = restart(state, &tmp).await;
    let gone = PathBuf::from(state.index.load().get_track(ids[1].parse().unwrap()).unwrap().path.clone());
    let parked = tmp.path().join("parked.mp3");
    fs::rename(&gone, &parked).unwrap();
    state.trigger_scan(false).await.unwrap();
    ok(&state, &format!("updatePlaylist?playlistId={id}&songIndexToRemove=0")).await; // removes ids[0]
    fs::rename(&parked, &gone).unwrap();
    state.trigger_scan(false).await.unwrap();
    let v = ok(&state, &format!("getPlaylist?id={id}")).await;
    assert_eq!(names(&v["playlist"]["entry"], "id"), [ids[1].clone(), ids[3].clone()]);

    ok(&state, &format!("deletePlaylist?id={id}")).await;
    assert_eq!(state.index.load().playlists.len(), 1);
    let v = ok(&state, "createPlaylist?name=Empty").await;
    assert_eq!(v["playlist"]["songCount"], 0);
}

#[tokio::test]
async fn folder_rescan_updates_only_what_changed() {
    let tmp = TempDir::new().unwrap();
    let state = library(&tmp).await;
    let root = tmp.path().join("Music");
    let titles = |s: &AppState| s.index.load().tracks.iter().map(|t| t.title.clone()).collect::<Vec<_>>();
    let shallow = |p: &Path| DirtyFolder { path: p.to_path_buf(), recursive: false };
    let deep = |p: &Path| DirtyFolder { path: p.to_path_buf(), recursive: true };
    let roads = state.index.load().tracks[0].clone();
    assert_eq!(roads.title, "Roads");
    state.record_track_play(roads.id, &roads.path);
    let dummy = root.join("Portishead/Dummy");

    // Untouched folder: nothing is published.
    let id = state.play_counters.system_update_id();
    state.rescan_folders(vec![shallow(&dummy)]).await.unwrap();
    assert_eq!(state.play_counters.system_update_id(), id);

    song(tmp.path(), "Portishead", "Dummy", 2, "Sour Times", "1994");
    // A change elsewhere is not picked up, which proves the scan was limited to the folder.
    let help = song(tmp.path(), "The Beatles", "Help!", 3, "Ticket to Ride", "1965");
    state.rescan_folders(vec![shallow(&dummy)]).await.unwrap();
    assert_eq!(titles(&state), ["Roads", "Sour Times", "Come Together", "Help", "Yesterday"]);
    state.rescan_folders(vec![shallow(help.parent().unwrap())]).await.unwrap();
    assert_eq!(titles(&state).len(), 6);

    // Playlist in a changed folder, then a renamed album and a deleted artist.
    fs::write(dummy.join("d.m3u"), "02 Sour Times.mp3\n").unwrap();
    state.rescan_folders(vec![shallow(&dummy)]).await.unwrap();
    assert_eq!(state.index.load().playlists.len(), 1);
    let renamed = root.join("Portishead/Dummy (1994)");
    fs::rename(&dummy, &renamed).unwrap();
    state.rescan_folders(vec![deep(&dummy), deep(&renamed)]).await.unwrap();
    assert_eq!(titles(&state).len(), 6);
    assert!(state.index.load().tracks[0].path.contains("Dummy (1994)"));
    fs::remove_dir_all(root.join("The Beatles")).unwrap();
    state.rescan_folders(vec![deep(&root.join("The Beatles"))]).await.unwrap();
    assert_eq!(titles(&state), ["Roads", "Sour Times"]);

    // What was stored equals what a restart and a complete scan see.
    fs::rename(&renamed, &dummy).unwrap();
    state.rescan_folders(vec![deep(&dummy), deep(&renamed)]).await.unwrap();
    assert_eq!(state.index.load().tracks[0].play_count, 1, "history follows the path back");
    let live = serde_json::to_value(&*state.index.load().tracks).unwrap();
    let state = restart(state, &tmp).await;
    assert_eq!(serde_json::to_value(&*state.index.load().tracks).unwrap(), live);
    state.trigger_scan(false).await.unwrap();
    assert_eq!(serde_json::to_value(&*state.index.load().tracks).unwrap(), live);
}

#[test]
fn irrelevant_file_events_do_not_cause_rescans() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("notes.txt"), "x").unwrap();
    fs::write(dir.join("a.flac"), "x").unwrap();
    fs::create_dir_all(dir.join(".@__thumb")).unwrap();
    fs::write(dir.join(".@__thumb/default.jpg"), "x").unwrap();
    assert!(dirty_folders_for(&dir.join("notes.txt")).is_empty());
    assert!(dirty_folders_for(&dir.join(".@__thumb/default.jpg")).is_empty());
    let one = |p: &Path, recursive| DirtyFolder { path: p.to_path_buf(), recursive };
    assert_eq!(dirty_folders_for(&dir.join("a.flac")), [one(dir, false)]);
    assert_eq!(dirty_folders_for(dir), [one(dir, true)]);
    assert_eq!(dirty_folders_for(&dir.join("Gone")), [one(&dir.join("Gone"), true)]);
}

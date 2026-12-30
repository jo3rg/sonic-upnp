use crate::browse::{parse_browse_tree, serialize_browse_tree};
use crate::config::{AppConfig, ConfigPaths, DEFAULT_BROWSE_TREE_TEXT};
use crate::integrations::Shared;
use crate::index::{LibraryIndex, LivePlayCounters};
use crate::model::{BrowseTreeNode, ControlPointRecord, Playlist, ScanStatus, Track};
use crate::playlists::{ManagedPlaylist, merge_managed};
use crate::radio::{RadioStation, fetch_radio_browser_top, fetch_tunein_presets};
use crate::scanner::{self, DirtyFolder};
use crate::store::LibraryStore;
use anyhow::{Result, bail};
use arc_swap::ArcSwap;
use chrono::Utc;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::time::{Duration, timeout};
use tracing::{error, info};

#[derive(Debug, Clone)]
pub struct GenaSubscriber {
    pub sid: String,
    pub callback_url: String,
    pub seq: u32,
    pub expires_at: i64,
}

/// What the published playlists are made of. Its lock serialises index updates, so a finishing scan
/// and a playlist edit cannot overwrite each other.
#[derive(Default)]
struct PlaylistSources {
    /// Known after the first scan in this process.
    files: Option<Vec<PathBuf>>,
    scanned: Vec<Playlist>,
}

pub struct AppState {
    pub paths: ConfigPaths,
    pub config: RwLock<AppConfig>,
    pub browse_tree: RwLock<Vec<BrowseTreeNode>>,
    pub browse_tree_raw: RwLock<String>,
    pub store: Arc<LibraryStore>,
    pub index: ArcSwap<LibraryIndex>,
    pub play_counters: Arc<LivePlayCounters>,
    pub scan_status: Arc<Mutex<ScanStatus>>,
    pub indexing_errors: RwLock<Vec<String>>,
    pub control_points: RwLock<HashMap<String, ControlPointRecord>>,
    pub radio_browser_cache: RwLock<Vec<RadioStation>>,
    pub tunein_cache: RwLock<Vec<RadioStation>>,
    pub gena_subscribers: RwLock<HashMap<String, GenaSubscriber>>,
    pub watch_reload_tx: tokio::sync::watch::Sender<u64>,
    pub scan_lock: tokio::sync::Mutex<()>,
    playlists: Mutex<PlaylistSources>,
    /// Limits how many covers are decoded and resized at the same time.
    pub artwork_slots: tokio::sync::Semaphore,
    pub started_at: String,
    /// Playback tracking and integrations, common to all instances in this process.
    pub shared: Arc<Shared>,
    pub lan_ip: String,
}

impl AppState {
    pub fn initialize(paths: ConfigPaths) -> Result<Arc<Self>> {
        Self::initialize_with(paths, Arc::default())
    }

    pub fn initialize_with(paths: ConfigPaths, shared: Arc<Shared>) -> Result<Arc<Self>> {
        paths.ensure_dirs()?;
        let cfg = paths.load_config()?;
        let tree_raw = paths.load_browse_tree_text()?;
        let tree = parse_browse_tree(&tree_raw);
        let store = Arc::new(LibraryStore::open(&paths.db_file, &paths.art_dir)?);

        let cached_map = store.load_all_tracks().unwrap_or_default();
        let mut tracks: Vec<_> = cached_map.into_values().collect();
        tracks.sort_by(|a, b| a.path.cmp(&b.path));
        let playlists = store.load_playlists().unwrap_or_default();
        let update_id = store.get_system_update_id().unwrap_or(1);
        let art_count = store.count_artwork_files();
        let idx = LibraryIndex::build(tracks, Vec::new(), update_id, art_count);
        let merged = merge_managed(&paths.playlists_dir, &playlists, &idx);
        let idx = idx.with_playlists(merged, update_id);

        let lan_ip = detect_lan_ip();
        info!(
            "Loaded {} cached tracks ({} albums) from redb; LAN IP = {}",
            idx.stats.tracks, idx.stats.albums, lan_ip
        );

        Ok(Arc::new(Self {
            paths,
            config: RwLock::new(cfg),
            browse_tree: RwLock::new(tree),
            browse_tree_raw: RwLock::new(tree_raw),
            store,
            index: ArcSwap::from_pointee(idx),
            play_counters: Arc::new(LivePlayCounters::new(update_id)),
            scan_status: Arc::new(Mutex::new(ScanStatus::default())),
            indexing_errors: RwLock::new(Vec::new()),
            control_points: RwLock::new(HashMap::new()),
            radio_browser_cache: RwLock::new(Vec::new()),
            tunein_cache: RwLock::new(Vec::new()),
            gena_subscribers: RwLock::new(HashMap::new()),
            watch_reload_tx: tokio::sync::watch::channel(0u64).0,
            scan_lock: tokio::sync::Mutex::new(()),
            artwork_slots: tokio::sync::Semaphore::new(2),
            playlists: Mutex::new(PlaylistSources {
                files: None,
                scanned: playlists,
            }),
            started_at: Utc::now().to_rfc3339(),
            shared,
            lan_ip,
        }))
    }

    pub async fn trigger_scan(self: &Arc<Self>, full_rescan: bool) -> Result<()> {
        let Ok(_guard) = self.scan_lock.try_lock() else {
            return Ok(());
        };
        let cfg = self.config.read().unwrap().clone();
        let store = self.store.clone();
        let status = self.scan_status.clone();

        let res = tokio::task::spawn_blocking(move || {
            scanner::run_scan(&cfg, &store, full_rescan, &status)
        })
        .await?;

        match res {
            Ok(out) => {
                let mut sources = self.playlists.lock().unwrap();
                let next_id = self
                    .store
                    .save_scan_snapshot(&out.tracks, &out.playlists)
                    .unwrap_or_else(|_| self.play_counters.system_update_id().wrapping_add(1));
                *sources = PlaylistSources {
                    files: Some(out.playlist_files),
                    scanned: out.playlists,
                };
                let track_count = out.tracks.len();
                self.publish_tracks(out.tracks, &sources, next_id);
                info!(
                    "Scan ({}) complete in {} ms: {} tracks ({} scanned, {} cached, {} errors)",
                    if full_rescan { "full" } else { "incremental" },
                    out.duration_ms,
                    track_count,
                    out.scanned_count,
                    out.cached_count,
                    out.errors.len()
                );
                self.shared.emit(
                    "scan.completed",
                    serde_json::json!({
                        "mode": if full_rescan { "full" } else { "incremental" },
                        "tracks": track_count,
                        "albums": self.index.load().stats.albums,
                        "scanned": out.scanned_count,
                        "cached": out.cached_count,
                        "errors": out.errors.len(),
                        "duration_ms": out.duration_ms,
                    }),
                );
                *self.indexing_errors.write().unwrap() = out.errors;
                Ok(())
            }
            Err(e) => {
                self.scan_failed(&e);
                Err(e)
            }
        }
    }

    fn scan_failed(&self, e: &anyhow::Error) {
        error!("Scan failed: {e:#}");
        self.shared
            .emit("scan.failed", serde_json::json!({ "error": e.to_string() }));
        let mut st = self.scan_status.lock().unwrap();
        st.scanning = false;
        st.last_error = Some(e.to_string());
    }

    /// Pick up changes in single folders. Waits for a running scan instead of dropping the change.
    pub async fn rescan_folders(self: &Arc<Self>, mut dirty: Vec<DirtyFolder>) -> Result<()> {
        let guard = self.scan_lock.lock().await;
        let files = self.playlists.lock().unwrap().files.clone();
        let Some(files) = files else {
            drop(guard);
            return self.trigger_scan(false).await;
        };
        let index = self.index.load_full();
        dirty.retain(|d| {
            d.path.exists()
                || index.tracks.iter().any(|t| Path::new(&t.path).starts_with(&d.path))
                || files.iter().any(|f| f.starts_with(&d.path))
        });
        if dirty.is_empty() {
            return Ok(());
        }
        let cfg = self.config.read().unwrap().clone();
        let store = self.store.clone();
        let status = self.scan_status.clone();
        let old_errors = self.indexing_errors.read().unwrap().clone();
        let folders = dirty.len();
        let out = tokio::task::spawn_blocking(move || {
            scanner::run_folder_scan(
                &cfg, &store, &status, &index.tracks, &files, &old_errors, &dirty,
            )
        })
        .await?;
        let mut sources = self.playlists.lock().unwrap();
        *self.indexing_errors.write().unwrap() = out.errors;
        sources.files = Some(out.playlist_files);
        if out.changed.is_empty() && out.removed.is_empty() && out.playlists == sources.scanned {
            return Ok(());
        }
        let changed: Vec<_> =
            out.tracks.iter().filter(|t| out.changed.contains(&t.path)).collect();
        let next_id = match self.store.save_changes(&changed, &out.removed, &out.playlists) {
            Ok(id) => id,
            Err(e) => {
                self.scan_failed(&e);
                return Err(e);
            }
        };
        sources.scanned = out.playlists;
        let track_count = out.tracks.len();
        self.publish_tracks(out.tracks, &sources, next_id);
        info!(
            "Rescanned {folders} folder(s) in {} ms: {} files read, {} removed, {track_count} tracks",
            out.duration_ms,
            out.scanned_count,
            out.removed.len(),
        );
        self.shared.emit(
            "scan.completed",
            serde_json::json!({
                "mode": "folder",
                "tracks": track_count,
                "albums": self.index.load().stats.albums,
                "scanned": out.scanned_count,
                "removed": out.removed.len(),
                "errors": self.indexing_errors.read().unwrap().len(),
                "duration_ms": out.duration_ms,
            }),
        );
        Ok(())
    }

    fn publish_tracks(
        self: &Arc<Self>,
        tracks: Vec<Track>,
        sources: &PlaylistSources,
        update_id: u32,
    ) {
        let art_count = self.store.count_artwork_files();
        let index = LibraryIndex::build(tracks, Vec::new(), update_id, art_count);
        self.publish(&index, sources, update_id);
    }

    /// Swap in `index` with current playlists and tell UPnP subscribers about it.
    fn publish(self: &Arc<Self>, index: &LibraryIndex, sources: &PlaylistSources, update_id: u32) {
        let playlists = merge_managed(&self.paths.playlists_dir, &sources.scanned, index);
        self.index.store(Arc::new(index.with_playlists(playlists, update_id)));
        self.play_counters.set_system_update_id(update_id);
        let st = self.clone();
        tokio::spawn(async move {
            st.notify_gena_subscribers(update_id).await;
        });
    }

    /// Playlists created by apps can be changed; files on the music share are read-only.
    pub fn is_managed_playlist(&self, playlist: &Playlist) -> bool {
        Path::new(&playlist.path).parent() == Some(&self.paths.playlists_dir)
    }

    pub fn create_playlist(
        self: &Arc<Self>,
        name: &str,
        change: impl FnOnce(&mut ManagedPlaylist, &LibraryIndex),
    ) -> Result<String> {
        let mut playlist = ManagedPlaylist::new(&self.paths.playlists_dir, name);
        self.change_playlists(|index| {
            change(&mut playlist, index);
            playlist.write()
        })?;
        Ok(playlist.path())
    }

    pub fn edit_playlist(
        self: &Arc<Self>,
        playlist: &Playlist,
        change: impl FnOnce(&mut ManagedPlaylist, &LibraryIndex),
    ) -> Result<()> {
        self.check_managed(playlist)?;
        self.change_playlists(|index| {
            let mut p = ManagedPlaylist::read(Path::new(&playlist.path))?;
            change(&mut p, index);
            p.write()
        })
    }

    pub fn delete_playlist(self: &Arc<Self>, playlist: &Playlist) -> Result<()> {
        self.check_managed(playlist)?;
        self.change_playlists(|_| Ok(std::fs::remove_file(&playlist.path)?))
    }

    fn check_managed(&self, playlist: &Playlist) -> Result<()> {
        if !self.is_managed_playlist(playlist) {
            bail!("“{}” is a file on the music share and read-only here", playlist.name);
        }
        Ok(())
    }

    fn change_playlists(
        self: &Arc<Self>,
        write: impl FnOnce(&LibraryIndex) -> Result<()>,
    ) -> Result<()> {
        let sources = self.playlists.lock().unwrap();
        let index = self.index.load_full();
        write(&index)?;
        let next_id = self.store.next_update_id()?;
        self.publish(&index, &sources, next_id);
        Ok(())
    }

    pub async fn refresh_radio_browser(self: &Arc<Self>) {
        let (enabled, country, tunein_user) = {
            let cfg = self.config.read().unwrap();
            (
                cfg.enable_radio_browser,
                cfg.radio_browser_country.clone(),
                cfg.tunein_username.clone(),
            )
        };
        if enabled {
            let stations = fetch_radio_browser_top(&country, 50).await;
            if !stations.is_empty() {
                *self.radio_browser_cache.write().unwrap() = stations;
            }
        }
        if !tunein_user.trim().is_empty() {
            let presets = fetch_tunein_presets(&tunein_user).await;
            *self.tunein_cache.write().unwrap() = presets;
        }
    }

    pub fn add_gena_subscriber(&self, sid: String, callback_url: String) {
        let now = Utc::now().timestamp();
        if let Ok(mut map) = self.gena_subscribers.write() {
            map.retain(|_, s| s.expires_at > now);
            map.insert(
                sid.clone(),
                GenaSubscriber {
                    sid,
                    callback_url,
                    seq: 0,
                    expires_at: now + 1800,
                },
            );
        }
    }

    pub fn remove_gena_subscriber(&self, sid: &str) {
        if let Ok(mut map) = self.gena_subscribers.write() {
            map.remove(sid);
        }
    }

    pub async fn notify_gena_subscribers(&self, system_update_id: u32) {
        let now = Utc::now().timestamp();
        let subs: Vec<GenaSubscriber> = {
            let Ok(mut map) = self.gena_subscribers.write() else {
                return;
            };
            map.retain(|_, s| s.expires_at > now);
            map.values_mut()
                .map(|s| {
                    let cur = s.clone();
                    s.seq = s.seq.wrapping_add(1);
                    cur
                })
                .collect()
        };
        for sub in subs {
            let _ = send_gena_notify(&sub.callback_url, &sub.sid, sub.seq, system_update_id).await;
        }
    }

    pub fn record_control_point(&self, ip: &str, user_agent: &str) {
        let key = format!("{ip}|{user_agent}");
        let now = Utc::now().to_rfc3339();
        if let Ok(mut map) = self.control_points.write() {
            let entry = map.entry(key).or_insert_with(|| ControlPointRecord {
                ip: ip.to_string(),
                user_agent: if user_agent.is_empty() {
                    "(no User-Agent)".to_string()
                } else {
                    user_agent.to_string()
                },
                last_seen: now.clone(),
                requests: 0,
            });
            entry.last_seen = now;
            entry.requests += 1;
            if map.len() > 256 {
                let oldest = map
                    .iter()
                    .min_by(|a, b| a.1.last_seen.cmp(&b.1.last_seen))
                    .map(|(k, _)| k.clone());
                if let Some(k) = oldest {
                    map.remove(&k);
                }
            }
        }
    }

    pub fn record_track_play(&self, track_id: u64, path: &str) {
        self.record_track_play_at(track_id, path, Utc::now().timestamp());
    }

    pub fn record_track_play_at(&self, track_id: u64, path: &str, played_at: i64) {
        if let Ok((cnt, ts)) = self.store.record_play(path, played_at) {
            self.play_counters.record(track_id, cnt, ts);
        }
    }

    /// Change the config and persist it; the live config is untouched if saving fails.
    pub fn update_config(&self, change: impl FnOnce(&mut AppConfig)) -> Result<()> {
        let mut cfg = self.config.write().unwrap();
        let mut next = cfg.clone();
        change(&mut next);
        self.paths.save_config(&next)?;
        *cfg = next;
        Ok(())
    }

    pub fn update_browse_tree_text(&self, text: &str) -> Result<()> {
        let parsed = parse_browse_tree(text);
        let normalized = serialize_browse_tree(&parsed);
        self.paths.save_browse_tree_text(&normalized)?;
        *self.browse_tree.write().unwrap() = parsed;
        *self.browse_tree_raw.write().unwrap() = normalized;
        Ok(())
    }

    pub fn reset_browse_tree_defaults(&self) -> Result<String> {
        self.update_browse_tree_text(DEFAULT_BROWSE_TREE_TEXT)?;
        Ok(self.browse_tree_raw.read().unwrap().clone())
    }
}

async fn send_gena_notify(callback_url: &str, sid: &str, seq: u32, update_id: u32) -> Result<()> {
    let trimmed = callback_url.trim().trim_start_matches('<').trim_end_matches('>');
    let rest = trimmed.strip_prefix("http://").unwrap_or(trimmed);
    let (host_port, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().unwrap_or(80)),
        None => (host_port, 80),
    };
    let body = format!(
        r#"<?xml version="1.0" encoding="utf-8"?><e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><SystemUpdateID>{update_id}</SystemUpdateID></e:property></e:propertyset>"#
    );
    let req = format!(
        "NOTIFY {path} HTTP/1.1\r\nHOST: {host}:{port}\r\nCONTENT-TYPE: text/xml; charset=\"utf-8\"\r\nNT: upnp:event\r\nNTS: upnp:propchange\r\nSID: {sid}\r\nSEQ: {seq}\r\nCONTENT-LENGTH: {}\r\nCONNECTION: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = timeout(Duration::from_secs(2), TcpStream::connect((host, port))).await??;
    stream.write_all(req.as_bytes()).await?;
    Ok(())
}

pub fn detect_lan_ip() -> String {
    if let Ok(ip) = std::env::var("SONIC_UPNP_ADVERTISE_IP") {
        if !ip.trim().is_empty() {
            return ip.trim().to_string();
        }
    }
    for target in ["192.168.1.1:80", "10.0.0.1:80", "8.8.8.8:80"] {
        if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(addr) = sock.local_addr() {
                    let ip = addr.ip();
                    if !ip.is_loopback() && !ip.is_unspecified() {
                        return ip.to_string();
                    }
                }
            }
        }
    }
    "127.0.0.1".to_string()
}

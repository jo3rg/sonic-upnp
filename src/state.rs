use crate::browse::{parse_browse_tree, serialize_browse_tree};
use crate::config::{AppConfig, ConfigPaths, DEFAULT_BROWSE_TREE_TEXT};
use crate::integrations::Shared;
use crate::index::{LibraryIndex, LivePlayCounters};
use crate::model::{BrowseTreeNode, ControlPointRecord, ScanStatus};
use crate::radio::{RadioStation, fetch_radio_browser_top, fetch_tunein_presets};
use crate::scanner;
use crate::store::LibraryStore;
use anyhow::Result;
use arc_swap::ArcSwap;
use chrono::Utc;
use std::collections::HashMap;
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
        let idx = LibraryIndex::build(tracks, playlists, update_id, art_count);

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
                let next_id = self
                    .store
                    .save_scan_snapshot(&out.tracks, &out.playlists)
                    .unwrap_or_else(|_| self.play_counters.system_update_id().wrapping_add(1));
                self.play_counters.set_system_update_id(next_id);
                let art_count = self.store.count_artwork_files();
                let new_idx = LibraryIndex::build(out.tracks, out.playlists, next_id, art_count);
                info!(
                    "Scan ({}) complete in {} ms: {} tracks ({} scanned, {} cached, {} errors)",
                    if full_rescan { "full" } else { "incremental" },
                    out.duration_ms,
                    new_idx.stats.tracks,
                    out.scanned_count,
                    out.cached_count,
                    out.errors.len()
                );
                self.shared.emit(
                    "scan.completed",
                    serde_json::json!({
                        "mode": if full_rescan { "full" } else { "incremental" },
                        "tracks": new_idx.stats.tracks,
                        "albums": new_idx.stats.albums,
                        "scanned": out.scanned_count,
                        "cached": out.cached_count,
                        "errors": out.errors.len(),
                        "duration_ms": out.duration_ms,
                    }),
                );
                self.index.store(Arc::new(new_idx));
                *self.indexing_errors.write().unwrap() = out.errors;
                // Push GENA SystemUpdateID NOTIFY to active UPnP subscribers
                let st = self.clone();
                tokio::spawn(async move {
                    st.notify_gena_subscribers(next_id).await;
                });
                Ok(())
            }
            Err(e) => {
                error!("Scan failed: {e:#}");
                self.shared
                    .emit("scan.failed", serde_json::json!({ "error": e.to_string() }));
                let mut st = self.scan_status.lock().unwrap();
                st.scanning = false;
                st.last_error = Some(e.to_string());
                Err(e)
            }
        }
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
        let now = Utc::now().timestamp();
        if let Ok((cnt, ts)) = self.store.record_play(path, now) {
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

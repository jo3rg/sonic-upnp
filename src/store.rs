use crate::config::hex_encode;
use crate::model::{Playlist, Track};
use crate::playback::TrackInfo;
use anyhow::{Context, Result};
use lru::LruCache;
use redb::{Database, ReadableTable, ReadableTableMetadata, TableDefinition};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const TRACKS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("tracks_v3");
const PLAY_HISTORY_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("play_history_v1");
const PLAYLISTS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("playlists_v1");
const META_TABLE: TableDefinition<&str, u64> = TableDefinition::new("meta_v1");

const SCROBBLE_QUEUE_TABLE: TableDefinition<u64, &[u8]> =
    TableDefinition::new("scrobble_queue_v1");
/// Oldest entries are dropped beyond this, e.g. when a service stays unreachable for months.
const MAX_QUEUED_SCROBBLES: u64 = 5_000;
/// Bounds RAM when an app fetches every cover of the library in one go.
const ART_CACHE_BYTES: usize = 24 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScrobbleService {
    ListenBrainz,
    LastFm,
}

/// A listen that still has to reach one service.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueuedScrobble {
    pub service: ScrobbleService,
    pub track: TrackInfo,
    pub listened_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlayHistory {
    pub added_at: i64,
    pub play_count: u32,
    pub last_played: Option<i64>,
}

/// Existing history always wins: plays may have been recorded while the scan was running.
fn ensure_history(table: &mut redb::Table<&str, &[u8]>, track: &Track) -> Result<()> {
    if table.get(track.path.as_str())?.is_none() {
        let hist = PlayHistory {
            added_at: track.added_at,
            play_count: track.play_count,
            last_played: track.last_played,
        };
        table.insert(track.path.as_str(), postcard::to_allocvec(&hist)?.as_slice())?;
    }
    Ok(())
}

fn bump_update_id(txn: &redb::WriteTransaction) -> Result<u32> {
    let mut table = txn.open_table(META_TABLE)?;
    let cur = table.get("system_update_id")?.map_or(0, |v| v.value());
    let next = (cur as u32).wrapping_add(1).max(1);
    table.insert("system_update_id", next as u64)?;
    Ok(next)
}

pub struct LibraryStore {
    db: Database,
    art_dir: PathBuf,
    art_lru: Mutex<ArtCache>,
}

struct ArtCache {
    entries: LruCache<String, (Vec<u8>, String)>,
    bytes: usize,
}

impl ArtCache {
    fn put(&mut self, key: String, value: (Vec<u8>, String)) {
        if value.0.len() > ART_CACHE_BYTES / 8 {
            return;
        }
        self.bytes += value.0.len();
        if let Some((_, (old, _))) = self.entries.push(key, value) {
            self.bytes -= old.len();
        }
        while self.bytes > ART_CACHE_BYTES {
            let Some((_, (old, _))) = self.entries.pop_lru() else {
                break;
            };
            self.bytes -= old.len();
        }
    }
}

impl LibraryStore {
    pub fn open(db_path: &Path, art_dir: &Path) -> Result<Self> {
        fs::create_dir_all(art_dir)?;
        let db = Database::create(db_path)
            .with_context(|| format!("failed to open redb database at {}", db_path.display()))?;
        {
            let write_txn = db.begin_write()?;
            let _ = write_txn.open_table(TRACKS_TABLE)?;
            let _ = write_txn.open_table(PLAY_HISTORY_TABLE)?;
            let _ = write_txn.open_table(PLAYLISTS_TABLE)?;
            let _ = write_txn.open_table(META_TABLE)?;
            let _ = write_txn.open_table(SCROBBLE_QUEUE_TABLE)?;
            write_txn.commit()?;
        }
        Ok(Self {
            db,
            art_dir: art_dir.to_path_buf(),
            art_lru: Mutex::new(ArtCache {
                entries: LruCache::new(NonZeroUsize::new(512).unwrap()),
                bytes: 0,
            }),
        })
    }

    pub fn load_all_tracks(&self) -> Result<HashMap<String, Track>> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(TRACKS_TABLE)?;
        let mut out = HashMap::new();
        for entry in table.iter()? {
            let (k, v) = entry?;
            if let Ok(track) = postcard::from_bytes::<Track>(v.value()) {
                out.insert(k.value().to_string(), track);
            }
        }
        Ok(out)
    }

    pub fn load_play_history(&self) -> Result<HashMap<String, PlayHistory>> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(PLAY_HISTORY_TABLE)?;
        let mut out = HashMap::new();
        for entry in table.iter()? {
            let (k, v) = entry?;
            if let Ok(hist) = postcard::from_bytes::<PlayHistory>(v.value()) {
                out.insert(k.value().to_string(), hist);
            }
        }
        Ok(out)
    }

    pub fn load_playlists(&self) -> Result<Vec<Playlist>> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(PLAYLISTS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_, v) = entry?;
            if let Ok(pl) = postcard::from_bytes::<Playlist>(v.value()) {
                out.push(pl);
            }
        }
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        Ok(out)
    }

    pub fn save_scan_snapshot(&self, tracks: &[Track], playlists: &[Playlist]) -> Result<u32> {
        let write_txn = self.db.begin_write()?;
        let next_update_id;
        {
            let _ = write_txn.delete_table(TRACKS_TABLE);
            let mut t_table = write_txn.open_table(TRACKS_TABLE)?;
            let mut h_table = write_txn.open_table(PLAY_HISTORY_TABLE)?;

            for track in tracks {
                let bytes = postcard::to_allocvec(track)?;
                t_table.insert(track.path.as_str(), bytes.as_slice())?;
                ensure_history(&mut h_table, track)?;
            }

            let _ = write_txn.delete_table(PLAYLISTS_TABLE);
            let mut p_table = write_txn.open_table(PLAYLISTS_TABLE)?;
            for pl in playlists {
                let bytes = postcard::to_allocvec(pl)?;
                p_table.insert(pl.path.as_str(), bytes.as_slice())?;
            }

            next_update_id = bump_update_id(&write_txn)?;
        }
        write_txn.commit()?;
        Ok(next_update_id)
    }

    /// Persist a folder rescan without rewriting the rest of the library.
    pub fn save_changes(
        &self,
        changed: &[&Track],
        removed: &[String],
        playlists: &[Playlist],
    ) -> Result<u32> {
        let write_txn = self.db.begin_write()?;
        let next_update_id;
        {
            let mut t_table = write_txn.open_table(TRACKS_TABLE)?;
            let mut h_table = write_txn.open_table(PLAY_HISTORY_TABLE)?;
            for path in removed {
                t_table.remove(path.as_str())?;
            }
            for track in changed {
                let bytes = postcard::to_allocvec(track)?;
                t_table.insert(track.path.as_str(), bytes.as_slice())?;
                ensure_history(&mut h_table, track)?;
            }
            let _ = write_txn.delete_table(PLAYLISTS_TABLE);
            let mut p_table = write_txn.open_table(PLAYLISTS_TABLE)?;
            for pl in playlists {
                p_table.insert(pl.path.as_str(), postcard::to_allocvec(pl)?.as_slice())?;
            }
            next_update_id = bump_update_id(&write_txn)?;
        }
        write_txn.commit()?;
        Ok(next_update_id)
    }

    pub fn next_update_id(&self) -> Result<u32> {
        let write_txn = self.db.begin_write()?;
        let id = bump_update_id(&write_txn)?;
        write_txn.commit()?;
        Ok(id)
    }

    pub fn get_system_update_id(&self) -> Result<u32> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(META_TABLE)?;
        Ok(table
            .get("system_update_id")?
            .map(|v| v.value() as u32)
            .unwrap_or(1))
    }

    pub fn record_play(&self, path: &str, now_ts: i64) -> Result<(u32, i64)> {
        let write_txn = self.db.begin_write()?;
        let new_count;
        let last_played;
        {
            let mut h_table = write_txn.open_table(PLAY_HISTORY_TABLE)?;
            let mut hist = h_table
                .get(path)?
                .and_then(|v| postcard::from_bytes::<PlayHistory>(v.value()).ok())
                .unwrap_or(PlayHistory {
                    added_at: now_ts,
                    play_count: 0,
                    last_played: None,
                });
            hist.play_count = hist.play_count.saturating_add(1);
            // Apps report offline plays late; an older one must not hide a newer one.
            hist.last_played = hist.last_played.max(Some(now_ts));
            last_played = hist.last_played.unwrap_or(now_ts);
            new_count = hist.play_count;
            let bytes = postcard::to_allocvec(&hist)?;
            h_table.insert(path, bytes.as_slice())?;
        }
        write_txn.commit()?;
        Ok((new_count, last_played))
    }

    pub fn enqueue_scrobble(&self, item: &QueuedScrobble) -> Result<()> {
        let bytes = postcard::to_allocvec(item)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SCROBBLE_QUEUE_TABLE)?;
            let next = table.last()?.map_or(0, |(k, _)| k.value() + 1);
            table.insert(next, bytes.as_slice())?;
            while table.len()? > MAX_QUEUED_SCROBBLES {
                table.pop_first()?;
            }
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Pending listens, oldest first.
    pub fn queued_scrobbles(&self) -> Result<Vec<(u64, QueuedScrobble)>> {
        let table = self.db.begin_read()?.open_table(SCROBBLE_QUEUE_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (k, v) = entry?;
            if let Ok(item) = postcard::from_bytes(v.value()) {
                out.push((k.value(), item));
            }
        }
        Ok(out)
    }

    pub fn remove_scrobbles(&self, ids: &[u64]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SCROBBLE_QUEUE_TABLE)?;
            for id in ids {
                table.remove(id)?;
            }
        }
        write_txn.commit()?;
        Ok(())
    }

    pub fn store_artwork(&self, data: &[u8], mime: &str) -> Result<String> {
        self.store_artwork_with_thumb(data, mime, None)
    }

    /// Store album art content-addressed by SHA-256 prefix, plus optional pre-sized browse thumbnail.
    pub fn store_artwork_with_thumb(
        &self,
        data: &[u8],
        mime: &str,
        thumb: Option<&[u8]>,
    ) -> Result<String> {
        let mut hasher = Sha256::new();
        hasher.update(data);
        let digest = hex_encode(&hasher.finalize())[..24].to_string();
        let ext = match mime {
            "image/png" => "png",
            "image/webp" => "webp",
            "image/gif" => "gif",
            _ => "jpg",
        };
        let key = format!("{digest}.{ext}");
        let file_path = self.art_dir.join(&key);
        if !file_path.exists() {
            let tmp = self.art_dir.join(format!("{key}.tmp"));
            if fs::write(&tmp, data).is_ok() {
                let _ = fs::rename(&tmp, &file_path);
            }
        }
        if let Some(tb) = thumb {
            let tkey = format!("{digest}_thumb.jpg");
            let tpath = self.art_dir.join(&tkey);
            if !tpath.exists() {
                let tmp = self.art_dir.join(format!("{tkey}.tmp"));
                if fs::write(&tmp, tb).is_ok() {
                    let _ = fs::rename(&tmp, &tpath);
                }
            }
        }
        Ok(key)
    }

    pub fn get_artwork(&self, key: &str) -> Option<(Vec<u8>, String)> {
        self.get_artwork_inner(key, false)
    }

    pub fn get_artwork_thumb(&self, key: &str) -> Option<(Vec<u8>, String)> {
        self.get_artwork_inner(key, true)
    }

    fn get_artwork_inner(&self, key: &str, prefer_thumb: bool) -> Option<(Vec<u8>, String)> {
        if key.contains('/') || key.contains('\\') || key.contains("..") {
            return None;
        }
        let lookup_key = if prefer_thumb {
            let stem = key.rsplit_once('.').map(|(s, _)| s).unwrap_or(key);
            format!("{stem}_thumb.jpg")
        } else {
            key.to_string()
        };

        if let Ok(mut guard) = self.art_lru.lock() {
            if let Some(hit) = guard.entries.get(&lookup_key) {
                return Some(hit.clone());
            }
        }

        let candidate = self.art_dir.join(&lookup_key);
        let (actual_key, path) = if candidate.exists() {
            (lookup_key, candidate)
        } else if prefer_thumb {
            (key.to_string(), self.art_dir.join(key))
        } else {
            return None;
        };

        let bytes = fs::read(&path).ok()?;
        let mime = if actual_key.ends_with(".png") {
            "image/png"
        } else if actual_key.ends_with(".webp") {
            "image/webp"
        } else if actual_key.ends_with(".gif") {
            "image/gif"
        } else {
            "image/jpeg"
        }
        .to_string();

        if let Ok(mut guard) = self.art_lru.lock() {
            guard.put(actual_key, (bytes.clone(), mime.clone()));
        }
        Some((bytes, mime))
    }

    /// Cover art no larger than `size` where that is worth the work. Decodes images: call it from
    /// a blocking context.
    pub fn get_artwork_sized(&self, key: &str, size: Option<u32>, thumb: u32) -> Option<(Vec<u8>, String)> {
        /// One intermediate size keeps the cache useful whatever pixel count apps ask for.
        const MEDIUM: u32 = 640;
        const SMALL_ENOUGH: usize = 200 * 1024;
        match size {
            Some(s) if s <= thumb => return self.get_artwork_thumb(key),
            Some(s) if s <= MEDIUM => {}
            _ => return self.get_artwork(key),
        }
        let cache_key = format!("{key}@{MEDIUM}");
        if let Some(hit) = self.art_lru.lock().unwrap().entries.get(&cache_key) {
            return Some(hit.clone());
        }
        let original = self.get_artwork(key)?;
        if original.0.len() <= SMALL_ENOUGH {
            return Some(original);
        }
        let Ok(img) = image::load_from_memory(&original.0) else {
            return Some(original);
        };
        let mut out = std::io::Cursor::new(Vec::new());
        let small = img.thumbnail(MEDIUM, MEDIUM).to_rgb8();
        if small.write_to(&mut out, image::ImageFormat::Jpeg).is_err() {
            return Some(original);
        }
        let art = (out.into_inner(), "image/jpeg".to_string());
        self.art_lru.lock().unwrap().put(cache_key, art.clone());
        Some(art)
    }

    pub fn count_artwork_files(&self) -> usize {
        fs::read_dir(&self.art_dir)
            .map(|it| {
                it.filter_map(|e| e.ok())
                    .filter(|e| !e.file_name().to_string_lossy().contains("_thumb."))
                    .count()
            })
            .unwrap_or(0)
    }
}

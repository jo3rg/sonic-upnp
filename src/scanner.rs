use crate::config::{
    AlbumByFolder, AppConfig, ArtConvertFormat, MultiDiscHandling, TheHandling, hex_encode,
};
use crate::dsd;
use crate::model::{AudioFormat, Playlist, ScanStatus, Track};
use crate::rules::{ExclusionRules, TagRenameRules};
use crate::store::{LibraryStore, PlayHistory};
use crate::transcode::find_ffprobe;
use anyhow::Result;
use chrono::Utc;
use image::ImageFormat;
use lofty::config::ParseOptions;
use lofty::prelude::{Accessor, AudioFile, ItemKey, TaggedFileExt};
use lofty::probe::Probe;
use rayon::prelude::*;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, UNIX_EPOCH};
use walkdir::{DirEntry, WalkDir};

pub struct ScanOutput {
    pub tracks: Vec<Track>,
    pub playlists: Vec<Playlist>,
    /// Every playlist file seen, including those without a single known track.
    pub playlist_files: Vec<PathBuf>,
    pub errors: Vec<String>,
    pub duration_ms: u64,
    pub scanned_count: usize,
    pub cached_count: usize,
}

const FOLDER_ART_NAMES: &[&str] = &[
    "folder.jpg",
    "folder.jpeg",
    "folder.png",
    "folder.webp",
    "cover.jpg",
    "cover.jpeg",
    "cover.png",
    "cover.webp",
    "front.jpg",
    "front.png",
    "album.jpg",
    "album.png",
];

fn is_ignored_entry(entry: &DirEntry) -> bool {
    let Some(name) = entry.file_name().to_str() else {
        return false;
    };
    if entry.depth() == 0 {
        return false;
    }
    is_ignored_name(name)
}

/// QNAP Multimedia thumbnails (.@__thumb), recycle bins, and macOS AppleDouble forks
fn is_ignored_name(name: &str) -> bool {
    name.starts_with("._")
        || name.eq_ignore_ascii_case(".@__thumb")
        || name.eq_ignore_ascii_case("@Recycle")
        || name.eq_ignore_ascii_case(".Recycle")
        || name.eq_ignore_ascii_case(".Trash")
        || name.eq_ignore_ascii_case(".Trash-1000")
        || name.eq_ignore_ascii_case(".AppleDouble")
        || name.eq_ignore_ascii_case(".Spotlight-V100")
        || name.eq_ignore_ascii_case(".fseventsd")
        || name.eq_ignore_ascii_case(".DS_Store")
        || name.eq_ignore_ascii_case("Thumbs.db")
}

pub fn run_scan(
    cfg: &AppConfig,
    store: &Arc<LibraryStore>,
    full_rescan: bool,
    status: &Arc<Mutex<ScanStatus>>,
) -> Result<ScanOutput> {
    let started = Instant::now();
    {
        let mut st = status.lock().unwrap();
        st.scanning = true;
        st.mode = if full_rescan { "full" } else { "incremental" }.to_string();
        st.files_discovered = 0;
        st.files_scanned = 0;
        st.files_cached = 0;
        st.files_errors = 0;
        st.last_error = None;
    }

    let allowed_exts = allowed_formats(cfg);

    let existing_tracks: HashMap<String, Track> = if full_rescan {
        HashMap::new()
    } else {
        store.load_all_tracks().unwrap_or_default()
    };
    let play_history: HashMap<String, PlayHistory> =
        store.load_play_history().unwrap_or_default();

    // Phase 1: Fast directory walk skipping QNAP .@__thumb / @Recycle / AppleDouble
    let mut found = Found::default();
    for root in &cfg.media_folders {
        status.lock().unwrap().current_folder = root.clone();
        found.walk(Path::new(root), usize::MAX, Some(&allowed_exts));
    }
    for root in &cfg.playlist_folders {
        found.walk(Path::new(root), usize::MAX, None);
    }
    let playlist_files = std::mem::take(&mut found.playlists);

    let extracted = extract_tracks(found, cfg, store, &existing_tracks, &play_history, status);
    let mut tracks = extracted.tracks;

    // Phase 4: Tag renames, normalization, exclusions, and optional similar-artist deduplication
    normalize_all(&mut tracks, cfg);
    if cfg.combine_similar_artists {
        canonicalize_similar_artists(&mut tracks);
    }

    tracks.sort_by(|a, b| a.path.cmp(&b.path));
    let path_to_id: HashMap<&str, u64> = tracks.iter().map(|t| (t.path.as_str(), t.id)).collect();
    let playlists = parse_playlists(&playlist_files, &path_to_id, &cfg.playlist_path_remaps);

    let duration_ms = started.elapsed().as_millis() as u64;
    let (scanned_count, cached_count, errs) =
        (extracted.scanned_count, extracted.cached_count, extracted.errors);

    {
        let mut st = status.lock().unwrap();
        st.scanning = false;
        st.files_scanned = scanned_count;
        st.files_cached = cached_count;
        st.files_errors = errs.len();
        st.current_folder.clear();
        st.last_scan_duration_ms = Some(duration_ms);
        st.last_scan_finished_at = Some(Utc::now().to_rfc3339());
    }

    Ok(ScanOutput {
        tracks,
        playlists,
        playlist_files,
        errors: errs,
        duration_ms,
        scanned_count,
        cached_count,
    })
}

/// Files and folders found by a directory walk.
#[derive(Default)]
struct Found {
    audio: Vec<(PathBuf, i64, u64, AudioFormat)>,
    playlists: Vec<PathBuf>,
    dirs: HashSet<PathBuf>,
}

impl Found {
    /// `audio_exts` limits audio formats (empty = all); `None` collects playlists only.
    fn walk(&mut self, root: &Path, max_depth: usize, audio_exts: Option<&HashSet<String>>) {
        if !root.exists() {
            return;
        }
        let walker = WalkDir::new(root)
            .follow_links(true)
            .max_depth(max_depth)
            .into_iter()
            .filter_entry(|e| !is_ignored_entry(e));
        for entry in walker.flatten() {
            let path = entry.path();
            if entry.file_type().is_dir() {
                if audio_exts.is_some() {
                    self.dirs.insert(path.to_path_buf());
                }
                continue;
            }
            let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                continue;
            };
            if !entry.file_type().is_file() {
                continue;
            }
            let ext = ext.to_ascii_lowercase();
            if is_playlist_ext(&ext) {
                self.playlists.push(path.to_path_buf());
                continue;
            }
            let (Some(allowed), Some(fmt)) = (audio_exts, AudioFormat::from_extension(&ext)) else {
                continue;
            };
            if !allowed.is_empty() && !allowed.contains(fmt.ext()) && !allowed.contains(&ext) {
                continue;
            }
            let Ok(md) = entry.metadata() else {
                continue;
            };
            if md.len() < 128 {
                continue; // skip 0-byte or stub placeholder files
            }
            let mtime = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs() as i64);
            self.audio.push((path.to_path_buf(), mtime, md.len(), fmt));
        }
    }
}

fn is_playlist_ext(ext: &str) -> bool {
    matches!(ext, "m3u" | "m3u8" | "pls")
}

fn allowed_formats(cfg: &AppConfig) -> HashSet<String> {
    cfg.include_formats
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .collect()
}

struct Extracted {
    tracks: Vec<Track>,
    scanned_count: usize,
    cached_count: usize,
    errors: Vec<String>,
}

/// Read tags of new and changed files; unchanged ones are taken from `existing_tracks`.
fn extract_tracks(
    found: Found,
    cfg: &AppConfig,
    store: &Arc<LibraryStore>,
    existing_tracks: &HashMap<String, Track>,
    play_history: &HashMap<String, PlayHistory>,
    status: &Mutex<ScanStatus>,
) -> Extracted {
    let custom_fields: Vec<String> = cfg
        .custom_database_field_list()
        .into_iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let ffprobe_bin = find_ffprobe(cfg);

    {
        let mut st = status.lock().unwrap();
        st.files_discovered = found.audio.len();
    }

    // In-memory dedup cache mapping raw-bytes SHA256 prefix -> stored art_hash key
    let art_dedup: Mutex<HashMap<String, String>> = Mutex::new(HashMap::new());

    // Phase 2: Pre-scan folder cover art in parallel
    let folder_art_map: HashMap<String, String> = found
        .dirs
        .into_par_iter()
        .filter_map(|dir| {
            let art_path = find_folder_art(&dir)?;
            let raw = fs::read(&art_path).ok()?;
            let mime = mime_from_ext(art_path.extension().and_then(|e| e.to_str()).unwrap_or("jpg"));
            let hash = store_art_dedup(&raw, mime, cfg, store, &art_dedup)?;
            Some((dir.to_string_lossy().to_string(), hash))
        })
        .collect();

    // Phase 3: Parallel Rayon tag & audio-property extraction
    let now_ts = Utc::now().timestamp();
    let scanned_counter = AtomicUsize::new(0);
    let cached_counter = AtomicUsize::new(0);
    let error_counter = AtomicUsize::new(0);
    let errors_vec: Mutex<Vec<String>> = Mutex::new(Vec::new());

    let tracks: Vec<Track> = found
        .audio
        .into_par_iter()
        .filter_map(|(path, mtime, size, format)| {
            let path_str = path.to_string_lossy().to_string();
            let folder_str = path
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();

            // Fast incremental cache hit
            if let Some(cached) = existing_tracks.get(&path_str) {
                if cached.mtime == mtime && cached.size == size {
                    let mut t = cached.clone();
                    if let Some(hist) = play_history.get(&path_str) {
                        t.added_at = hist.added_at;
                        t.play_count = hist.play_count;
                        t.last_played = hist.last_played;
                    }
                    if t.art_hash.is_none() {
                        t.art_hash = folder_art_map.get(&folder_str).cloned();
                    }
                    cached_counter.fetch_add(1, Ordering::Relaxed);
                    return Some(t);
                }
            }

            let parsed = match scan_single_file(
                &path,
                &path_str,
                &folder_str,
                mtime,
                size,
                format,
                cfg,
                store,
                &folder_art_map,
                &art_dedup,
                &custom_fields,
                ffprobe_bin.as_deref(),
                now_ts,
                play_history,
            ) {
                Ok(t) => {
                    scanned_counter.fetch_add(1, Ordering::Relaxed);
                    t
                }
                Err(e) => {
                    error_counter.fetch_add(1, Ordering::Relaxed);
                    if let Ok(mut errs) = errors_vec.lock() {
                        if errs.len() < 2000 {
                            errs.push(format!("{path_str}: {e}"));
                        }
                    }
                    return None;
                }
            };

            let sc = scanned_counter.load(Ordering::Relaxed);
            if sc % 64 == 0 {
                if let Ok(mut st) = status.try_lock() {
                    st.files_scanned = sc;
                    st.files_cached = cached_counter.load(Ordering::Relaxed);
                    st.files_errors = error_counter.load(Ordering::Relaxed);
                }
            }

            Some(parsed)
        })
        .collect();

    Extracted {
        tracks,
        scanned_count: scanned_counter.into_inner(),
        cached_count: cached_counter.into_inner(),
        errors: errors_vec.into_inner().unwrap_or_default(),
    }
}

fn normalize_all(tracks: &mut Vec<Track>, cfg: &AppConfig) {
    let exclusions = ExclusionRules::parse(&cfg.exclusions);
    let renames = TagRenameRules::parse(&cfg.tag_renames);
    tracks.retain_mut(|t| {
        renames.apply(t);
        normalize_track(t, cfg);
        !exclusions.should_exclude(t)
    });
    for t in tracks {
        t.id = stable_track_id(&t.path);
    }
}

/// Something changed below or directly in this folder.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DirtyFolder {
    pub path: PathBuf,
    /// Whole subtree (folder created, moved or deleted) instead of just its own files.
    pub recursive: bool,
}

impl DirtyFolder {
    fn contains(&self, file: &Path) -> bool {
        if self.recursive {
            file.starts_with(&self.path)
        } else {
            file.parent() == Some(&self.path)
        }
    }
}

/// Which folders to rescan after a file system event on `path`. Empty when the event cannot
/// affect the library, e.g. for the thumbnails QTS writes next to every cover.
pub fn dirty_folders_for(path: &Path) -> Vec<DirtyFolder> {
    let hidden = |c: std::path::Component| c.as_os_str().to_str().is_some_and(is_ignored_name);
    if path.components().any(hidden) {
        return Vec::new();
    }
    if path.is_dir() {
        return vec![DirtyFolder { path: path.to_path_buf(), recursive: true }];
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let relevant = AudioFormat::from_extension(&ext).is_some()
        || is_playlist_ext(&ext)
        || matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp");
    let mut out = Vec::new();
    if let Some(parent) = path.parent().filter(|_| relevant) {
        out.push(DirtyFolder { path: parent.to_path_buf(), recursive: false });
    }
    if !path.exists() {
        // It may have been a folder; nothing below it can be left.
        out.push(DirtyFolder { path: path.to_path_buf(), recursive: true });
    }
    out
}

pub struct FolderScanOutput {
    /// The complete library after the change.
    pub tracks: Vec<Track>,
    /// Paths whose stored track has to be written again.
    pub changed: HashSet<String>,
    pub removed: Vec<String>,
    pub playlists: Vec<Playlist>,
    pub playlist_files: Vec<PathBuf>,
    pub errors: Vec<String>,
    pub duration_ms: u64,
    pub scanned_count: usize,
}

/// Rescan only `dirty` folders on top of the current library.
pub fn run_folder_scan(
    cfg: &AppConfig,
    store: &Arc<LibraryStore>,
    status: &Mutex<ScanStatus>,
    current: &[Track],
    playlist_files: &[PathBuf],
    old_errors: &[String],
    dirty: &[DirtyFolder],
) -> FolderScanOutput {
    let started = Instant::now();
    {
        let mut st = status.lock().unwrap();
        *st = ScanStatus {
            scanning: true,
            mode: "folder".to_string(),
            last_scan_duration_ms: st.last_scan_duration_ms,
            last_scan_finished_at: st.last_scan_finished_at.take(),
            ..ScanStatus::default()
        };
    }
    let is_dirty = |p: &Path| dirty.iter().any(|d| d.contains(p));
    let below = |roots: &[String], p: &Path| roots.iter().any(|r| p.starts_with(r));

    let allowed = allowed_formats(cfg);
    let mut found = Found::default();
    for d in dirty {
        let depth = if d.recursive { usize::MAX } else { 1 };
        if below(&cfg.media_folders, &d.path) {
            found.walk(&d.path, depth, Some(&allowed));
        } else if below(&cfg.playlist_folders, &d.path) {
            found.walk(&d.path, depth, None);
        }
    }
    // Overlapping dirty folders report the same file twice.
    found.audio.sort_by(|a, b| a.0.cmp(&b.0));
    found.audio.dedup_by(|a, b| a.0 == b.0);

    let mut playlist_files: Vec<PathBuf> =
        playlist_files.iter().filter(|p| !is_dirty(p)).cloned().collect();
    playlist_files.append(&mut found.playlists);
    playlist_files.sort();
    playlist_files.dedup();

    let visited: HashSet<String> =
        found.audio.iter().map(|f| f.0.to_string_lossy().to_string()).collect();
    let (inside, mut tracks): (Vec<Track>, Vec<Track>) =
        current.iter().cloned().partition(|t| is_dirty(Path::new(&t.path)));
    let before: HashMap<String, Track> =
        inside.into_iter().map(|t| (t.path.clone(), t)).collect();
    let history = store.load_play_history().unwrap_or_default();

    let mut extracted = extract_tracks(found, cfg, store, &before, &history, status);
    normalize_all(&mut extracted.tracks, cfg);

    let mut changed = HashSet::new();
    let mut kept = HashSet::new();
    for t in &extracted.tracks {
        kept.insert(t.path.as_str());
        let same = before
            .get(&t.path)
            .is_some_and(|b| b.mtime == t.mtime && b.size == t.size && b.art_hash == t.art_hash);
        if !same {
            changed.insert(t.path.clone());
        }
    }
    let removed: Vec<String> =
        before.keys().filter(|p| !kept.contains(p.as_str())).cloned().collect();
    tracks.append(&mut extracted.tracks);
    if cfg.combine_similar_artists && !changed.is_empty() {
        changed.extend(canonicalize_similar_artists(&mut tracks));
    }
    tracks.sort_by(|a, b| a.path.cmp(&b.path));

    let path_to_id: HashMap<&str, u64> = tracks.iter().map(|t| (t.path.as_str(), t.id)).collect();
    let playlists = parse_playlists(&playlist_files, &path_to_id, &cfg.playlist_path_remaps);

    let mut errors: Vec<String> =
        old_errors.iter().filter(|e| error_still_applies(e, &visited)).cloned().collect();
    errors.append(&mut extracted.errors);

    let duration_ms = started.elapsed().as_millis() as u64;
    {
        let mut st = status.lock().unwrap();
        st.scanning = false;
        st.files_scanned = extracted.scanned_count;
        st.files_cached = extracted.cached_count;
        st.files_errors = errors.len();
        st.last_scan_duration_ms = Some(duration_ms);
        st.last_scan_finished_at = Some(Utc::now().to_rfc3339());
    }
    FolderScanOutput {
        tracks,
        changed,
        removed,
        playlists,
        playlist_files,
        errors,
        duration_ms,
        scanned_count: extracted.scanned_count,
    }
}

/// Errors read `<path>: <reason>`. Keep those of files that exist and were not just read again.
fn error_still_applies(error: &str, visited: &HashSet<String>) -> bool {
    for (i, _) in error.match_indices(": ") {
        let path = &error[..i];
        if visited.contains(path) {
            return false;
        }
        if Path::new(path).is_file() {
            return true;
        }
    }
    false
}

fn store_art_dedup(
    raw: &[u8],
    mime: &str,
    cfg: &AppConfig,
    store: &Arc<LibraryStore>,
    dedup: &Mutex<HashMap<String, String>>,
) -> Option<String> {
    let mut hasher = Sha256::new();
    hasher.update(raw);
    let raw_key = hex_encode(&hasher.finalize())[..24].to_string();
    if let Ok(g) = dedup.lock() {
        if let Some(existing) = g.get(&raw_key) {
            return Some(existing.clone());
        }
    }
    let (proc_bytes, final_mime, thumb_bytes) = process_artwork(raw, mime, cfg);
    let stored = store
        .store_artwork_with_thumb(&proc_bytes, &final_mime, thumb_bytes.as_deref())
        .ok()?;
    if let Ok(mut g) = dedup.lock() {
        g.insert(raw_key, stored.clone());
    }
    Some(stored)
}

#[allow(clippy::too_many_arguments)]
fn scan_single_file(
    path: &Path,
    path_str: &str,
    folder_str: &str,
    mtime: i64,
    size: u64,
    format: AudioFormat,
    cfg: &AppConfig,
    store: &Arc<LibraryStore>,
    folder_art_map: &HashMap<String, String>,
    art_dedup: &Mutex<HashMap<String, String>>,
    custom_fields: &[String],
    ffprobe_bin: Option<&str>,
    now_ts: i64,
    play_history: &HashMap<String, PlayHistory>,
) -> Result<Track> {
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown")
        .to_string();
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown")
        .to_string();
    let hist = play_history.get(path_str);
    let added_at = hist.map(|h| h.added_at).unwrap_or(now_ts);
    let play_count = hist.map(|h| h.play_count).unwrap_or(0);
    let last_played = hist.and_then(|h| h.last_played);

    let mut track = Track {
        id: 0,
        path: path_str.to_string(),
        folder: folder_str.to_string(),
        filename,
        mtime,
        size,
        format,
        title: stem,
        artist: String::new(),
        artist_sort: String::new(),
        album_artist: String::new(),
        album_artist_sort: String::new(),
        album: String::new(),
        album_sort: String::new(),
        composer: String::new(),
        conductor: String::new(),
        work: String::new(),
        genre: String::new(),
        style: String::new(),
        year: None,
        track_number: None,
        disc_number: None,
        disc_total: None,
        rating: None,
        compilation: false,
        artists: Vec::new(),
        album_artists: Vec::new(),
        composers: Vec::new(),
        conductors: Vec::new(),
        genres: Vec::new(),
        styles: Vec::new(),
        disc_subtitle: String::new(),
        movement: String::new(),
        orchestra: String::new(),
        soloists: String::new(),
        chorus: String::new(),
        period: String::new(),
        encoder: String::new(),
        encoded_by: String::new(),
        encoder_settings: String::new(),
        extra_tags: BTreeMap::new(),
        duration_ms: 0,
        sample_rate: 44_100,
        bits_per_sample: 16,
        channels: 2,
        bitrate_kbps: 0,
        replaygain_track_gain: None,
        replaygain_album_gain: None,
        art_hash: None,
        added_at,
        play_count,
        last_played,
    };

    if format.is_dsd() {
        let meta = if format == AudioFormat::Dsf {
            dsd::parse_dsf(path)?
        } else {
            dsd::parse_dff(path)?
        };
        if let Some((data, mime)) = meta.artwork {
            track.art_hash = store_art_dedup(&data, &mime, cfg, store, art_dedup);
        } else {
            track.art_hash = folder_art_map.get(folder_str).cloned();
        }
        if let Some(t) = meta.title.filter(|s| !s.trim().is_empty()) {
            track.title = t;
        }
        track.artist = meta.artist.unwrap_or_default();
        track.artist_sort = meta.artist_sort.unwrap_or_default();
        track.album_artist = meta.album_artist.unwrap_or_default();
        track.album_artist_sort = meta.album_artist_sort.unwrap_or_default();
        track.album = meta.album.unwrap_or_default();
        track.album_sort = meta.album_sort.unwrap_or_default();
        track.composer = meta.composer.unwrap_or_default();
        track.conductor = meta.conductor.unwrap_or_default();
        track.work = meta.work.unwrap_or_default();
        track.genre = meta.genre.unwrap_or_default();
        track.style = meta.style.unwrap_or_default();
        track.year = meta.year;
        track.track_number = meta.track_number;
        track.disc_number = meta.disc_number;
        track.disc_total = meta.disc_total;
        track.compilation = meta.compilation;
        track.duration_ms = meta.duration_ms;
        track.sample_rate = meta.sample_rate;
        track.bits_per_sample = meta.bits_per_sample;
        track.channels = meta.channels;
        track.bitrate_kbps = meta.bitrate_kbps;
        populate_multi_values(&mut track);
        return Ok(track);
    }

    // Primary path: fast pure-Rust `lofty`
    let lofty_res = Probe::open(path).and_then(|p| {
        p.options(ParseOptions::new().parsing_mode(lofty::config::ParsingMode::Relaxed))
            .read()
    });

    if let Ok(tagged_file) = lofty_res {
        let props = tagged_file.properties();
        track.duration_ms = props.duration().as_millis() as u64;
        track.sample_rate = props.sample_rate().unwrap_or(44_100);
        track.bits_per_sample = props.bit_depth().unwrap_or(16) as u16;
        track.channels = props.channels().unwrap_or(2) as u16;
        track.bitrate_kbps = props.audio_bitrate().unwrap_or_else(|| {
            if track.duration_ms > 0 {
                ((size * 8) / track.duration_ms) as u32
            } else {
                0
            }
        });

        if let Some(t) = tagged_file.primary_tag().or_else(|| tagged_file.first_tag()) {
            if let Some(v) = t.title() {
                let s = v.trim();
                if !s.is_empty() {
                    track.title = s.to_string();
                }
            }
            track.artists = collect_multi_item(t, &ItemKey::TrackArtist);
            if let Some(first) = track.artists.first() {
                track.artist = first.clone();
            } else if let Some(v) = t.artist() {
                track.artist = v.trim().to_string();
            }

            if let Some(v) = t.album() {
                track.album = v.trim().to_string();
            }
            track.genres = collect_multi_item(t, &ItemKey::Genre);
            if let Some(first) = track.genres.first() {
                track.genre = first.clone();
            } else if let Some(v) = t.genre() {
                track.genre = v.trim().to_string();
            }

            if let Some(v) = t.year() {
                track.year = Some(v as i32);
            }
            track.track_number = t.track();
            track.disc_number = t.disk();
            track.disc_total = t.disk_total();

            track.album_artists = collect_multi_item(t, &ItemKey::AlbumArtist);
            if let Some(first) = track.album_artists.first() {
                if cfg.tpe2_as_orchestra && format == AudioFormat::Mp3 {
                    track.orchestra = first.clone();
                } else {
                    track.album_artist = first.clone();
                }
            }

            if let Some(v) = t.get_string(&ItemKey::TrackArtistSortOrder) {
                track.artist_sort = v.trim().to_string();
            }
            if let Some(v) = t.get_string(&ItemKey::AlbumArtistSortOrder) {
                track.album_artist_sort = v.trim().to_string();
            }
            if let Some(v) = t.get_string(&ItemKey::AlbumTitleSortOrder) {
                track.album_sort = v.trim().to_string();
            }

            track.composers = collect_multi_item(t, &ItemKey::Composer);
            if let Some(first) = track.composers.first() {
                track.composer = first.clone();
            }
            track.conductors = collect_multi_item(t, &ItemKey::Conductor);
            if let Some(first) = track.conductors.first() {
                track.conductor = first.clone();
            }

            if let Some(v) = t.get_string(&ItemKey::Work) {
                track.work = v.trim().to_string();
            }
            if let Some(v) = t.get_string(&ItemKey::ContentGroup) {
                if track.work.is_empty() {
                    track.work = v.trim().to_string();
                }
            }
            track.styles = collect_multi_item(t, &ItemKey::Mood);
            if let Some(first) = track.styles.first() {
                track.style = first.clone();
            }
            if let Some(v) = t.get_string(&ItemKey::SetSubtitle) {
                track.disc_subtitle = v.trim().to_string();
            }
            if let Some(v) = t.get_string(&ItemKey::Movement) {
                track.movement = v.trim().to_string();
            }
            if let Some(v) = t.get_string(&ItemKey::EncoderSoftware) {
                track.encoder = v.trim().to_string();
            }
            if let Some(v) = t.get_string(&ItemKey::EncodedBy) {
                track.encoded_by = v.trim().to_string();
            }
            if let Some(v) = t.get_string(&ItemKey::EncoderSettings) {
                track.encoder_settings = v.trim().to_string();
            }
            if let Some(v) = t.get_string(&ItemKey::FlagCompilation) {
                track.compilation = v == "1" || v.eq_ignore_ascii_case("true");
            }
            if let Some(v) = t.get_string(&ItemKey::ReplayGainTrackGain) {
                track.replaygain_track_gain = parse_db_value(v);
            }
            if let Some(v) = t.get_string(&ItemKey::ReplayGainAlbumGain) {
                track.replaygain_album_gain = parse_db_value(v);
            }
            if let Some(v) = t.get_string(&ItemKey::Popularimeter) {
                if let Ok(r) = v.trim().parse::<u8>() {
                    track.rating = Some(r.min(5));
                }
            }

            // Extract extended classical & custom Database Fields from unknown/custom Vorbis/ID3/MP4 items
            for item in t.items() {
                let Some(val) = item.value().text() else {
                    continue;
                };
                let val_trim = val.trim();
                if val_trim.is_empty() {
                    continue;
                }
                if let ItemKey::Unknown(raw_key) = item.key() {
                    let k = raw_key.trim().to_ascii_lowercase();
                    match k.as_str() {
                        "discsubtitle" | "setsubtitle" | "tsst" | "disc_subtitle" => {
                            if track.disc_subtitle.is_empty() {
                                track.disc_subtitle = val_trim.to_string();
                            }
                        }
                        "movement" | "movementname" | "mvnm" => {
                            if track.movement.is_empty() {
                                track.movement = val_trim.to_string();
                            }
                        }
                        "orchestra" | "ensemble" => {
                            if track.orchestra.is_empty() {
                                track.orchestra = val_trim.to_string();
                            }
                        }
                        "soloists" | "soloist" | "performer" => {
                            if track.soloists.is_empty() {
                                track.soloists = val_trim.to_string();
                            }
                        }
                        "chorus" | "choir" => {
                            if track.chorus.is_empty() {
                                track.chorus = val_trim.to_string();
                            }
                        }
                        "period" => {
                            if track.period.is_empty() {
                                track.period = val_trim.to_string();
                            }
                        }
                        "style" => {
                            if track.style.is_empty() {
                                track.style = val_trim.to_string();
                            }
                            for s in split_multi_value(val_trim) {
                                if !track.styles.contains(&s) {
                                    track.styles.push(s);
                                }
                            }
                        }
                        _ => {}
                    }
                    if custom_fields.iter().any(|cf| cf == &k) {
                        let vals = split_multi_value(val_trim);
                        track.extra_tags.entry(k).or_default().extend(vals);
                    }
                } else if item.key() == &ItemKey::Label && custom_fields.iter().any(|cf| cf == "label") {
                    track
                        .extra_tags
                        .entry("label".to_string())
                        .or_default()
                        .push(val_trim.to_string());
                } else if item.key() == &ItemKey::CatalogNumber
                    && custom_fields.iter().any(|cf| cf == "catalognumber")
                {
                    track
                        .extra_tags
                        .entry("catalognumber".to_string())
                        .or_default()
                        .push(val_trim.to_string());
                }
            }

            if let Some(pic) = t.pictures().first() {
                let mime = pic
                    .mime_type()
                    .map(|m| m.as_str())
                    .unwrap_or("image/jpeg");
                track.art_hash = store_art_dedup(pic.data(), mime, cfg, store, art_dedup);
            }
        }
    } else if let Some(probe) = ffprobe_bin {
        // Graceful fallback for WMA, TAK, SHN, AC3, DTS, MKA, or quirky/non-standard files via ffprobe
        apply_ffprobe_metadata(probe, path_str, &mut track, custom_fields)?;
    } else {
        // Last-resort fallback: infer album/artist from folder structure so valid audio isn't dropped
        infer_from_path(path, &mut track);
    }

    if track.art_hash.is_none() {
        track.art_hash = folder_art_map.get(folder_str).cloned();
    }
    populate_multi_values(&mut track);
    Ok(track)
}

fn apply_ffprobe_metadata(
    ffprobe: &str,
    path_str: &str,
    track: &mut Track,
    custom_fields: &[String],
) -> Result<()> {
    let out = Command::new(ffprobe)
        .args([
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            "-select_streams",
            "a:0",
            path_str,
        ])
        .output()?;
    if !out.status.success() {
        anyhow::bail!("ffprobe failed on {path_str}");
    }
    let val: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    if let Some(streams) = val.get("streams").and_then(|s| s.as_array()) {
        if let Some(s0) = streams.first() {
            if let Some(sr) = s0
                .get("sample_rate")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<u32>().ok())
            {
                track.sample_rate = sr;
            }
            if let Some(ch) = s0.get("channels").and_then(|v| v.as_u64()) {
                track.channels = ch as u16;
            }
            if let Some(bits) = s0.get("bits_per_raw_sample").or_else(|| s0.get("bits_per_sample")) {
                if let Some(b) = bits.as_u64().or_else(|| bits.as_str().and_then(|s| s.parse().ok()))
                {
                    if b > 0 {
                        track.bits_per_sample = b as u16;
                    }
                }
            }
        }
    }
    if let Some(fmt) = val.get("format") {
        if let Some(dur) = fmt
            .get("duration")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<f64>().ok())
        {
            track.duration_ms = (dur * 1000.0) as u64;
        }
        if let Some(br) = fmt
            .get("bit_rate")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<u64>().ok())
        {
            track.bitrate_kbps = (br / 1000) as u32;
        }
        if let Some(tags) = fmt.get("tags").and_then(|t| t.as_object()) {
            for (k, v) in tags {
                let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let kl = k.to_ascii_lowercase();
                match kl.as_str() {
                    "title" => track.title = s.to_string(),
                    "artist" => track.artist = s.to_string(),
                    "album_artist" | "albumartist" => track.album_artist = s.to_string(),
                    "album" => track.album = s.to_string(),
                    "genre" => track.genre = s.to_string(),
                    "composer" => track.composer = s.to_string(),
                    "conductor" => track.conductor = s.to_string(),
                    "discsubtitle" | "setsubtitle" | "tsst" => track.disc_subtitle = s.to_string(),
                    "movement" | "movementname" | "mvnm" => track.movement = s.to_string(),
                    "orchestra" => track.orchestra = s.to_string(),
                    "soloists" | "soloist" => track.soloists = s.to_string(),
                    "chorus" => track.chorus = s.to_string(),
                    "period" => track.period = s.to_string(),
                    "date" | "year" => {
                        track.year = s.get(0..4).and_then(|y| y.parse::<i32>().ok());
                    }
                    "track" => {
                        track.track_number =
                            s.split('/').next().and_then(|n| n.trim().parse::<u32>().ok());
                    }
                    "disc" => {
                        let mut parts = s.split('/');
                        track.disc_number = parts.next().and_then(|n| n.trim().parse().ok());
                        track.disc_total = parts.next().and_then(|n| n.trim().parse().ok());
                    }
                    _ => {
                        if custom_fields.iter().any(|cf| cf == &kl) {
                            track
                                .extra_tags
                                .entry(kl)
                                .or_default()
                                .extend(split_multi_value(s));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn infer_from_path(path: &Path, track: &mut Track) {
    if let Some(parent) = path.parent() {
        if let Some(alb) = parent.file_name().and_then(|s| s.to_str()) {
            track.album = alb.to_string();
        }
        if let Some(gp) = parent.parent().and_then(|p| p.file_name()).and_then(|s| s.to_str()) {
            track.artist = gp.to_string();
        }
    }
}

fn collect_multi_item(tag: &lofty::tag::Tag, key: &ItemKey) -> Vec<String> {
    let mut out = Vec::new();
    for item in tag.get_items(key) {
        if let Some(txt) = item.value().text() {
            for part in split_multi_value(txt) {
                if !out.iter().any(|e: &String| e.eq_ignore_ascii_case(&part)) {
                    out.push(part);
                }
            }
        }
    }
    out
}

pub fn split_multi_value(raw: &str) -> Vec<String> {
    // Split on `;`, `\\`, or ` / ` (preserves `AC/DC` because there are no spaces around `/`)
    let normalized = raw.replace("\\\\", ";").replace(" / ", ";");
    let mut out = Vec::new();
    for part in normalized.split(';') {
        let s = part.trim();
        if !s.is_empty() && !out.iter().any(|e: &String| e.eq_ignore_ascii_case(s)) {
            out.push(s.to_string());
        }
    }
    out
}

fn populate_multi_values(track: &mut Track) {
    if track.artists.is_empty() && !track.artist.is_empty() {
        track.artists = split_multi_value(&track.artist);
        if let Some(first) = track.artists.first() {
            track.artist = first.clone();
        }
    }
    if track.album_artists.is_empty() && !track.album_artist.is_empty() {
        track.album_artists = split_multi_value(&track.album_artist);
        if let Some(first) = track.album_artists.first() {
            track.album_artist = first.clone();
        }
    }
    if track.composers.is_empty() && !track.composer.is_empty() {
        track.composers = split_multi_value(&track.composer);
        if let Some(first) = track.composers.first() {
            track.composer = first.clone();
        }
    }
    if track.conductors.is_empty() && !track.conductor.is_empty() {
        track.conductors = split_multi_value(&track.conductor);
        if let Some(first) = track.conductors.first() {
            track.conductor = first.clone();
        }
    }
    if track.genres.is_empty() && !track.genre.is_empty() {
        track.genres = split_multi_value(&track.genre);
        if let Some(first) = track.genres.first() {
            track.genre = first.clone();
        }
    }
    if track.styles.is_empty() && !track.style.is_empty() {
        track.styles = split_multi_value(&track.style);
        if let Some(first) = track.styles.first() {
            track.style = first.clone();
        }
    }
}

fn normalize_track(track: &mut Track, cfg: &AppConfig) {
    if cfg.fill_missing_artist && track.artist.is_empty() && !track.album_artist.is_empty() {
        track.artist = track.album_artist.clone();
    }
    if cfg.fill_missing_album_artist && track.album_artist.is_empty() {
        if track.compilation {
            track.album_artist = "Various Artists".to_string();
        } else if !track.artist.is_empty() {
            track.album_artist = track.artist.clone();
        }
    }
    if track.artist.is_empty() {
        track.artist = "[Unknown Artist]".to_string();
    }
    if track.album_artist.is_empty() {
        track.album_artist = track.artist.clone();
    }

    if track.album.is_empty()
        || cfg.album_defined_by_folder == AlbumByFolder::Always
        || (cfg.album_defined_by_folder == AlbumByFolder::Auto
            && track.album.is_empty()
            && track.disc_total.unwrap_or(1) <= 1)
    {
        if track.album.is_empty() {
            let folder_name = Path::new(&track.folder)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("[Unknown Album]");
            track.album = folder_name.to_string();
        }
    }

    match cfg.multi_disc_handling {
        MultiDiscHandling::RemoveDiscX | MultiDiscHandling::CombineAsOne => {
            track.album = strip_disc_suffix(&track.album);
        }
        MultiDiscHandling::ShowAsDiscX => {
            if let Some(d) = track.disc_number {
                if d > 1 || track.disc_total.unwrap_or(1) > 1 {
                    let base = strip_disc_suffix(&track.album);
                    track.album = format!("{base}, Disc {d}");
                }
            }
        }
        MultiDiscHandling::LeaveUntouched => {}
    }

    let articles: Vec<&str> = cfg
        .sort_ignore_articles
        .split([',', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let art_list: Vec<&str> = if articles.is_empty() {
        vec!["The"]
    } else {
        articles
    };

    match cfg.the_handling {
        TheHandling::ConvertToSuffix => {
            track.artist = move_article_to_suffix(&track.artist, &art_list);
            track.album_artist = move_article_to_suffix(&track.album_artist, &art_list);
            track.album = move_article_to_suffix(&track.album, &art_list);
            track.artists = track
                .artists
                .iter()
                .map(|s| move_article_to_suffix(s, &art_list))
                .collect();
            track.album_artists = track
                .album_artists
                .iter()
                .map(|s| move_article_to_suffix(s, &art_list))
                .collect();
        }
        TheHandling::Smart => {
            if track.artist_sort.is_empty() {
                track.artist_sort = move_article_to_suffix(&track.artist, &art_list);
            }
            if track.album_artist_sort.is_empty() {
                track.album_artist_sort = move_article_to_suffix(&track.album_artist, &art_list);
            }
            if track.album_sort.is_empty() {
                track.album_sort = move_article_to_suffix(&track.album, &art_list);
            }
        }
        TheHandling::LeaveAsIs => {}
    }

    if track.genre.is_empty() {
        track.genre = "[Unknown Genre]".to_string();
    }
    populate_multi_values(track);
}

/// Fold artist names that differ only in casing, whitespace, or punctuation to the most frequent
/// spelling. Returns the paths of all tracks that were adjusted.
fn canonicalize_similar_artists(tracks: &mut [Track]) -> Vec<String> {
    let mut freq: HashMap<String, HashMap<String, usize>> = HashMap::new();
    let mut register = |name: &str| {
        let key = similarity_key(name);
        if !key.is_empty() {
            *freq.entry(key).or_default().entry(name.to_string()).or_insert(0) += 1;
        }
    };
    for t in tracks.iter() {
        register(&t.artist);
        register(&t.album_artist);
        for a in &t.artists {
            register(a);
        }
        for aa in &t.album_artists {
            register(aa);
        }
    }
    let canonical: HashMap<String, String> = freq
        .into_iter()
        .filter_map(|(k, variants)| {
            let best = variants
                .into_iter()
                .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
                .map(|(name, _)| name)?;
            Some((k, best))
        })
        .collect();

    let resolve = |s: &mut String| match canonical.get(&similarity_key(s)) {
        Some(best) if s != best => {
            *s = best.clone();
            true
        }
        _ => false,
    };

    let mut adjusted = Vec::new();
    for t in tracks.iter_mut() {
        let mut hit = resolve(&mut t.artist);
        hit |= resolve(&mut t.album_artist);
        for a in t.artists.iter_mut().chain(&mut t.album_artists) {
            hit |= resolve(a);
        }
        if hit {
            adjusted.push(t.path.clone());
        }
    }
    adjusted
}

fn similarity_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn strip_disc_suffix(album: &str) -> String {
    let trimmed = album.trim();
    for sep in [", Disc ", " (Disc ", " [Disc ", " - Disc ", " Disc ", ", CD ", " (CD ", " - CD "] {
        if let Some(idx) = trimmed.to_ascii_lowercase().rfind(&sep.to_ascii_lowercase()) {
            let tail = trimmed[idx + sep.len()..].trim_end_matches(&[')', ']'][..]).trim();
            if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) {
                return trimmed[..idx].trim().to_string();
            }
        }
    }
    trimmed.to_string()
}

pub fn move_the_to_suffix(s: &str) -> String {
    move_article_to_suffix(s, &["The"])
}

pub fn move_article_to_suffix(s: &str, articles: &[&str]) -> String {
    let trimmed = s.trim();
    for art in articles {
        let prefix = format!("{art} ");
        if trimmed.len() > prefix.len()
            && trimmed
                .get(0..prefix.len())
                .map(|p| p.eq_ignore_ascii_case(&prefix))
                .unwrap_or(false)
        {
            let orig_art = &trimmed[0..art.len()];
            let rest = trimmed[prefix.len()..].trim();
            if !rest.is_empty() {
                return format!("{rest}, {orig_art}");
            }
        }
    }
    trimmed.to_string()
}

fn parse_db_value(s: &str) -> Option<f32> {
    let cleaned = s.trim().trim_end_matches("dB").trim_end_matches("db").trim();
    cleaned.parse::<f32>().ok()
}

fn find_folder_art(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    for want in FOLDER_ART_NAMES {
        if let Some(found) = files.iter().find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case(want))
                .unwrap_or(false)
        }) {
            return Some(found.clone());
        }
    }
    None
}

fn mime_from_ext(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => "image/jpeg",
    }
}

fn process_artwork(raw: &[u8], mime: &str, cfg: &AppConfig) -> (Vec<u8>, String, Option<Vec<u8>>) {
    let needs_resize = cfg.main_artwork_size > 0;
    let needs_convert = cfg.artwork_format != ArtConvertFormat::Original;
    let needs_thumb = cfg.browse_artwork_size > 0 && raw.len() > 24_000;

    if !needs_resize && !needs_convert && !needs_thumb {
        return (raw.to_vec(), mime.to_string(), None);
    }

    let Ok(img) = image::load_from_memory(raw) else {
        return (raw.to_vec(), mime.to_string(), None);
    };

    let thumb_bytes = if needs_thumb
        && (img.width() > cfg.browse_artwork_size || img.height() > cfg.browse_artwork_size)
    {
        let thumb = img.thumbnail(cfg.browse_artwork_size, cfg.browse_artwork_size);
        let mut tbuf = Cursor::new(Vec::new());
        if thumb.write_to(&mut tbuf, ImageFormat::Jpeg).is_ok() {
            Some(tbuf.into_inner())
        } else {
            None
        }
    } else {
        None
    };

    if !needs_resize && !needs_convert {
        return (raw.to_vec(), mime.to_string(), thumb_bytes);
    }

    let main_img = if cfg.main_artwork_size > 0
        && (img.width() > cfg.main_artwork_size || img.height() > cfg.main_artwork_size)
    {
        img.thumbnail(cfg.main_artwork_size, cfg.main_artwork_size)
    } else {
        img
    };

    let (fmt, out_mime) = match cfg.artwork_format {
        ArtConvertFormat::Png => (ImageFormat::Png, "image/png"),
        ArtConvertFormat::Webp => (ImageFormat::WebP, "image/webp"),
        ArtConvertFormat::Jpeg => (ImageFormat::Jpeg, "image/jpeg"),
        ArtConvertFormat::Original => match mime {
            "image/png" => (ImageFormat::Png, "image/png"),
            "image/webp" => (ImageFormat::WebP, "image/webp"),
            _ => (ImageFormat::Jpeg, "image/jpeg"),
        },
    };
    let mut out = Cursor::new(Vec::new());
    if main_img.write_to(&mut out, fmt).is_ok() {
        (out.into_inner(), out_mime.to_string(), thumb_bytes)
    } else {
        (raw.to_vec(), mime.to_string(), thumb_bytes)
    }
}

pub fn remap_playlist_entry(raw_entry: &str, remaps: &[(String, String)]) -> String {
    let mut s = raw_entry.trim().to_string();
    if let Some(rest) = s.strip_prefix("file://") {
        s = rest.to_string();
    }
    let normalized = s.replace('\\', "/");
    let low = normalized.to_ascii_lowercase();
    for (from_norm, to_norm) in remaps {
        if low.starts_with(from_norm) {
            let tail = &normalized[from_norm.len()..];
            let tail_clean = tail.trim_start_matches('/');
            let base_clean = to_norm.trim_end_matches('/');
            return format!("{base_clean}/{tail_clean}");
        }
    }
    normalized
}

fn parse_playlist_remaps(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let pair = line.split_once("=>").or_else(|| line.split_once('='));
        if let Some((from, to)) = pair {
            let f = from.trim().replace('\\', "/").to_ascii_lowercase();
            let t = to.trim().replace('\\', "/");
            if !f.is_empty() && !t.is_empty() {
                out.push((f, t));
            }
        }
    }
    // Longest prefix matches first
    out.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
    out
}

fn parse_playlists(
    files: &[PathBuf],
    path_to_id: &HashMap<&str, u64>,
    remap_text: &str,
) -> Vec<Playlist> {
    let remaps = parse_playlist_remaps(remap_text);

    // Build case-insensitive & 2-component suffix fallback map for cross-platform playlists
    let mut lower_map: HashMap<String, u64> = HashMap::with_capacity(path_to_id.len());
    let mut suffix_map: HashMap<String, u64> = HashMap::with_capacity(path_to_id.len());
    for (&p, &id) in path_to_id {
        let low = p.replace('\\', "/").to_ascii_lowercase();
        lower_map.insert(low.clone(), id);
        let parts: Vec<&str> = low.rsplit('/').take(2).collect();
        if parts.len() == 2 {
            suffix_map.entry(format!("{}/{}", parts[1], parts[0])).or_insert(id);
        }
    }

    let mut out = Vec::new();
    for p in files {
        let Ok(content) = fs::read_to_string(p) else {
            continue;
        };
        let parent = p.parent().unwrap_or_else(|| Path::new("/"));
        let name = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Playlist")
            .to_string();
        let is_pls = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("pls"))
            .unwrap_or(false);

        let mut track_ids = Vec::new();
        for raw_line in content.lines() {
            let line = raw_line.trim().trim_start_matches('\u{feff}');
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let entry = if is_pls {
                if let Some((k, v)) = line.split_once('=') {
                    if k.to_ascii_lowercase().starts_with("file") {
                        v.trim()
                    } else {
                        continue;
                    }
                } else {
                    continue;
                }
            } else {
                line
            };
            let remapped = remap_playlist_entry(entry, &remaps);
            let candidate = if Path::new(&remapped).is_absolute() {
                PathBuf::from(&remapped)
            } else {
                parent.join(&remapped)
            };
            let resolved = candidate
                .canonicalize()
                .unwrap_or(candidate)
                .to_string_lossy()
                .to_string();

            if let Some(&id) = path_to_id
                .get(resolved.as_str())
                .or_else(|| lower_map.get(&resolved.to_ascii_lowercase()))
            {
                track_ids.push(id);
            } else {
                let low = remapped.to_ascii_lowercase();
                let parts: Vec<&str> = low.rsplit('/').take(2).collect();
                if parts.len() == 2 {
                    let key = format!("{}/{}", parts[1], parts[0]);
                    if let Some(&id) = suffix_map.get(&key) {
                        track_ids.push(id);
                    }
                }
            }
        }
        if !track_ids.is_empty() {
            out.push(Playlist {
                name,
                path: p.to_string_lossy().to_string(),
                track_ids,
            });
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

pub fn stable_track_id(path: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in path.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    if hash == 0 { 1 } else { hash }
}

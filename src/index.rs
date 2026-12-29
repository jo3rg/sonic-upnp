use crate::model::{AudioFormat, LibraryStats, Playlist, Track};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};

/// Immutable, lock-free snapshot of the entire indexed music library.
/// Swapped atomically via ArcSwap after every scan so UPnP Browse/Search never blocks.
#[derive(Debug, Default)]
pub struct LibraryIndex {
    pub tracks: Vec<Track>,
    pub track_by_id: HashMap<u64, usize>,
    pub playlists: Vec<Playlist>,
    pub stats: LibraryStats,
    pub system_update_id: u32,
}

impl LibraryIndex {
    pub fn build(
        tracks: Vec<Track>,
        playlists: Vec<Playlist>,
        system_update_id: u32,
        artwork_count: usize,
    ) -> Self {
        let mut track_by_id = HashMap::with_capacity(tracks.len());
        let mut albums: HashSet<(&str, &str)> = HashSet::new();
        let mut artists: HashSet<&str> = HashSet::new();
        let mut album_artists: HashSet<&str> = HashSet::new();
        let mut genres: HashSet<&str> = HashSet::new();
        let mut format_counts: HashMap<String, usize> = HashMap::new();
        let mut flac_tracks = 0usize;
        let mut dsd_tracks = 0usize;
        let mut total_duration_ms = 0u64;
        let mut total_bytes = 0u64;

        for (i, t) in tracks.iter().enumerate() {
            track_by_id.insert(t.id, i);
            albums.insert((t.album_artist.as_str(), t.album.as_str()));
            artists.insert(t.artist.as_str());
            album_artists.insert(t.album_artist.as_str());
            genres.insert(t.genre.as_str());
            *format_counts
                .entry(t.format.display_type().to_string())
                .or_insert(0) += 1;
            if t.format == AudioFormat::Flac {
                flac_tracks += 1;
            }
            if t.format.is_dsd() {
                dsd_tracks += 1;
            }
            total_duration_ms = total_duration_ms.saturating_add(t.duration_ms);
            total_bytes = total_bytes.saturating_add(t.size);
        }

        let stats = LibraryStats {
            tracks: tracks.len(),
            albums: albums.len(),
            artists: artists.len(),
            album_artists: album_artists.len(),
            genres: genres.len(),
            playlists: playlists.len(),
            flac_tracks,
            dsd_tracks,
            artwork_count,
            format_counts,
            total_duration_secs: total_duration_ms / 1000,
            total_bytes,
            system_update_id,
        };

        Self {
            tracks,
            track_by_id,
            playlists,
            stats,
            system_update_id,
        }
    }

    pub fn get_track(&self, id: u64) -> Option<&Track> {
        self.track_by_id.get(&id).and_then(|&idx| self.tracks.get(idx))
    }

    /// Evaluate UPnP ContentDirectory SearchCriteria (e.g. `dc:title contains "miles" or upnp:artist contains "miles"`).
    pub fn search_tracks(&self, criteria: &str, max_results: usize) -> Vec<&Track> {
        let trimmed = criteria.trim();
        if trimmed.is_empty() || trimmed == "*" {
            return self.tracks.iter().take(max_results).collect();
        }
        let clauses = parse_search_clauses(trimmed);
        if clauses.is_empty() {
            return self.tracks.iter().take(max_results).collect();
        }

        let mut results = Vec::new();
        for t in &self.tracks {
            if matches_clauses(t, &clauses) {
                results.push(t);
                if results.len() >= max_results {
                    break;
                }
            }
        }
        results
    }
}

#[derive(Debug)]
enum SearchOp {
    Contains,
    Equals,
    DerivedFrom,
}

#[derive(Debug)]
struct SearchClause {
    field: String,
    op: SearchOp,
    value: String,
    join_or: bool,
}

fn parse_search_clauses(criteria: &str) -> Vec<SearchClause> {
    let mut clauses = Vec::new();
    let cleaned = criteria.replace(['(', ')'], " ");
    let mut join_or = false;

    // Split on top-level `and` / `or` preserving quoted values
    let tokens = tokenize_search(&cleaned);
    let mut i = 0;
    while i < tokens.len() {
        let tok_low = tokens[i].to_ascii_lowercase();
        if tok_low == "and" {
            join_or = false;
            i += 1;
            continue;
        }
        if tok_low == "or" {
            join_or = true;
            i += 1;
            continue;
        }
        if i + 2 < tokens.len() {
            let field = tokens[i].to_ascii_lowercase();
            let op_str = tokens[i + 1].to_ascii_lowercase();
            let val = tokens[i + 2].trim_matches('"').to_ascii_lowercase();
            let op = match op_str.as_str() {
                "contains" => Some(SearchOp::Contains),
                "=" => Some(SearchOp::Equals),
                "derivedfrom" => Some(SearchOp::DerivedFrom),
                _ => None,
            };
            if let Some(op) = op {
                clauses.push(SearchClause {
                    field,
                    op,
                    value: val,
                    join_or,
                });
                join_or = false;
                i += 3;
                continue;
            }
        }
        i += 1;
    }
    clauses
}

fn tokenize_search(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in s.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                cur.push(ch);
            }
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn matches_clauses(t: &Track, clauses: &[SearchClause]) -> bool {
    let mut acc = true;
    for (idx, c) in clauses.iter().enumerate() {
        let hit = match c.op {
            SearchOp::DerivedFrom => c.value.contains("audioitem") || c.value == "object",
            SearchOp::Contains | SearchOp::Equals => {
                let target = match c.field.as_str() {
                    "dc:title" => t.title.as_str(),
                    "upnp:artist" | "dc:creator" => t.artist.as_str(),
                    "upnp:albumartist" => t.album_artist.as_str(),
                    "upnp:album" => t.album.as_str(),
                    "upnp:genre" => t.genre.as_str(),
                    "upnp:composer" => t.composer.as_str(),
                    "upnp:class" => "object.item.audioitem.musictrack",
                    _ => t.title.as_str(),
                };
                let t_low = target.to_ascii_lowercase();
                match c.op {
                    SearchOp::Contains => t_low.contains(&c.value),
                    SearchOp::Equals => t_low == c.value,
                    SearchOp::DerivedFrom => true,
                }
            }
        };
        if idx == 0 {
            acc = hit;
        } else if c.join_or {
            acc = acc || hit;
        } else {
            acc = acc && hit;
        }
    }
    acc
}

pub struct LivePlayCounters {
    counts: std::sync::RwLock<HashMap<u64, (u32, i64)>>,
    update_id: AtomicU32,
}

impl LivePlayCounters {
    pub fn new(initial_update_id: u32) -> Self {
        Self {
            counts: std::sync::RwLock::new(HashMap::new()),
            update_id: AtomicU32::new(initial_update_id.max(1)),
        }
    }

    pub fn record(&self, track_id: u64, count: u32, ts: i64) {
        if let Ok(mut g) = self.counts.write() {
            g.insert(track_id, (count, ts));
        }
    }

    pub fn get(&self, track_id: u64) -> Option<(u32, i64)> {
        self.counts.read().ok()?.get(&track_id).copied()
    }

    pub fn system_update_id(&self) -> u32 {
        self.update_id.load(Ordering::Relaxed)
    }

    pub fn set_system_update_id(&self, id: u32) {
        self.update_id.store(id.max(1), Ordering::Relaxed);
    }
}

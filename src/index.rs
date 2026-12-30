use crate::model::{AudioFormat, LibraryStats, Playlist, Track};
use crate::subsonic::catalog::Catalog;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

/// Immutable, lock-free snapshot of the entire indexed music library.
/// Swapped atomically via ArcSwap after every scan so UPnP Browse/Search never blocks.
#[derive(Debug, Default)]
pub struct LibraryIndex {
    pub tracks: Arc<Vec<Track>>,
    pub track_by_id: Arc<HashMap<u64, usize>>,
    pub playlists: Vec<Playlist>,
    pub stats: LibraryStats,
    pub system_update_id: u32,
    /// Built on first use, so servers without Subsonic apps never pay for it.
    catalog: Arc<OnceLock<Catalog>>,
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
            tracks: Arc::new(tracks),
            track_by_id: Arc::new(track_by_id),
            playlists,
            stats,
            system_update_id,
            catalog: Arc::default(),
        }
    }

    /// The same tracks with other playlists; shares everything derived from the tracks.
    pub fn with_playlists(&self, playlists: Vec<Playlist>, system_update_id: u32) -> Self {
        let mut stats = self.stats.clone();
        stats.playlists = playlists.len();
        stats.system_update_id = system_update_id;
        Self {
            tracks: self.tracks.clone(),
            track_by_id: self.track_by_id.clone(),
            playlists,
            stats,
            system_update_id,
            catalog: self.catalog.clone(),
        }
    }

    /// Albums and artists as Subsonic apps see them.
    pub fn catalog(&self) -> &Catalog {
        self.catalog.get_or_init(|| Catalog::build(&self.tracks))
    }

    pub fn get_track(&self, id: u64) -> Option<&Track> {
        self.track_by_id.get(&id).and_then(|&idx| self.tracks.get(idx))
    }

    /// Evaluate UPnP ContentDirectory SearchCriteria for audio tracks (supports multi-value tags and parentheses).
    pub fn search_tracks(&self, criteria: &str, max_results: usize) -> Vec<&Track> {
        let parsed = parse_search_query(criteria);
        if parsed.clauses.is_empty() {
            return self.tracks.iter().take(max_results).collect();
        }
        let mut results = Vec::new();
        for t in self.tracks.iter() {
            if matches_track_clauses(t, &parsed.clauses) {
                results.push(t);
                if results.len() >= max_results {
                    break;
                }
            }
        }
        results
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchClass {
    Any,
    Track,
    Album,
    Artist,
    Composer,
    Genre,
    Playlist,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchOp {
    Contains,
    Equals,
}

#[derive(Debug, Clone)]
pub struct SearchClause {
    pub field: String,
    pub op: SearchOp,
    pub value: String,
    pub join_or: bool,
}

#[derive(Debug, Clone)]
pub struct ParsedSearch {
    pub target_class: SearchClass,
    pub clauses: Vec<SearchClause>,
}

pub fn parse_search_query(criteria: &str) -> ParsedSearch {
    let trimmed = criteria.trim();
    if trimmed.is_empty() || trimmed == "*" {
        return ParsedSearch {
            target_class: SearchClass::Any,
            clauses: Vec::new(),
        };
    }

    let mut target_class = SearchClass::Any;
    let mut clauses = Vec::new();
    let cleaned = trimmed.replace(['(', ')'], " ");
    let mut join_or = false;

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

            if field == "upnp:class" && (op_str == "derivedfrom" || op_str == "=") {
                if val.contains("musicalbum") || val.contains(".album") {
                    target_class = SearchClass::Album;
                } else if val.contains("musicartist") || val.contains(".person") {
                    target_class = SearchClass::Artist;
                } else if val.contains("musicgenre") || val.contains(".genre") {
                    target_class = SearchClass::Genre;
                } else if val.contains("playlist") {
                    target_class = SearchClass::Playlist;
                } else if val.contains("audioitem") || val.contains("musictrack") {
                    target_class = SearchClass::Track;
                }
                join_or = false;
                i += 3;
                continue;
            }

            let op = match op_str.as_str() {
                "contains" => Some(SearchOp::Contains),
                "=" => Some(SearchOp::Equals),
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

    ParsedSearch {
        target_class,
        clauses,
    }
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

pub fn eval_text_match(haystack: &str, op: SearchOp, needle_lower: &str) -> bool {
    let low = haystack.to_ascii_lowercase();
    match op {
        SearchOp::Contains => low.contains(needle_lower),
        SearchOp::Equals => low == needle_lower,
    }
}

pub fn matches_track_clauses(t: &Track, clauses: &[SearchClause]) -> bool {
    let mut acc = true;
    for (idx, c) in clauses.iter().enumerate() {
        let hit = match c.field.as_str() {
            "dc:title" => {
                eval_text_match(&t.title, c.op, &c.value)
                    || (!t.movement.is_empty() && eval_text_match(&t.movement, c.op, &c.value))
            }
            "upnp:artist" | "dc:creator" => {
                eval_text_match(&t.artist, c.op, &c.value)
                    || t.artists.iter().any(|a| eval_text_match(a, c.op, &c.value))
                    || eval_text_match(&t.album_artist, c.op, &c.value)
            }
            "upnp:albumartist" => {
                eval_text_match(&t.album_artist, c.op, &c.value)
                    || t.album_artists.iter().any(|a| eval_text_match(a, c.op, &c.value))
            }
            "upnp:album" => {
                eval_text_match(&t.album, c.op, &c.value)
                    || (!t.disc_subtitle.is_empty()
                        && eval_text_match(&t.disc_subtitle, c.op, &c.value))
            }
            "upnp:genre" => {
                eval_text_match(&t.genre, c.op, &c.value)
                    || t.genres.iter().any(|g| eval_text_match(g, c.op, &c.value))
            }
            "upnp:composer" => {
                eval_text_match(&t.composer, c.op, &c.value)
                    || t.composers.iter().any(|x| eval_text_match(x, c.op, &c.value))
            }
            _ => eval_text_match(&t.title, c.op, &c.value),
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

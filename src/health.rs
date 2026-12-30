//! Read-only library audit over the in-memory index.

use crate::model::Track;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// The report lists at most this many findings per category; `count` is always the real total.
const MAX_ITEMS: usize = 200;
const DUPLICATE_DURATION_TOLERANCE_MS: u64 = 2_000;

#[derive(Debug, Serialize)]
pub struct HealthItem {
    pub title: String,
    pub detail: String,
    pub paths: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct HealthCategory {
    pub id: &'static str,
    pub count: usize,
    pub items: Vec<HealthItem>,
}

#[derive(Debug, Serialize)]
pub struct HealthReport {
    pub tracks: usize,
    pub albums: usize,
    pub categories: Vec<HealthCategory>,
}

/// Compare names the way a listener would: ignore case, punctuation and spacing.
fn fold(s: &str) -> String {
    let folded: String = s
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    // Titles such as "???" would otherwise all collapse into one empty key.
    if folded.is_empty() { s.trim().to_string() } else { folded }
}

fn is_unknown(s: &str) -> bool {
    s.trim().is_empty() || s.starts_with("[Unknown")
}

fn album_label(t: &Track) -> String {
    format!("{} – {}", t.album_artist, t.album)
}

fn folders<'a>(tracks: impl IntoIterator<Item = &'a Track>) -> Vec<String> {
    let set: BTreeSet<&str> = tracks.into_iter().map(|t| t.folder.as_str()).collect();
    set.into_iter().map(String::from).collect()
}

fn quoted(names: &BTreeSet<&str>) -> String {
    names
        .iter()
        .map(|n| format!("“{n}”"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn category(id: &'static str, mut items: Vec<HealthItem>) -> HealthCategory {
    items.sort_by_cached_key(|i| i.title.to_lowercase());
    let count = items.len();
    items.truncate(MAX_ITEMS);
    HealthCategory { id, count, items }
}

pub fn audit_library(tracks: &[Track]) -> HealthReport {
    let mut albums: BTreeMap<(&str, &str), Vec<&Track>> = BTreeMap::new();
    let mut by_folder_album: BTreeMap<(&str, String), Vec<&Track>> = BTreeMap::new();
    let mut by_folded_album: BTreeMap<(String, String), Vec<&Track>> = BTreeMap::new();
    let mut by_song: BTreeMap<(String, String, String), Vec<&Track>> = BTreeMap::new();
    for t in tracks {
        albums.entry((&t.album_artist, &t.album)).or_default().push(t);
        if !is_unknown(&t.album) {
            let album = fold(&t.album);
            by_folder_album.entry((&t.folder, album.clone())).or_default().push(t);
            by_folded_album
                .entry((fold(&t.album_artist), album.clone()))
                .or_default()
                .push(t);
            if !is_unknown(&t.artist) {
                by_song
                    .entry((fold(&t.artist), album, fold(&t.title)))
                    .or_default()
                    .push(t);
            }
        }
    }

    // Per-album problems: one finding per album, not one per track.
    let per_album = |missing: fn(&Track) -> bool| {
        albums
            .values()
            .filter_map(|ts| {
                let hit: Vec<&Track> = ts.iter().copied().filter(|t| missing(t)).collect();
                (!hit.is_empty()).then(|| HealthItem {
                    title: album_label(hit[0]),
                    detail: format!("{} of {} tracks", hit.len(), ts.len()),
                    paths: folders(hit),
                })
            })
            .collect::<Vec<_>>()
    };

    let album_artists = by_folder_album
        .values()
        .filter_map(|ts| {
            let names: BTreeSet<&str> = ts.iter().map(|t| t.album_artist.as_str()).collect();
            (names.len() > 1).then(|| HealthItem {
                title: ts[0].album.clone(),
                detail: format!("Album artists: {}", quoted(&names)),
                paths: folders(ts.iter().copied()),
            })
        })
        .collect();

    let split = by_folded_album
        .values()
        .filter_map(|ts| {
            let names: BTreeSet<&str> = ts.iter().map(|t| t.album.as_str()).collect();
            (names.len() > 1).then(|| HealthItem {
                title: album_label(ts[0]),
                detail: format!("Listed separately as {}", quoted(&names)),
                paths: folders(ts.iter().copied()),
            })
        })
        .collect();

    let mut duplicates = Vec::new();
    for ts in by_song.values_mut().filter(|ts| ts.len() > 1) {
        ts.sort_by_key(|t| t.duration_ms);
        for group in ts.chunk_by(|a, b| {
            b.duration_ms - a.duration_ms <= DUPLICATE_DURATION_TOLERANCE_MS
        }) {
            // The same title twice on one disc in one folder is usually intentional (reprises).
            let slots: BTreeSet<_> = group.iter().map(|t| (t.disc_number, t.track_number)).collect();
            let one_folder = group.iter().all(|t| t.folder == group[0].folder);
            if group.len() < 2 || (one_folder && slots.len() == group.len()) {
                continue;
            }
            let formats: BTreeSet<&str> = group.iter().map(|t| t.format.display_type()).collect();
            let formats: Vec<&str> = formats.into_iter().collect();
            duplicates.push(HealthItem {
                title: format!("{} – {}", group[0].artist, group[0].title),
                detail: format!("{} files ({})", group.len(), formats.join(", ")),
                paths: group.iter().map(|t| t.path.clone()).collect(),
            });
        }
    }

    HealthReport {
        tracks: tracks.len(),
        albums: albums.len(),
        categories: vec![
            category("missing_art", per_album(|t| t.art_hash.is_none())),
            category("album_artist_mismatch", album_artists),
            category("split_album", split),
            category("missing_year", per_album(|t| t.year.is_none_or(|y| y <= 0))),
            category("missing_genre", per_album(|t| is_unknown(&t.genre))),
            category("duplicate_track", duplicates),
        ],
    }
}

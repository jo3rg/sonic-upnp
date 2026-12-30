use crate::config::{AToZGrouping, AppConfig, SmartViewMode, SortTagHandling};
use crate::icons::{category_slug, find_user_image};
use crate::index::{
    LibraryIndex, LivePlayCounters, SearchClass, SearchClause, eval_text_match,
    matches_track_clauses, parse_search_query,
};
use crate::model::{BrowseTreeNode, Track};
use crate::radio::{RadioStation, parse_user_radio_stations};
use crate::rules::{ControlPointPolicy, matches_smart_query};
use crate::transcode::EffectiveStream;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

const USER_IMAGE_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC.remove(b'.').remove(b'-').remove(b'_');
use rand::Rng;
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;

const STR_A_TO_Z: &str = "{_a_to_z_}";
const STR_NO_TRACK_LIST: &str = "{_no_track_list_}";

pub fn parse_browse_tree(text: &str) -> Vec<BrowseTreeNode> {
    let mut root_children: Vec<BrowseTreeNode> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();

    for raw in text.lines() {
        let line = raw.trim_end_matches('\r').trim();
        if line.is_empty() {
            continue;
        }
        let level = line.bytes().filter(|&b| b == b'\\').count();
        let mut label = line.rsplit('\\').next().unwrap_or(line).to_string();
        let mut a_to_z = false;
        let mut track_listing = true;
        if label.contains(STR_A_TO_Z) {
            label = label.replace(STR_A_TO_Z, "");
            a_to_z = true;
        }
        if label.contains(STR_NO_TRACK_LIST) {
            label = label.replace(STR_NO_TRACK_LIST, "");
            track_listing = false;
        }
        let label = label.trim().to_string();
        if label.is_empty() {
            continue;
        }

        let node = BrowseTreeNode {
            name: label,
            a_to_z,
            track_listing,
            children: Vec::new(),
        };

        if level > stack.len() {
            continue;
        }
        stack.truncate(level);

        let target_vec = get_vec_mut(&mut root_children, &stack);
        let idx = target_vec.len();
        target_vec.push(node);
        stack.push(idx);
    }

    root_children
}

fn get_vec_mut<'a>(
    root: &'a mut Vec<BrowseTreeNode>,
    path: &[usize],
) -> &'a mut Vec<BrowseTreeNode> {
    let mut cur = root;
    for &idx in path {
        cur = &mut cur[idx].children;
    }
    cur
}

pub fn serialize_browse_tree(nodes: &[BrowseTreeNode]) -> String {
    let mut out = String::new();
    serialize_rec(nodes, "", &mut out);
    out
}

fn serialize_rec(nodes: &[BrowseTreeNode], prefix: &str, out: &mut String) {
    for n in nodes {
        out.push_str(prefix);
        out.push_str(&n.name);
        if n.a_to_z {
            out.push_str(STR_A_TO_Z);
        }
        if !n.track_listing {
            out.push_str(STR_NO_TRACK_LIST);
        }
        out.push_str("\r\n");
        if !n.children.is_empty() {
            let next_prefix = format!("{}{}\\", prefix, n.name);
            serialize_rec(&n.children, &next_prefix, out);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowseFilter {
    pub field: String,
    pub value: String,
    pub exclude: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MixKind {
    Track,
    Album,
    DecadeRoot,
    Decade(Option<i32>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ObjectRef {
    Root,
    TreeNode {
        path: Vec<usize>,
        filters: Vec<BrowseFilter>,
        az_bucket: Option<String>,
        stream_override: Option<String>,
    },
    TreeValue {
        path: Vec<usize>,
        filters: Vec<BrowseFilter>,
        stream_override: Option<String>,
    },
    Dynamic {
        filters: Vec<BrowseFilter>,
        exclude_mode: bool,
        facet: Option<String>,
        az_bucket: Option<String>,
        stream_override: Option<String>,
    },
    TrackCollection {
        title: String,
        filters: Vec<BrowseFilter>,
        shuffle: bool,
        stream_override: Option<String>,
    },
    DynamicJukeboxAlbums {
        filters: Vec<BrowseFilter>,
        stream_override: Option<String>,
    },
    SmartFolder {
        index: usize,
        stream_override: Option<String>,
    },
    Playlist {
        index: usize,
        stream_override: Option<String>,
    },
    Folder {
        dir: String,
        stream_override: Option<String>,
    },
    Radio {
        kind: String,
    },
    Track {
        id: u64,
        stream_override: Option<String>,
    },
    VirtualItem {
        title: String,
        subtitle: String,
        url: String,
        mime: String,
    },
    Mix {
        kind: MixKind,
        filters: Vec<BrowseFilter>,
        stream_override: Option<String>,
    },
}

impl ObjectRef {
    pub fn encode(&self) -> String {
        if matches!(self, Self::Root) {
            return "0".to_string();
        }
        let bytes = postcard::to_allocvec(self).unwrap_or_default();
        format!("sa_{}", URL_SAFE_NO_PAD.encode(bytes))
    }

    pub fn decode(id: &str) -> Self {
        if id == "0" || id.is_empty() {
            return Self::Root;
        }
        if let Some(rest) = id.strip_prefix("sa_") {
            if let Ok(bytes) = URL_SAFE_NO_PAD.decode(rest) {
                if let Ok(obj) = postcard::from_bytes::<ObjectRef>(&bytes) {
                    return obj;
                }
            }
        }
        Self::Root
    }
}

#[derive(Debug, Clone)]
pub enum BrowseEntry {
    Container {
        id: String,
        parent_id: String,
        title: String,
        upnp_class: &'static str,
        child_count: usize,
        art_hash: Option<String>,
        icon_path: Option<String>,
        artist: Option<String>,
        album: Option<String>,
        genre: Option<String>,
        year: Option<i32>,
    },
    AudioTrack {
        id: String,
        parent_id: String,
        display_title: String,
        track: Track,
        stream_override: Option<EffectiveStream>,
    },
    RadioItem {
        id: String,
        parent_id: String,
        station: RadioStation,
    },
}

pub struct BrowseResult {
    pub entries: Vec<BrowseEntry>,
    pub total_matches: usize,
}

#[allow(clippy::too_many_arguments)]
pub fn browse_object(
    object_id: &str,
    browse_metadata: bool,
    start_index: usize,
    requested_count: usize,
    sort_criteria: &str,
    tree: &[BrowseTreeNode],
    index: &LibraryIndex,
    counters: &LivePlayCounters,
    cfg: &AppConfig,
    cp: &ControlPointPolicy,
    radio_browser_cache: &[RadioStation],
    tunein_cache: &[RadioStation],
    user_images_dir: Option<&Path>,
) -> BrowseResult {
    if cp.no_browse {
        return BrowseResult {
            entries: Vec::new(),
            total_matches: 0,
        };
    }

    let obj = ObjectRef::decode(object_id);
    if browse_metadata {
        let entry = build_metadata_entry(object_id, &obj, tree, index, cfg, cp);
        return BrowseResult {
            entries: vec![entry],
            total_matches: 1,
        };
    }

    let mut all = evaluate_children(
        object_id,
        &obj,
        tree,
        index,
        counters,
        cfg,
        cp,
        radio_browser_cache,
        tunein_cache,
    );

    // Attach custom user container images or built-in category badge icons to containers
    decorate_container_icons(&mut all, cfg, user_images_dir);

    // Apply optional UPnP SortCriteria requested by the control point
    if !sort_criteria.trim().is_empty() {
        apply_sort_criteria(&mut all, sort_criteria);
    }

    let total = all.len();
    let count = if requested_count == 0 {
        total.saturating_sub(start_index)
    } else {
        requested_count
    };
    let slice = all.into_iter().skip(start_index).take(count).collect();
    BrowseResult {
        entries: slice,
        total_matches: total,
    }
}

fn decorate_container_icons(
    entries: &mut [BrowseEntry],
    cfg: &AppConfig,
    user_images_dir: Option<&Path>,
) {
    for entry in entries.iter_mut() {
        if let BrowseEntry::Container {
            title,
            art_hash,
            icon_path,
            upnp_class,
            ..
        } = entry
        {
            // 1. User-uploaded custom image matching container title takes highest priority
            if let Some(dir) = user_images_dir {
                if let Some(fname) = find_user_image(dir, title) {
                    let enc = utf8_percent_encode(&fname, USER_IMAGE_ENCODE_SET).to_string();
                    *icon_path = Some(format!("/icon/user/{enc}"));
                    continue;
                }
            }
            // 2. Otherwise keep UpStream album art if present
            if art_hash.is_some() {
                continue;
            }
            // 3. Otherwise use built-in Sonic UPnP category/A-Z icon for structural containers
            if cfg.enable_category_icons && *upnp_class != "object.container.album.musicAlbum" {
                let slug = category_slug(title);
                *icon_path = Some(format!("/icon/cat/{slug}.png"));
            }
        }
    }
}

pub fn apply_sort_criteria(entries: &mut [BrowseEntry], criteria: &str) {
    let first = criteria.split(',').next().unwrap_or("").trim();
    if first.len() < 2 {
        return;
    }
    let desc = first.starts_with('-');
    let field = first.trim_start_matches(['+', '-']).trim().to_ascii_lowercase();

    entries.sort_by(|a, b| {
        let ord = match field.as_str() {
            "dc:title" => entry_title(a)
                .to_lowercase()
                .cmp(&entry_title(b).to_lowercase()),
            "upnp:artist" | "dc:creator" => entry_artist(a)
                .to_lowercase()
                .cmp(&entry_artist(b).to_lowercase()),
            "upnp:album" => entry_album(a)
                .to_lowercase()
                .cmp(&entry_album(b).to_lowercase()),
            "upnp:originaltracknumber" => entry_track_num(a).cmp(&entry_track_num(b)),
            "dc:date" => entry_year(a).cmp(&entry_year(b)),
            _ => std::cmp::Ordering::Equal,
        };
        if desc { ord.reverse() } else { ord }
    });
}

fn entry_title(e: &BrowseEntry) -> &str {
    match e {
        BrowseEntry::Container { title, .. } => title,
        BrowseEntry::AudioTrack { display_title, .. } => display_title,
        BrowseEntry::RadioItem { station, .. } => &station.name,
    }
}

fn entry_artist(e: &BrowseEntry) -> &str {
    match e {
        BrowseEntry::Container { artist, title, .. } => artist.as_deref().unwrap_or(title),
        BrowseEntry::AudioTrack { track, .. } => &track.artist,
        BrowseEntry::RadioItem { station, .. } => &station.name,
    }
}

fn entry_album(e: &BrowseEntry) -> &str {
    match e {
        BrowseEntry::Container { album, title, .. } => album.as_deref().unwrap_or(title),
        BrowseEntry::AudioTrack { track, .. } => &track.album,
        BrowseEntry::RadioItem { station, .. } => &station.genre,
    }
}

fn entry_track_num(e: &BrowseEntry) -> u32 {
    match e {
        BrowseEntry::AudioTrack { track, .. } => track.track_number.unwrap_or(9999),
        _ => 0,
    }
}

fn entry_year(e: &BrowseEntry) -> i32 {
    match e {
        BrowseEntry::Container { year, .. } => year.unwrap_or(0),
        BrowseEntry::AudioTrack { track, .. } => track.year.unwrap_or(0),
        _ => 0,
    }
}

fn build_metadata_entry(
    object_id: &str,
    obj: &ObjectRef,
    tree: &[BrowseTreeNode],
    index: &LibraryIndex,
    cfg: &AppConfig,
    cp: &ControlPointPolicy,
) -> BrowseEntry {
    match obj {
        ObjectRef::Root => mk_container(
            "0".to_string(),
            "-1".to_string(),
            cfg.friendly_name.clone(),
            "object.container",
            tree.len(),
            None,
        ),
        ObjectRef::Track { id, stream_override } => {
            if let Some(t) = index.get_track(*id) {
                return BrowseEntry::AudioTrack {
                    id: object_id.to_string(),
                    parent_id: "0".to_string(),
                    display_title: format_track_title(t, false, cfg, cp),
                    track: t.clone(),
                    stream_override: EffectiveStream::from_query(stream_override.as_deref()),
                };
            }
            mk_container(object_id.to_string(), "0".to_string(), "Unknown".to_string(), "object.container", 0, None)
        }
        ObjectRef::TreeNode { path, .. } => {
            let title = resolve_node(tree, path)
                .map(|n| n.name.clone())
                .unwrap_or_else(|| "Container".to_string());
            mk_container(object_id.to_string(), "0".to_string(), title, "object.container", 0, None)
        }
        ObjectRef::TreeValue { filters, .. } => {
            let title = filters
                .last()
                .map(|f| f.value.clone())
                .unwrap_or_else(|| "Items".to_string());
            mk_container(object_id.to_string(), "0".to_string(), title, "object.container.album.musicAlbum", 0, None)
        }
        ObjectRef::Mix { kind, .. } => {
            let (title, class) = match kind {
                MixKind::Track => ("Track Mix".to_string(), "object.container.playlistContainer"),
                MixKind::Album => ("Album Mix".to_string(), "object.container.playlistContainer"),
                MixKind::DecadeRoot => ("Decade Mix".to_string(), "object.container.storageFolder"),
                MixKind::Decade(Some(d)) => {
                    (format!("{d}s Mix"), "object.container.playlistContainer")
                }
                MixKind::Decade(None) => (
                    "[Random Decade]".to_string(),
                    "object.container.playlistContainer",
                ),
            };
            mk_container(object_id.to_string(), "0".to_string(), title, class, 0, None)
        }
        _ => mk_container(object_id.to_string(), "0".to_string(), "Container".to_string(), "object.container", 0, None),
    }
}

fn mk_container(
    id: String,
    parent_id: String,
    title: String,
    upnp_class: &'static str,
    child_count: usize,
    art_hash: Option<String>,
) -> BrowseEntry {
    BrowseEntry::Container {
        id,
        parent_id,
        title,
        upnp_class,
        child_count,
        art_hash,
        icon_path: None,
        artist: None,
        album: None,
        genre: None,
        year: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_children(
    parent_id: &str,
    obj: &ObjectRef,
    tree: &[BrowseTreeNode],
    index: &LibraryIndex,
    counters: &LivePlayCounters,
    cfg: &AppConfig,
    cp: &ControlPointPolicy,
    radio_browser_cache: &[RadioStation],
    tunein_cache: &[RadioStation],
) -> Vec<BrowseEntry> {
    match obj {
        ObjectRef::Root => {
            let mut entries = Vec::with_capacity(tree.len());
            for (i, node) in tree.iter().enumerate() {
                if cp.simple_browse
                    && !matches!(
                        node.name.as_str(),
                        "Album Artist" | "Artist" | "Album" | "Title" | "Genre" | "Playlists"
                    )
                {
                    continue;
                }
                let child_ref = ObjectRef::TreeNode {
                    path: vec![i],
                    filters: Vec::new(),
                    az_bucket: None,
                    stream_override: None,
                };
                entries.push(mk_container(
                    child_ref.encode(),
                    parent_id.to_string(),
                    node.name.clone(),
                    "object.container.storageFolder",
                    node.children.len(),
                    None,
                ));
            }
            entries
        }
        ObjectRef::TreeNode {
            path,
            filters,
            az_bucket,
            stream_override,
        } => {
            let Some(node) = resolve_node(tree, path) else {
                return Vec::new();
            };
            evaluate_tree_node(
                parent_id,
                node,
                path,
                filters,
                az_bucket.as_deref(),
                stream_override.as_deref(),
                tree,
                index,
                counters,
                cfg,
                cp,
                radio_browser_cache,
                tunein_cache,
            )
        }
        ObjectRef::TreeValue {
            path,
            filters,
            stream_override,
        } => {
            let node = resolve_node(tree, path);
            let matching = filter_tracks(index, filters, cfg);
            let mut out = Vec::new();

            if let Some(n) = node {
                if !n.children.is_empty() {
                    if n.children.len() == 1 && n.children[0].name.eq_ignore_ascii_case("root") {
                        for (i, rnode) in tree.iter().enumerate() {
                            if matches!(
                                rnode.name.as_str(),
                                "Additional" | "Dynamic Browsing" | "Internet Radio" | "Playlists"
                            ) {
                                continue;
                            }
                            let cref = ObjectRef::TreeNode {
                                path: vec![i],
                                filters: filters.clone(),
                                az_bucket: None,
                                stream_override: stream_override.clone(),
                            };
                            out.push(mk_container(
                                cref.encode(),
                                parent_id.to_string(),
                                rnode.name.clone(),
                                "object.container",
                                matching.len(),
                                first_art(&matching, cfg),
                            ));
                        }
                    } else if n.children.len() == 1
                        && is_grouping_category(&n.children[0].name)
                        && !n.children[0].a_to_z
                    {
                        let mut child_path = path.clone();
                        child_path.push(0);
                        let sub = evaluate_tree_node(
                            parent_id,
                            &n.children[0],
                            &child_path,
                            filters,
                            None,
                            stream_override.as_deref(),
                            tree,
                            index,
                            counters,
                            cfg,
                            cp,
                            radio_browser_cache,
                            tunein_cache,
                        );
                        out.extend(sub);
                    } else {
                        for (ci, child) in n.children.iter().enumerate() {
                            let mut child_path = path.clone();
                            child_path.push(ci);
                            let cref = ObjectRef::TreeNode {
                                path: child_path,
                                filters: filters.clone(),
                                az_bucket: None,
                                stream_override: stream_override.clone(),
                            };
                            out.push(mk_container(
                                cref.encode(),
                                parent_id.to_string(),
                                child.name.clone(),
                                "object.container",
                                matching.len(),
                                first_art(&matching, cfg),
                            ));
                        }
                    }

                    if cfg.show_all_and_shuffle && !matching.is_empty() && n.track_listing {
                        push_all_and_shuffle(&mut out, parent_id, filters, stream_override, &matching, cfg);
                    }
                    if !out.is_empty() && (!n.track_listing || !n.children.is_empty()) {
                        return out;
                    }
                }
            }

            let is_album_view = filters
                .last()
                .map(|f| f.field.eq_ignore_ascii_case("Album") || f.field.eq_ignore_ascii_case("Work"))
                .unwrap_or(false);
            let mut sorted = matching;
            sort_album_tracks(&mut sorted);
            let ov = EffectiveStream::from_query(stream_override.as_deref());
            for t in sorted {
                let tid = ObjectRef::Track {
                    id: t.id,
                    stream_override: stream_override.clone(),
                }
                .encode();
                out.push(BrowseEntry::AudioTrack {
                    id: tid,
                    parent_id: parent_id.to_string(),
                    display_title: format_track_title(t, is_album_view, cfg, cp),
                    track: t.clone(),
                    stream_override: ov,
                });
            }
            out
        }
        ObjectRef::Dynamic {
            filters,
            exclude_mode,
            facet,
            az_bucket,
            stream_override,
        } => evaluate_dynamic(
            parent_id,
            filters,
            *exclude_mode,
            facet.as_deref(),
            az_bucket.as_deref(),
            stream_override.as_deref(),
            index,
            cfg,
        ),
        ObjectRef::TrackCollection {
            filters,
            shuffle,
            stream_override,
            ..
        } => {
            let mut tracks = filter_tracks(index, filters, cfg);
            if *shuffle {
                let limit = cfg.dynamic_playlist_count.clamp(10, 500);
                tracks = smart_shuffle_tracks(tracks, counters, cfg, limit);
            } else {
                sort_album_tracks(&mut tracks);
            }
            let ov = EffectiveStream::from_query(stream_override.as_deref());
            tracks
                .into_iter()
                .map(|t| BrowseEntry::AudioTrack {
                    id: ObjectRef::Track {
                        id: t.id,
                        stream_override: stream_override.clone(),
                    }
                    .encode(),
                    parent_id: parent_id.to_string(),
                    display_title: format_track_title(t, false, cfg, cp),
                    track: t.clone(),
                    stream_override: ov,
                })
                .collect()
        }
        ObjectRef::DynamicJukeboxAlbums {
            filters,
            stream_override,
        } => evaluate_smart_albums(
            parent_id,
            "Jukebox Album Selection",
            &[],
            filters,
            stream_override,
            index,
            counters,
            cfg,
        ),
        ObjectRef::SmartFolder {
            index: sf_idx,
            stream_override,
        } => evaluate_custom_smart_folder(
            parent_id,
            *sf_idx,
            stream_override,
            index,
            counters,
            cfg,
            cp,
        ),
        ObjectRef::Playlist {
            index: pl_idx,
            stream_override,
        } => {
            let Some(pl) = index.playlists.get(*pl_idx) else {
                return Vec::new();
            };
            let ov = EffectiveStream::from_query(stream_override.as_deref());
            pl.track_ids
                .iter()
                .filter_map(|&id| index.get_track(id))
                .map(|t| BrowseEntry::AudioTrack {
                    id: ObjectRef::Track {
                        id: t.id,
                        stream_override: stream_override.clone(),
                    }
                    .encode(),
                    parent_id: parent_id.to_string(),
                    display_title: format_track_title(t, false, cfg, cp),
                    track: t.clone(),
                    stream_override: ov,
                })
                .collect()
        }
        ObjectRef::Folder {
            dir,
            stream_override,
        } => evaluate_folder(parent_id, dir, stream_override.as_deref(), index, cfg, cp),
        ObjectRef::Radio { kind } => {
            evaluate_radio(parent_id, kind, cfg, radio_browser_cache, tunein_cache)
        }
        ObjectRef::Mix {
            kind,
            filters,
            stream_override,
        } => match kind {
            MixKind::Track => evaluate_smart_tracks(
                parent_id,
                "Track Mix",
                filters,
                stream_override,
                index,
                counters,
                cfg,
                cp,
            ),
            MixKind::Album => evaluate_album_mix(
                parent_id,
                filters,
                stream_override,
                index,
                counters,
                cfg,
                cp,
            ),
            MixKind::DecadeRoot => {
                evaluate_decade_mix_root(parent_id, filters, stream_override, index, cfg)
            }
            MixKind::Decade(decade) => evaluate_decade_mix_tracks(
                parent_id,
                *decade,
                filters,
                stream_override,
                index,
                counters,
                cfg,
                cp,
            ),
        },
        ObjectRef::Track { .. } | ObjectRef::VirtualItem { .. } => Vec::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_tree_node(
    parent_id: &str,
    node: &BrowseTreeNode,
    path: &[usize],
    filters: &[BrowseFilter],
    az_bucket: Option<&str>,
    stream_override: Option<&str>,
    tree: &[BrowseTreeNode],
    index: &LibraryIndex,
    counters: &LivePlayCounters,
    cfg: &AppConfig,
    cp: &ControlPointPolicy,
    radio_browser_cache: &[RadioStation],
    tunein_cache: &[RadioStation],
) -> Vec<BrowseEntry> {
    let name = node.name.as_str();
    let ov_opt = stream_override.map(String::from);
    let ov = EffectiveStream::from_query(stream_override);

    match name {
        "Additional" => node
            .children
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let mut cp_path = path.to_vec();
                cp_path.push(i);
                mk_container(
                    ObjectRef::TreeNode {
                        path: cp_path,
                        filters: filters.to_vec(),
                        az_bucket: None,
                        stream_override: ov_opt.clone(),
                    }
                    .encode(),
                    parent_id.to_string(),
                    c.name.clone(),
                    "object.container.storageFolder",
                    c.children.len(),
                    None,
                )
            })
            .collect(),

        "Mixes" => {
            if !node.children.is_empty() {
                node.children
                    .iter()
                    .enumerate()
                    .map(|(i, c)| {
                        let mut cp_path = path.to_vec();
                        cp_path.push(i);
                        let class = match c.name.as_str() {
                            "Track Mix" | "Album Mix" => "object.container.playlistContainer",
                            _ => "object.container.storageFolder",
                        };
                        mk_container(
                            ObjectRef::TreeNode {
                                path: cp_path,
                                filters: filters.to_vec(),
                                az_bucket: None,
                                stream_override: ov_opt.clone(),
                            }
                            .encode(),
                            parent_id.to_string(),
                            c.name.clone(),
                            class,
                            c.children.len(),
                            None,
                        )
                    })
                    .collect()
            } else {
                // Fallback when a custom browse tree includes "Mixes" without explicit children.
                let matching = filter_tracks(index, filters, cfg);
                let limit = cfg.dynamic_playlist_count.clamp(10, 500);
                let art = first_art(&matching, cfg);
                vec![
                    mk_container(
                        ObjectRef::Mix {
                            kind: MixKind::Track,
                            filters: filters.to_vec(),
                            stream_override: ov_opt.clone(),
                        }
                        .encode(),
                        parent_id.to_string(),
                        "Track Mix".to_string(),
                        "object.container.playlistContainer",
                        matching.len().min(limit),
                        art.clone(),
                    ),
                    mk_container(
                        ObjectRef::Mix {
                            kind: MixKind::Album,
                            filters: filters.to_vec(),
                            stream_override: ov_opt.clone(),
                        }
                        .encode(),
                        parent_id.to_string(),
                        "Album Mix".to_string(),
                        "object.container.playlistContainer",
                        matching.len().min(limit),
                        art.clone(),
                    ),
                    mk_container(
                        ObjectRef::Mix {
                            kind: MixKind::DecadeRoot,
                            filters: filters.to_vec(),
                            stream_override: ov_opt.clone(),
                        }
                        .encode(),
                        parent_id.to_string(),
                        "Decade Mix".to_string(),
                        "object.container.storageFolder",
                        0,
                        art,
                    ),
                ]
            }
        }

        "Dynamic Browsing" => evaluate_dynamic(
            parent_id,
            filters,
            false,
            None,
            None,
            stream_override,
            index,
            cfg,
        ),

        "Playlists" => index
            .playlists
            .iter()
            .enumerate()
            .map(|(i, pl)| {
                mk_container(
                    ObjectRef::Playlist {
                        index: i,
                        stream_override: ov_opt.clone(),
                    }
                    .encode(),
                    parent_id.to_string(),
                    pl.name.clone(),
                    "object.container.playlistContainer",
                    pl.track_ids.len(),
                    None,
                )
            })
            .collect(),

        "Folders & Filename Browsing" => {
            evaluate_folder(parent_id, "", stream_override, index, cfg, cp)
        }

        "Internet Radio" => {
            evaluate_radio(parent_id, "root", cfg, radio_browser_cache, tunein_cache)
        }
        "TuneIn Internet Radio" => {
            evaluate_radio(parent_id, "tunein", cfg, radio_browser_cache, tunein_cache)
        }
        "RadioBrowser" => {
            evaluate_radio(parent_id, "radiobrowser", cfg, radio_browser_cache, tunein_cache)
        }
        "User Radio Stations" => {
            evaluate_radio(parent_id, "user", cfg, radio_browser_cache, tunein_cache)
        }

        "Stream As" => {
            let modes = [
                ("Stream as WAV", "wav"),
                ("Stream as LPCM", "lpcm"),
                ("Stream as MP3", "mp3"),
                ("Stream as FLAC", "flac"),
                ("Stream as DoP (DSD over PCM)", "dop"),
            ];
            modes
                .into_iter()
                .map(|(label, tag)| {
                    mk_container(
                        ObjectRef::TreeValue {
                            path: path.to_vec(),
                            filters: filters.to_vec(),
                            stream_override: Some(tag.to_string()),
                        }
                        .encode(),
                        parent_id.to_string(),
                        label.to_string(),
                        "object.container",
                        tree.len(),
                        None,
                    )
                })
                .collect()
        }

        "[Details]" => {
            let matching = filter_tracks(index, filters, cfg);
            let mut out = Vec::new();
            for t in matching.into_iter().take(200) {
                let info = format!(
                    "{} | {} | {} | {} | {} kbps",
                    t.title,
                    t.format.display_type(),
                    t.bits_label(),
                    t.frequency_label(),
                    t.bitrate_kbps
                );
                out.push(BrowseEntry::AudioTrack {
                    id: ObjectRef::Track {
                        id: t.id,
                        stream_override: ov_opt.clone(),
                    }
                    .encode(),
                    parent_id: parent_id.to_string(),
                    display_title: info,
                    track: t.clone(),
                    stream_override: ov,
                });
            }
            out
        }

        "Title" => {
            let mut matching = filter_tracks(index, filters, cfg);
            matching.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
            let auto_az = cfg.auto_az_threshold > 0 && matching.len() > cfg.auto_az_threshold;
            if ((node.a_to_z && matching.len() > 25) || auto_az) && az_bucket.is_none() {
                return build_az_buckets(
                    parent_id,
                    path,
                    filters,
                    &ov_opt,
                    matching.iter().map(|t| (t.title.as_str(), t.art_hash.as_deref())),
                    cfg,
                );
            }
            if let Some(bucket) = az_bucket {
                matching.retain(|t| az_bucket_for(&t.title, cfg.a_to_z_grouping) == bucket);
            }
            matching
                .into_iter()
                .map(|t| BrowseEntry::AudioTrack {
                    id: ObjectRef::Track {
                        id: t.id,
                        stream_override: ov_opt.clone(),
                    }
                    .encode(),
                    parent_id: parent_id.to_string(),
                    display_title: if !cfg.track_title_template.trim().is_empty() {
                        format_track_title(t, false, cfg, cp)
                    } else if cfg.title_with_artist && !cp.no_end_artist {
                        format!("{} - {}", t.title, t.artist)
                    } else {
                        t.title.clone()
                    },
                    track: t.clone(),
                    stream_override: ov,
                })
                .collect()
        }

        "New Albums" | "Recent Albums" | "Top Albums" | "Least Played Albums"
        | "Jukebox Album Selection" | "Recently Added (30 Days)"
        | "Recently Added (90 Days)" | "Hi-Res Audio" => evaluate_smart_albums(
            parent_id,
            name,
            path,
            filters,
            &ov_opt,
            index,
            counters,
            cfg,
        ),

        "New Tracks" | "Recent Tracks" | "Top Tracks" | "Least Played Tracks"
        | "Never Played" | "Forgotten Gems" | "Jukebox Track Selection" | "Track Mix" => {
            evaluate_smart_tracks(
                parent_id,
                name,
                filters,
                &ov_opt,
                index,
                counters,
                cfg,
                cp,
            )
        }

        "Album Mix" => evaluate_album_mix(
            parent_id,
            filters,
            &ov_opt,
            index,
            counters,
            cfg,
            cp,
        ),

        "Decade Mix" => evaluate_decade_mix_root(
            parent_id,
            filters,
            &ov_opt,
            index,
            cfg,
        ),

        "Smart Folders" => evaluate_smart_folders_root(parent_id, &ov_opt, index, counters, cfg),

        "Top Artists" => evaluate_top_artists(
            parent_id,
            path,
            filters,
            &ov_opt,
            index,
            counters,
            cfg,
        ),

        "Album by Release" | "Album by Release (INV)" | "Album by Artist"
        | "Album Artist / Album" => evaluate_special_albums(
            parent_id,
            name,
            node,
            path,
            filters,
            az_bucket,
            &ov_opt,
            index,
            cfg,
        ),

        _ => evaluate_grouped_field(
            parent_id,
            name,
            node,
            path,
            filters,
            az_bucket,
            &ov_opt,
            index,
            cfg,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_grouped_field(
    parent_id: &str,
    field: &str,
    node: &BrowseTreeNode,
    path: &[usize],
    filters: &[BrowseFilter],
    az_bucket: Option<&str>,
    stream_override: &Option<String>,
    index: &LibraryIndex,
    cfg: &AppConfig,
) -> Vec<BrowseEntry> {
    let matching = filter_tracks(index, filters, cfg);
    let mut groups: HashMap<
        String,
        (String, usize, Option<String>, Option<String>, Option<i32>, u16, u32, &'static str),
    > = HashMap::new();

    for t in &matching {
        for (display_val, sort_val) in extract_field_values(t, field, cfg) {
            let entry = groups.entry(display_val.clone()).or_insert_with(|| {
                (
                    sort_val.to_ascii_lowercase(),
                    0,
                    t.art_hash.clone(),
                    Some(t.album_artist.clone()),
                    t.year,
                    t.bits_per_sample,
                    t.sample_rate,
                    t.format.display_type(),
                )
            });
            entry.1 += 1;
            if entry.2.is_none() && t.art_hash.is_some() {
                entry.2 = t.art_hash.clone();
            }
            if t.bits_per_sample > entry.5 {
                entry.5 = t.bits_per_sample;
            }
            if t.sample_rate > entry.6 {
                entry.6 = t.sample_rate;
            }
        }
    }

    if field == "Album" && filters.is_empty() && cfg.hide_albums_max_tracks > 0 {
        groups.retain(|_, v| v.1 > cfg.hide_albums_max_tracks);
    }

    let mut items: Vec<(
        String,
        String,
        usize,
        Option<String>,
        Option<String>,
        Option<i32>,
        u16,
        u32,
        &'static str,
    )> = groups
        .into_iter()
        .map(|(k, (sk, cnt, art, artist, year, bits, sr, fmt))| {
            (k, sk, cnt, art, artist, year, bits, sr, fmt)
        })
        .collect();

    if matches!(field, "Year" | "Decade") {
        items.sort_by(|a, b| b.0.cmp(&a.0));
    } else {
        items.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    }

    let auto_az = cfg.auto_az_threshold > 0 && items.len() > cfg.auto_az_threshold;
    if ((node.a_to_z && items.len() > 20) || auto_az) && az_bucket.is_none() {
        return build_az_buckets(
            parent_id,
            path,
            filters,
            stream_override,
            items.iter().map(|(name, sort_k, _, art, _, _, _, _, _)| {
                let key = if cfg.sort_tag_handling == SortTagHandling::IgnoreSort {
                    name.as_str()
                } else {
                    sort_k.as_str()
                };
                (key, art.as_deref())
            }),
            cfg,
        );
    }

    if let Some(bucket) = az_bucket {
        items.retain(|(name, sort_k, _, _, _, _, _, _, _)| {
            let key = if cfg.sort_tag_handling == SortTagHandling::IgnoreSort {
                name.as_str()
            } else {
                sort_k.as_str()
            };
            az_bucket_for(key, cfg.a_to_z_grouping) == bucket
        });
    }

    let upnp_class = match field {
        "Album" => "object.container.album.musicAlbum",
        "Album Artist" | "Artist" | "Composer" | "Conductor" | "Contributing Artist"
        | "Orchestra" | "Soloists" | "Chorus" => "object.container.person.musicArtist",
        "Genre" | "Style" | "Period" => "object.container.genre.musicGenre",
        _ => "object.container",
    };

    items
        .into_iter()
        .map(|(val, _, cnt, art, artist, year, bits, sr, fmt)| {
            let mut next_filters = filters.to_vec();
            next_filters.push(BrowseFilter {
                field: field.to_string(),
                value: val.clone(),
                exclude: false,
            });
            let display_title = if field == "Album" {
                format_album_title(
                    &val,
                    artist.as_deref().unwrap_or(""),
                    year,
                    bits,
                    sr,
                    fmt,
                    cfg,
                )
            } else {
                val.clone()
            };
            BrowseEntry::Container {
                id: ObjectRef::TreeValue {
                    path: path.to_vec(),
                    filters: next_filters,
                    stream_override: stream_override.clone(),
                }
                .encode(),
                parent_id: parent_id.to_string(),
                title: display_title,
                upnp_class,
                child_count: cnt,
                art_hash: if cfg.upstream_artwork || field == "Album" {
                    art
                } else {
                    None
                },
                icon_path: None,
                artist: if field == "Album" { artist } else { None },
                album: if field == "Album" { Some(val) } else { None },
                genre: None,
                year,
            }
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn evaluate_special_albums(
    parent_id: &str,
    mode: &str,
    node: &BrowseTreeNode,
    path: &[usize],
    filters: &[BrowseFilter],
    az_bucket: Option<&str>,
    stream_override: &Option<String>,
    index: &LibraryIndex,
    cfg: &AppConfig,
) -> Vec<BrowseEntry> {
    let matching = filter_tracks(index, filters, cfg);
    let mut albums: HashMap<(String, String), (usize, Option<i32>, Option<String>)> = HashMap::new();
    for t in &matching {
        let key = (t.album_artist.clone(), t.album.clone());
        let e = albums.entry(key).or_insert((0, t.year, t.art_hash.clone()));
        e.0 += 1;
        if e.1.is_none() {
            e.1 = t.year;
        }
        if e.2.is_none() && t.art_hash.is_some() {
            e.2 = t.art_hash.clone();
        }
    }

    let mut list: Vec<((String, String), usize, Option<i32>, Option<String>)> = albums
        .into_iter()
        .map(|(k, (cnt, yr, art))| (k, cnt, yr, art))
        .collect();

    match mode {
        "Album by Release" => list.sort_by(|a, b| {
            a.2.unwrap_or(9999)
                .cmp(&b.2.unwrap_or(9999))
                .then_with(|| a.0.1.to_lowercase().cmp(&b.0.1.to_lowercase()))
        }),
        "Album by Release (INV)" => list.sort_by(|a, b| {
            b.2.unwrap_or(0)
                .cmp(&a.2.unwrap_or(0))
                .then_with(|| a.0.1.to_lowercase().cmp(&b.0.1.to_lowercase()))
        }),
        _ => list.sort_by(|a, b| {
            a.0.0
                .to_lowercase()
                .cmp(&b.0.0.to_lowercase())
                .then_with(|| a.0.1.to_lowercase().cmp(&b.0.1.to_lowercase()))
        }),
    }

    let auto_az = cfg.auto_az_threshold > 0 && list.len() > cfg.auto_az_threshold;
    if ((node.a_to_z && list.len() > 20) || auto_az) && az_bucket.is_none() {
        return build_az_buckets(
            parent_id,
            path,
            filters,
            stream_override,
            list.iter().map(|((aa, _), _, _, art)| (aa.as_str(), art.as_deref())),
            cfg,
        );
    }
    if let Some(bucket) = az_bucket {
        list.retain(|((aa, _), _, _, _)| az_bucket_for(aa, cfg.a_to_z_grouping) == bucket);
    }

    list.into_iter()
        .map(|((aa, alb), cnt, yr, art)| {
            let mut next_filters = filters.to_vec();
            next_filters.push(BrowseFilter {
                field: "Album Artist".to_string(),
                value: aa.clone(),
                exclude: false,
            });
            next_filters.push(BrowseFilter {
                field: "Album".to_string(),
                value: alb.clone(),
                exclude: false,
            });
            let title = match mode {
                "Album by Release" | "Album by Release (INV)" => match yr {
                    Some(y) => format!("{y} - {alb} ({aa})"),
                    None => format!("{alb} ({aa})"),
                },
                _ => format!("{aa} - {alb}"),
            };
            BrowseEntry::Container {
                id: ObjectRef::TreeValue {
                    path: Vec::new(),
                    filters: next_filters,
                    stream_override: stream_override.clone(),
                }
                .encode(),
                parent_id: parent_id.to_string(),
                title,
                upnp_class: "object.container.album.musicAlbum",
                child_count: cnt,
                art_hash: art,
                icon_path: None,
                artist: Some(aa),
                album: Some(alb),
                genre: None,
                year: yr,
            }
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn evaluate_smart_albums(
    parent_id: &str,
    mode: &str,
    _path: &[usize],
    filters: &[BrowseFilter],
    stream_override: &Option<String>,
    index: &LibraryIndex,
    counters: &LivePlayCounters,
    cfg: &AppConfig,
) -> Vec<BrowseEntry> {
    let matching = filter_tracks(index, filters, cfg);
    let now_ts = Utc::now().timestamp();
    let mut map: HashMap<
        (String, String),
        (usize, i64, i64, u64, Option<String>, Option<i32>, bool, u16, u32, &'static str),
    > = HashMap::new();
    for t in &matching {
        let (pc, lp) = counters
            .get(t.id)
            .map(|(c, ts)| (c.max(t.play_count), ts.max(t.last_played.unwrap_or(0))))
            .unwrap_or((t.play_count, t.last_played.unwrap_or(0)));
        let is_hires = t.bits_per_sample >= 24 || t.sample_rate > 48_000 || t.format.is_dsd();
        let e = map
            .entry((t.album_artist.clone(), t.album.clone()))
            .or_insert((
                0,
                0,
                0,
                0,
                t.art_hash.clone(),
                t.year,
                is_hires,
                t.bits_per_sample,
                t.sample_rate,
                t.format.display_type(),
            ));
        e.0 += 1;
        e.1 = e.1.max(t.added_at);
        e.2 = e.2.max(lp);
        e.3 += pc as u64;
        if e.4.is_none() && t.art_hash.is_some() {
            e.4 = t.art_hash.clone();
        }
        e.6 = e.6 || is_hires;
        if t.bits_per_sample > e.7 {
            e.7 = t.bits_per_sample;
        }
        if t.sample_rate > e.8 {
            e.8 = t.sample_rate;
        }
    }

    let mut list: Vec<_> = map.into_iter().collect();
    match mode {
        "New Albums" => list.sort_by(|a, b| b.1.1.cmp(&a.1.1)),
        "Recently Added (30 Days)" => {
            let cutoff = now_ts - 30 * 86_400;
            list.retain(|a| a.1.1 >= cutoff);
            list.sort_by(|a, b| b.1.1.cmp(&a.1.1));
        }
        "Recently Added (90 Days)" => {
            let cutoff = now_ts - 90 * 86_400;
            list.retain(|a| a.1.1 >= cutoff);
            list.sort_by(|a, b| b.1.1.cmp(&a.1.1));
        }
        "Hi-Res Audio" => {
            list.retain(|a| a.1.6);
            list.sort_by(|a, b| a.0.1.to_lowercase().cmp(&b.0.1.to_lowercase()));
        }
        "Recent Albums" => {
            list.retain(|a| a.1.2 > 0);
            list.sort_by(|a, b| b.1.2.cmp(&a.1.2));
        }
        "Top Albums" => {
            list.sort_by(|a, b| b.1.3.cmp(&a.1.3).then_with(|| a.0.1.cmp(&b.0.1)));
        }
        "Least Played Albums" => {
            list.sort_by(|a, b| a.1.3.cmp(&b.1.3).then_with(|| a.0.1.cmp(&b.0.1)));
        }
        "Jukebox Album Selection" => {
            let mut rng = rand::thread_rng();
            list.shuffle(&mut rng);
        }
        _ => {}
    }

    let limit = cfg.dynamic_playlist_count.clamp(10, 500);
    list.into_iter()
        .take(limit)
        .map(|((aa, alb), (cnt, _, _, _, art, yr, _, bits, sr, fmt))| {
            let mut next_filters = filters.to_vec();
            next_filters.push(BrowseFilter {
                field: "Album Artist".to_string(),
                value: aa.clone(),
                exclude: false,
            });
            next_filters.push(BrowseFilter {
                field: "Album".to_string(),
                value: alb.clone(),
                exclude: false,
            });
            let title = if !cfg.album_title_template.trim().is_empty() {
                format_album_title(&alb, &aa, yr, bits, sr, fmt, cfg)
            } else if mode == "Hi-Res Audio" {
                let khz = if sr % 1000 == 0 {
                    format!("{}", sr / 1000)
                } else {
                    format!("{:.1}", sr as f64 / 1000.0)
                };
                format!("{alb} - {aa} [{bits}/{khz}]")
            } else {
                format!("{alb} - {aa}")
            };
            BrowseEntry::Container {
                id: ObjectRef::TreeValue {
                    path: Vec::new(),
                    filters: next_filters,
                    stream_override: stream_override.clone(),
                }
                .encode(),
                parent_id: parent_id.to_string(),
                title,
                upnp_class: "object.container.album.musicAlbum",
                child_count: cnt,
                art_hash: art,
                icon_path: None,
                artist: Some(aa),
                album: Some(alb),
                genre: None,
                year: yr,
            }
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn evaluate_smart_tracks(
    parent_id: &str,
    mode: &str,
    filters: &[BrowseFilter],
    stream_override: &Option<String>,
    index: &LibraryIndex,
    counters: &LivePlayCounters,
    cfg: &AppConfig,
    cp: &ControlPointPolicy,
) -> Vec<BrowseEntry> {
    let mut tracks = filter_tracks(index, filters, cfg);
    let now_ts = Utc::now().timestamp();
    let score = |t: &Track| -> (u32, i64) {
        counters
            .get(t.id)
            .map(|(c, ts)| (c.max(t.play_count), ts.max(t.last_played.unwrap_or(0))))
            .unwrap_or((t.play_count, t.last_played.unwrap_or(0)))
    };

    let limit = cfg.dynamic_playlist_count.clamp(10, 500);
    match mode {
        "New Tracks" => tracks.sort_by(|a, b| b.added_at.cmp(&a.added_at)),
        "Recent Tracks" => {
            tracks.retain(|t| score(t).1 > 0);
            tracks.sort_by(|a, b| score(b).1.cmp(&score(a).1));
        }
        "Top Tracks" => tracks.sort_by(|a, b| score(b).0.cmp(&score(a).0)),
        "Least Played Tracks" => tracks.sort_by(|a, b| score(a).0.cmp(&score(b).0)),
        "Never Played" => {
            tracks.retain(|t| score(t).0 == 0);
            tracks.sort_by(|a, b| b.added_at.cmp(&a.added_at));
        }
        "Forgotten Gems" => {
            let stale_cutoff = now_ts - 90 * 86_400;
            let mut stale: Vec<&Track> = tracks
                .iter()
                .copied()
                .filter(|t| {
                    let (pc, lp) = score(t);
                    pc > 0 && lp > 0 && lp <= stale_cutoff
                })
                .collect();
            if stale.is_empty() {
                stale = tracks
                    .into_iter()
                    .filter(|t| score(t).0 > 0)
                    .collect();
            }
            stale.sort_by(|a, b| {
                let (pa, la) = score(a);
                let (pb, lb) = score(b);
                la.cmp(&lb)
                    .then_with(|| b.rating.unwrap_or(0).cmp(&a.rating.unwrap_or(0)))
                    .then_with(|| pb.cmp(&pa))
            });
            tracks = stale;
        }
        "Jukebox Track Selection" | "Track Mix" => {
            tracks = smart_shuffle_tracks(tracks, counters, cfg, limit);
        }
        _ => {}
    }

    let ov = EffectiveStream::from_query(stream_override.as_deref());
    tracks
        .into_iter()
        .take(limit)
        .map(|t| BrowseEntry::AudioTrack {
            id: ObjectRef::Track {
                id: t.id,
                stream_override: stream_override.clone(),
            }
            .encode(),
            parent_id: parent_id.to_string(),
            display_title: format_track_title(t, false, cfg, cp),
            track: t.clone(),
            stream_override: ov,
        })
        .collect()
}

pub fn decade_for_year(year: i32) -> Option<i32> {
    if (1000..=2999).contains(&year) {
        Some((year / 10) * 10)
    } else {
        None
    }
}

/// Album Mix: randomly selects complete albums (respecting smart-shuffle weights and artist spacing)
/// and returns their tracks in album order, one full album after another, up to `limit` tracks.
pub fn build_album_mix_tracks<'a>(
    tracks: Vec<&'a Track>,
    counters: &LivePlayCounters,
    cfg: &AppConfig,
    limit: usize,
) -> Vec<&'a Track> {
    if tracks.is_empty() || limit == 0 {
        return Vec::new();
    }

    let mut groups: HashMap<(String, String), Vec<&'a Track>> = HashMap::new();
    for t in tracks {
        groups
            .entry((t.album_artist.clone(), t.album.clone()))
            .or_default()
            .push(t);
    }

    let mut rng = rand::thread_rng();
    let unplayed_w = cfg.smart_shuffle_unplayed_weight.clamp(1.0, 10.0) as f64;
    let spacing = cfg.smart_shuffle_artist_spacing.min(20);

    let mut pool: Vec<(Vec<&'a Track>, f64, String)> = groups
        .into_iter()
        .map(|((aa, _), mut album_tracks)| {
            sort_album_tracks(&mut album_tracks);
            let total_plays: u64 = album_tracks
                .iter()
                .map(|t| {
                    counters
                        .get(t.id)
                        .map(|(c, _)| c.max(t.play_count))
                        .unwrap_or(t.play_count) as u64
                })
                .sum();
            let avg_plays = total_plays as f64 / album_tracks.len().max(1) as f64;
            let w = if total_plays == 0 {
                unplayed_w
            } else {
                1.0 / (1.0 + avg_plays.ln_1p())
            };
            let artist_key = aa.to_ascii_lowercase();
            (album_tracks, w, artist_key)
        })
        .collect();

    pool.shuffle(&mut rng);

    let mut ordered_albums: Vec<Vec<&'a Track>> = Vec::with_capacity(pool.len());
    if !cfg.smart_shuffle_enabled || pool.len() <= 2 {
        ordered_albums.extend(pool.into_iter().map(|(tr, _, _)| tr));
    } else {
        let mut recent_artists: VecDeque<String> = VecDeque::with_capacity(spacing + 1);
        while !pool.is_empty() {
            let mut eligible_sum = 0.0;
            let mut has_eligible = false;
            for (_, w, a) in &pool {
                if spacing == 0 || !recent_artists.iter().any(|r| r == a) {
                    eligible_sum += *w;
                    has_eligible = true;
                }
            }
            let pick_idx = if has_eligible && eligible_sum > 0.0 {
                let mut r = rng.gen_range(0.0..eligible_sum);
                let mut chosen = 0;
                for (i, (_, w, a)) in pool.iter().enumerate() {
                    if spacing == 0 || !recent_artists.iter().any(|ra| ra == a) {
                        if r <= *w {
                            chosen = i;
                            break;
                        }
                        r -= *w;
                        chosen = i;
                    }
                }
                chosen
            } else {
                rng.gen_range(0..pool.len())
            };
            let (album_tracks, _, artist_key) = pool.swap_remove(pick_idx);
            ordered_albums.push(album_tracks);
            if spacing > 0 {
                recent_artists.push_back(artist_key);
                if recent_artists.len() > spacing {
                    recent_artists.pop_front();
                }
            }
        }
    }

    let mut out = Vec::with_capacity(limit);
    for album_tracks in ordered_albums {
        if out.is_empty() {
            // Always include at least one album, capping only if a single box set exceeds limit.
            out.extend(album_tracks.into_iter().take(limit));
            if out.len() >= limit {
                break;
            }
        } else if out.len() + album_tracks.len() <= limit {
            out.extend(album_tracks);
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn evaluate_album_mix(
    parent_id: &str,
    filters: &[BrowseFilter],
    stream_override: &Option<String>,
    index: &LibraryIndex,
    counters: &LivePlayCounters,
    cfg: &AppConfig,
    cp: &ControlPointPolicy,
) -> Vec<BrowseEntry> {
    let matching = filter_tracks(index, filters, cfg);
    let limit = cfg.dynamic_playlist_count.clamp(10, 500);
    let tracks = build_album_mix_tracks(matching, counters, cfg, limit);
    let ov = EffectiveStream::from_query(stream_override.as_deref());
    tracks
        .into_iter()
        .map(|t| BrowseEntry::AudioTrack {
            id: ObjectRef::Track {
                id: t.id,
                stream_override: stream_override.clone(),
            }
            .encode(),
            parent_id: parent_id.to_string(),
            display_title: format_track_title(t, false, cfg, cp),
            track: t.clone(),
            stream_override: ov,
        })
        .collect()
}

fn evaluate_decade_mix_root(
    parent_id: &str,
    filters: &[BrowseFilter],
    stream_override: &Option<String>,
    index: &LibraryIndex,
    cfg: &AppConfig,
) -> Vec<BrowseEntry> {
    let matching = filter_tracks(index, filters, cfg);
    let mut decades: BTreeMap<i32, (usize, Option<String>)> = BTreeMap::new();
    for t in &matching {
        if let Some(d) = t.year.and_then(decade_for_year) {
            let e = decades.entry(d).or_insert((0, None));
            e.0 += 1;
            if e.1.is_none() && t.art_hash.is_some() {
                e.1 = t.art_hash.clone();
            }
        }
    }
    if decades.is_empty() {
        return Vec::new();
    }

    let limit = cfg.dynamic_playlist_count.clamp(10, 500);
    let mut out = Vec::with_capacity(decades.len() + 1);
    out.push(mk_container(
        ObjectRef::Mix {
            kind: MixKind::Decade(None),
            filters: filters.to_vec(),
            stream_override: stream_override.clone(),
        }
        .encode(),
        parent_id.to_string(),
        "[Random Decade]".to_string(),
        "object.container.playlistContainer",
        matching.len().min(limit),
        first_art(&matching, cfg),
    ));

    for (d, (cnt, art)) in decades.into_iter().rev() {
        out.push(mk_container(
            ObjectRef::Mix {
                kind: MixKind::Decade(Some(d)),
                filters: filters.to_vec(),
                stream_override: stream_override.clone(),
            }
            .encode(),
            parent_id.to_string(),
            format!("{d}s"),
            "object.container.playlistContainer",
            cnt.min(limit),
            if cfg.upstream_artwork { art } else { None },
        ));
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn evaluate_decade_mix_tracks(
    parent_id: &str,
    decade: Option<i32>,
    filters: &[BrowseFilter],
    stream_override: &Option<String>,
    index: &LibraryIndex,
    counters: &LivePlayCounters,
    cfg: &AppConfig,
    cp: &ControlPointPolicy,
) -> Vec<BrowseEntry> {
    let matching = filter_tracks(index, filters, cfg);
    let chosen_decade = match decade {
        Some(d) => d,
        None => {
            let mut available: Vec<i32> = matching
                .iter()
                .filter_map(|t| t.year.and_then(decade_for_year))
                .collect();
            available.sort_unstable();
            available.dedup();
            let mut rng = rand::thread_rng();
            match available.choose(&mut rng) {
                Some(&d) => d,
                None => return Vec::new(),
            }
        }
    };

    let pool: Vec<&Track> = matching
        .into_iter()
        .filter(|t| t.year.and_then(decade_for_year) == Some(chosen_decade))
        .collect();
    let limit = cfg.dynamic_playlist_count.clamp(10, 500);
    let tracks = smart_shuffle_tracks(pool, counters, cfg, limit);
    let ov = EffectiveStream::from_query(stream_override.as_deref());
    tracks
        .into_iter()
        .map(|t| BrowseEntry::AudioTrack {
            id: ObjectRef::Track {
                id: t.id,
                stream_override: stream_override.clone(),
            }
            .encode(),
            parent_id: parent_id.to_string(),
            display_title: format_track_title(t, false, cfg, cp),
            track: t.clone(),
            stream_override: ov,
        })
        .collect()
}

fn evaluate_smart_folders_root(
    parent_id: &str,
    stream_override: &Option<String>,
    index: &LibraryIndex,
    counters: &LivePlayCounters,
    cfg: &AppConfig,
) -> Vec<BrowseEntry> {
    let now_ts = Utc::now().timestamp();
    cfg.smart_folders
        .iter()
        .enumerate()
        .map(|(i, rule)| {
            let mut art = None;
            let mut cnt = 0usize;
            for t in index.tracks.iter() {
                let (pc, lp) = counters
                    .get(t.id)
                    .map(|(c, ts)| (c.max(t.play_count), Some(ts.max(t.last_played.unwrap_or(0)))))
                    .unwrap_or((t.play_count, t.last_played));
                if matches_smart_query(t, &rule.query, now_ts, pc, lp) {
                    cnt += 1;
                    if art.is_none() && cfg.upstream_artwork {
                        art = t.art_hash.clone();
                    }
                }
            }
            mk_container(
                ObjectRef::SmartFolder {
                    index: i,
                    stream_override: stream_override.clone(),
                }
                .encode(),
                parent_id.to_string(),
                rule.name.clone(),
                "object.container",
                cnt.min(rule.limit.max(10)),
                art,
            )
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn evaluate_custom_smart_folder(
    parent_id: &str,
    sf_idx: usize,
    stream_override: &Option<String>,
    index: &LibraryIndex,
    counters: &LivePlayCounters,
    cfg: &AppConfig,
    cp: &ControlPointPolicy,
) -> Vec<BrowseEntry> {
    let Some(rule) = cfg.smart_folders.get(sf_idx) else {
        return Vec::new();
    };
    let now_ts = Utc::now().timestamp();
    let mut matching: Vec<&Track> = index
        .tracks
        .iter()
        .filter(|t| {
            let (pc, lp) = counters
                .get(t.id)
                .map(|(c, ts)| (c.max(t.play_count), Some(ts.max(t.last_played.unwrap_or(0)))))
                .unwrap_or((t.play_count, t.last_played));
            matches_smart_query(t, &rule.query, now_ts, pc, lp)
        })
        .collect();

    let limit = rule.limit.clamp(10, 500);
    match rule.view_mode {
        SmartViewMode::Albums => {
            let mut albums: HashMap<
                (String, String),
                (usize, Option<i32>, Option<String>, u16, u32, &'static str),
            > = HashMap::new();
            for t in &matching {
                let e = albums.entry((t.album_artist.clone(), t.album.clone())).or_insert((
                    0,
                    t.year,
                    t.art_hash.clone(),
                    t.bits_per_sample,
                    t.sample_rate,
                    t.format.display_type(),
                ));
                e.0 += 1;
                if e.2.is_none() && t.art_hash.is_some() {
                    e.2 = t.art_hash.clone();
                }
            }
            let mut list: Vec<_> = albums.into_iter().collect();
            list.sort_by(|a, b| a.0.1.to_lowercase().cmp(&b.0.1.to_lowercase()));
            list.into_iter()
                .take(limit)
                .map(|((aa, alb), (cnt, yr, art, bits, sr, fmt))| {
                    let filters = vec![
                        BrowseFilter {
                            field: "Album Artist".to_string(),
                            value: aa.clone(),
                            exclude: false,
                        },
                        BrowseFilter {
                            field: "Album".to_string(),
                            value: alb.clone(),
                            exclude: false,
                        },
                    ];
                    let title = if !cfg.album_title_template.trim().is_empty() {
                        format_album_title(&alb, &aa, yr, bits, sr, fmt, cfg)
                    } else {
                        format!("{alb} - {aa}")
                    };
                    BrowseEntry::Container {
                        id: ObjectRef::TreeValue {
                            path: Vec::new(),
                            filters,
                            stream_override: stream_override.clone(),
                        }
                        .encode(),
                        parent_id: parent_id.to_string(),
                        title,
                        upnp_class: "object.container.album.musicAlbum",
                        child_count: cnt,
                        art_hash: art,
                        icon_path: None,
                        artist: Some(aa),
                        album: Some(alb),
                        genre: None,
                        year: yr,
                    }
                })
                .collect()
        }
        SmartViewMode::Shuffle | SmartViewMode::Tracks => {
            if rule.view_mode == SmartViewMode::Shuffle {
                matching = smart_shuffle_tracks(matching, counters, cfg, limit);
            } else {
                sort_album_tracks(&mut matching);
                matching.truncate(limit);
            }
            let ov = EffectiveStream::from_query(stream_override.as_deref());
            matching
                .into_iter()
                .map(|t| BrowseEntry::AudioTrack {
                    id: ObjectRef::Track {
                        id: t.id,
                        stream_override: stream_override.clone(),
                    }
                    .encode(),
                    parent_id: parent_id.to_string(),
                    display_title: format_track_title(t, false, cfg, cp),
                    track: t.clone(),
                    stream_override: ov,
                })
                .collect()
        }
    }
}

/// Smart Shuffle: weights unplayed & rarely played tracks higher while spacing out repeated artists.
pub fn smart_shuffle_tracks<'a>(
    mut tracks: Vec<&'a Track>,
    counters: &LivePlayCounters,
    cfg: &AppConfig,
    limit: usize,
) -> Vec<&'a Track> {
    let mut rng = rand::thread_rng();
    if !cfg.smart_shuffle_enabled || tracks.len() <= 2 {
        tracks.shuffle(&mut rng);
        tracks.truncate(limit);
        return tracks;
    }

    let unplayed_w = cfg.smart_shuffle_unplayed_weight.clamp(1.0, 10.0) as f64;
    let spacing = cfg.smart_shuffle_artist_spacing.min(20);
    let target = limit.min(tracks.len());

    tracks.shuffle(&mut rng);
    let mut pool: Vec<(&'a Track, f64, String)> = tracks
        .into_iter()
        .take((target * 6).max(600))
        .map(|t| {
            let pc = counters
                .get(t.id)
                .map(|(c, _)| c.max(t.play_count))
                .unwrap_or(t.play_count);
            let w = if pc == 0 {
                unplayed_w
            } else {
                1.0 / (1.0 + (pc as f64).ln_1p())
            };
            let artist_key = if !t.album_artist.is_empty() {
                t.album_artist.to_ascii_lowercase()
            } else {
                t.artist.to_ascii_lowercase()
            };
            (t, w, artist_key)
        })
        .collect();

    let mut out = Vec::with_capacity(target);
    let mut recent_artists: VecDeque<String> = VecDeque::with_capacity(spacing + 1);

    for _ in 0..target {
        if pool.is_empty() {
            break;
        }
        let mut eligible_sum = 0.0;
        let mut has_eligible = false;
        for (_, w, a) in &pool {
            if spacing == 0 || !recent_artists.iter().any(|r| r == a) {
                eligible_sum += *w;
                has_eligible = true;
            }
        }

        let pick_idx = if has_eligible && eligible_sum > 0.0 {
            let mut r = rng.gen_range(0.0..eligible_sum);
            let mut chosen = 0;
            for (i, (_, w, a)) in pool.iter().enumerate() {
                if spacing == 0 || !recent_artists.iter().any(|ra| ra == a) {
                    if r <= *w {
                        chosen = i;
                        break;
                    }
                    r -= *w;
                    chosen = i;
                }
            }
            chosen
        } else {
            rng.gen_range(0..pool.len())
        };

        let (track, _, artist_key) = pool.swap_remove(pick_idx);
        out.push(track);
        if spacing > 0 {
            recent_artists.push_back(artist_key);
            if recent_artists.len() > spacing {
                recent_artists.pop_front();
            }
        }
    }
    out
}

fn evaluate_top_artists(
    parent_id: &str,
    path: &[usize],
    filters: &[BrowseFilter],
    stream_override: &Option<String>,
    index: &LibraryIndex,
    counters: &LivePlayCounters,
    cfg: &AppConfig,
) -> Vec<BrowseEntry> {
    let matching = filter_tracks(index, filters, cfg);
    let mut map: HashMap<String, (usize, u64, Option<String>)> = HashMap::new();
    for t in &matching {
        let pc = counters
            .get(t.id)
            .map(|(c, _)| c.max(t.play_count))
            .unwrap_or(t.play_count);
        let e = map
            .entry(t.album_artist.clone())
            .or_insert((0, 0, t.art_hash.clone()));
        e.0 += 1;
        e.1 += pc as u64;
        if e.2.is_none() && t.art_hash.is_some() {
            e.2 = t.art_hash.clone();
        }
    }
    let mut list: Vec<_> = map.into_iter().collect();
    list.sort_by(|a, b| b.1.1.cmp(&a.1.1).then_with(|| b.1.0.cmp(&a.1.0)));

    list.into_iter()
        .take(cfg.dynamic_playlist_count.clamp(10, 200))
        .map(|(artist, (cnt, _, art))| {
            let mut nf = filters.to_vec();
            nf.push(BrowseFilter {
                field: "Album Artist".to_string(),
                value: artist.clone(),
                exclude: false,
            });
            mk_container(
                ObjectRef::TreeValue {
                    path: path.to_vec(),
                    filters: nf,
                    stream_override: stream_override.clone(),
                }
                .encode(),
                parent_id.to_string(),
                artist,
                "object.container.person.musicArtist",
                cnt,
                if cfg.upstream_artwork { art } else { None },
            )
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn evaluate_dynamic(
    parent_id: &str,
    filters: &[BrowseFilter],
    exclude_mode: bool,
    facet: Option<&str>,
    az_bucket: Option<&str>,
    stream_override: Option<&str>,
    index: &LibraryIndex,
    cfg: &AppConfig,
) -> Vec<BrowseEntry> {
    let matching = filter_tracks(index, filters, cfg);
    let ov_opt = stream_override.map(String::from);

    if let Some(f) = facet {
        let mut vals: BTreeMap<String, (usize, Option<String>)> = BTreeMap::new();
        for t in &matching {
            for (v, _) in extract_field_values(t, f, cfg) {
                let e = vals.entry(v).or_insert((0, t.art_hash.clone()));
                e.0 += 1;
            }
        }
        let mut list: Vec<(String, usize, Option<String>)> =
            vals.into_iter().map(|(k, (c, a))| (k, c, a)).collect();

        if matches!(f, "Artist" | "Composer" | "Conductor") && az_bucket.is_none() && list.len() > 25
        {
            let mut buckets: BTreeMap<String, (usize, Option<String>)> = BTreeMap::new();
            for (v, _, art) in &list {
                let b = az_bucket_for(v, cfg.a_to_z_grouping);
                let e = buckets.entry(b).or_insert((0, art.clone()));
                e.0 += 1;
            }
            return buckets
                .into_iter()
                .map(|(b, (cnt, art))| {
                    mk_container(
                        ObjectRef::Dynamic {
                            filters: filters.to_vec(),
                            exclude_mode,
                            facet: Some(f.to_string()),
                            az_bucket: Some(b.clone()),
                            stream_override: ov_opt.clone(),
                        }
                        .encode(),
                        parent_id.to_string(),
                        b,
                        "object.container",
                        cnt,
                        if cfg.upstream_artwork { art } else { None },
                    )
                })
                .collect();
        }
        if let Some(b) = az_bucket {
            list.retain(|(v, _, _)| az_bucket_for(v, cfg.a_to_z_grouping) == b);
        }

        return list
            .into_iter()
            .map(|(v, cnt, art)| {
                let mut nf = filters.to_vec();
                nf.push(BrowseFilter {
                    field: f.to_string(),
                    value: v.clone(),
                    exclude: exclude_mode,
                });
                mk_container(
                    ObjectRef::Dynamic {
                        filters: nf,
                        exclude_mode: false,
                        facet: None,
                        az_bucket: None,
                        stream_override: ov_opt.clone(),
                    }
                    .encode(),
                    parent_id.to_string(),
                    if exclude_mode { format!("- {v}") } else { v },
                    "object.container",
                    cnt,
                    if cfg.upstream_artwork { art } else { None },
                )
            })
            .collect();
    }

    let mut out = Vec::new();
    if !filters.is_empty() && !matching.is_empty() {
        push_all_and_shuffle(&mut out, parent_id, filters, &ov_opt, &matching, cfg);
        out.push(mk_container(
            ObjectRef::TreeNode {
                path: vec![1],
                filters: filters.to_vec(),
                az_bucket: None,
                stream_override: ov_opt.clone(),
            }
            .encode(),
            parent_id.to_string(),
            format!("[Albums] ({} tracks)", matching.len()),
            "object.container",
            matching.len(),
            first_art(&matching, cfg),
        ));
        out.push(mk_container(
            ObjectRef::DynamicJukeboxAlbums {
                filters: filters.to_vec(),
                stream_override: ov_opt.clone(),
            }
            .encode(),
            parent_id.to_string(),
            "[Jukebox Albums]".to_string(),
            "object.container",
            matching.len().min(cfg.dynamic_playlist_count.clamp(10, 500)),
            first_art(&matching, cfg),
        ));
    }

    if !exclude_mode {
        out.push(mk_container(
            ObjectRef::Dynamic {
                filters: filters.to_vec(),
                exclude_mode: true,
                facet: None,
                az_bucket: None,
                stream_override: ov_opt.clone(),
            }
            .encode(),
            parent_id.to_string(),
            "[Exclude...]".to_string(),
            "object.container",
            12,
            None,
        ));
    }

    for f in [
        "Artist",
        "Album Artist",
        "Album",
        "Composer",
        "Conductor",
        "Orchestra",
        "Genre",
        "Style",
        "Decade",
        "Year",
        "Rating",
        "Type",
        "Bits",
        "Frequency",
    ] {
        out.push(mk_container(
            ObjectRef::Dynamic {
                filters: filters.to_vec(),
                exclude_mode,
                facet: Some(f.to_string()),
                az_bucket: None,
                stream_override: ov_opt.clone(),
            }
            .encode(),
            parent_id.to_string(),
            if exclude_mode {
                format!("Exclude {f}")
            } else {
                f.to_string()
            },
            "object.container",
            matching.len(),
            None,
        ));
    }
    out
}

fn evaluate_folder(
    parent_id: &str,
    dir: &str,
    stream_override: Option<&str>,
    index: &LibraryIndex,
    cfg: &AppConfig,
    cp: &ControlPointPolicy,
) -> Vec<BrowseEntry> {
    let ov_opt = stream_override.map(String::from);
    let ov = EffectiveStream::from_query(stream_override);

    if dir.is_empty() {
        return cfg
            .media_folders
            .iter()
            .map(|f| {
                mk_container(
                    ObjectRef::Folder {
                        dir: f.clone(),
                        stream_override: ov_opt.clone(),
                    }
                    .encode(),
                    parent_id.to_string(),
                    Path::new(f)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(f)
                        .to_string(),
                    "object.container.storageFolder",
                    0,
                    None,
                )
            })
            .collect();
    }

    let prefix = if dir.ends_with('/') {
        dir.to_string()
    } else {
        format!("{dir}/")
    };

    let mut subdirs: BTreeMap<String, (String, usize, Option<String>)> = BTreeMap::new();
    let mut direct_tracks: Vec<&Track> = Vec::new();

    for t in index.tracks.iter() {
        if t.folder == dir {
            direct_tracks.push(t);
        } else if let Some(rest) = t.folder.strip_prefix(&prefix) {
            let first = rest.split('/').next().unwrap_or("");
            if !first.is_empty() {
                let full_sub = format!("{prefix}{first}");
                let e = subdirs
                    .entry(first.to_string())
                    .or_insert((full_sub, 0, t.art_hash.clone()));
                e.1 += 1;
            }
        }
    }

    let mut out = Vec::new();
    for (name, (full_path, cnt, art)) in subdirs {
        out.push(mk_container(
            ObjectRef::Folder {
                dir: full_path,
                stream_override: ov_opt.clone(),
            }
            .encode(),
            parent_id.to_string(),
            name,
            "object.container.storageFolder",
            cnt,
            if cfg.upstream_artwork { art } else { None },
        ));
    }

    direct_tracks.sort_by(|a, b| a.filename.to_lowercase().cmp(&b.filename.to_lowercase()));
    for t in direct_tracks {
        out.push(BrowseEntry::AudioTrack {
            id: ObjectRef::Track {
                id: t.id,
                stream_override: ov_opt.clone(),
            }
            .encode(),
            parent_id: parent_id.to_string(),
            display_title: format_track_title(t, true, cfg, cp),
            track: t.clone(),
            stream_override: ov,
        });
    }
    out
}

fn evaluate_radio(
    parent_id: &str,
    kind: &str,
    cfg: &AppConfig,
    radio_browser_cache: &[RadioStation],
    tunein_cache: &[RadioStation],
) -> Vec<BrowseEntry> {
    match kind {
        "user" => parse_user_radio_stations(&cfg.user_radio_stations)
            .into_iter()
            .enumerate()
            .map(|(i, st)| BrowseEntry::RadioItem {
                id: format!("sa_radio_user_{i}"),
                parent_id: parent_id.to_string(),
                station: st,
            })
            .collect(),
        "radiobrowser" => radio_browser_cache
            .iter()
            .enumerate()
            .map(|(i, st)| BrowseEntry::RadioItem {
                id: format!("sa_radio_rb_{i}"),
                parent_id: parent_id.to_string(),
                station: st.clone(),
            })
            .collect(),
        "tunein" => tunein_cache
            .iter()
            .enumerate()
            .map(|(i, st)| BrowseEntry::RadioItem {
                id: format!("sa_radio_ti_{i}"),
                parent_id: parent_id.to_string(),
                station: st.clone(),
            })
            .collect(),
        _ => {
            let user_cnt = parse_user_radio_stations(&cfg.user_radio_stations).len();
            let mut out = vec![mk_container(
                ObjectRef::Radio {
                    kind: "user".to_string(),
                }
                .encode(),
                parent_id.to_string(),
                "User Radio Stations".to_string(),
                "object.container",
                user_cnt,
                None,
            )];
            if cfg.enable_radio_browser {
                out.push(mk_container(
                    ObjectRef::Radio {
                        kind: "radiobrowser".to_string(),
                    }
                    .encode(),
                    parent_id.to_string(),
                    "RadioBrowser Top Stations".to_string(),
                    "object.container",
                    radio_browser_cache.len(),
                    None,
                ));
            }
            if !cfg.tunein_username.trim().is_empty() || !tunein_cache.is_empty() {
                out.push(mk_container(
                    ObjectRef::Radio {
                        kind: "tunein".to_string(),
                    }
                    .encode(),
                    parent_id.to_string(),
                    "TuneIn Presets".to_string(),
                    "object.container",
                    tunein_cache.len(),
                    None,
                ));
            }
            out
        }
    }
}

fn push_all_and_shuffle(
    out: &mut Vec<BrowseEntry>,
    parent_id: &str,
    filters: &[BrowseFilter],
    stream_override: &Option<String>,
    matching: &[&Track],
    cfg: &AppConfig,
) {
    out.push(mk_container(
        ObjectRef::TrackCollection {
            title: "[All Tracks]".to_string(),
            filters: filters.to_vec(),
            shuffle: false,
            stream_override: stream_override.clone(),
        }
        .encode(),
        parent_id.to_string(),
        "[All Tracks]".to_string(),
        "object.container",
        matching.len(),
        first_art(matching, cfg),
    ));
    out.push(mk_container(
        ObjectRef::TrackCollection {
            title: "[Shuffle Tracks]".to_string(),
            filters: filters.to_vec(),
            shuffle: true,
            stream_override: stream_override.clone(),
        }
        .encode(),
        parent_id.to_string(),
        "[Shuffle Tracks]".to_string(),
        "object.container",
        matching.len().min(cfg.dynamic_playlist_count.max(50)),
        first_art(matching, cfg),
    ));
}

fn build_az_buckets<'a, I>(
    parent_id: &str,
    path: &[usize],
    filters: &[BrowseFilter],
    stream_override: &Option<String>,
    iter: I,
    cfg: &AppConfig,
) -> Vec<BrowseEntry>
where
    I: Iterator<Item = (&'a str, Option<&'a str>)>,
{
    let mut buckets: BTreeMap<String, (usize, Option<String>)> = BTreeMap::new();
    for (text, art) in iter {
        let b = az_bucket_for(text, cfg.a_to_z_grouping);
        let e = buckets
            .entry(b)
            .or_insert_with(|| (0, art.map(String::from)));
        e.0 += 1;
        if e.1.is_none() {
            e.1 = art.map(String::from);
        }
    }
    buckets
        .into_iter()
        .map(|(b, (cnt, art))| {
            mk_container(
                ObjectRef::TreeNode {
                    path: path.to_vec(),
                    filters: filters.to_vec(),
                    az_bucket: Some(b.clone()),
                    stream_override: stream_override.clone(),
                }
                .encode(),
                parent_id.to_string(),
                b,
                "object.container",
                cnt,
                if cfg.upstream_artwork { art } else { None },
            )
        })
        .collect()
}

pub fn az_bucket_for(s: &str, grouping: AToZGrouping) -> String {
    let ch = s
        .trim()
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .unwrap_or('#');
    if !ch.is_ascii_alphabetic() {
        return "0-9".to_string();
    }
    let idx = (ch as u8 - b'A') as usize;
    let width = match grouping {
        AToZGrouping::Single => 1,
        AToZGrouping::Two => 2,
        AToZGrouping::Three => 3,
        AToZGrouping::Four => 4,
        AToZGrouping::Five => 5,
    };
    if width == 1 {
        return ch.to_string();
    }
    let start = (idx / width) * width;
    let end = (start + width - 1).min(25);
    let mut label = String::new();
    for i in start..=end {
        label.push((b'A' + i as u8) as char);
    }
    label
}

fn filter_tracks<'a>(
    index: &'a LibraryIndex,
    filters: &[BrowseFilter],
    cfg: &AppConfig,
) -> Vec<&'a Track> {
    if filters.is_empty() {
        return index.tracks.iter().collect();
    }
    index
        .tracks
        .iter()
        .filter(|t| {
            filters.iter().all(|f| {
                let matched = extract_field_values(t, &f.field, cfg)
                    .iter()
                    .any(|(v, _)| v.eq_ignore_ascii_case(&f.value));
                if f.exclude { !matched } else { matched }
            })
        })
        .collect()
}

/// Extract one or more `(display_value, sort_value)` pairs for any built-in or custom Database Field.
fn extract_field_values(t: &Track, field: &str, cfg: &AppConfig) -> Vec<(String, String)> {
    let use_sort = cfg.sort_tag_handling != SortTagHandling::IgnoreSort;
    let single = |v: &str| -> Vec<(String, String)> {
        if v.trim().is_empty() {
            Vec::new()
        } else {
            vec![(v.to_string(), v.to_string())]
        }
    };

    match field {
        "Album Artist" => {
            let mut vals: Vec<(String, String)> = if !t.album_artists.is_empty() {
                t.album_artists
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let s = if i == 0 && use_sort && !t.album_artist_sort.is_empty() {
                            t.album_artist_sort.clone()
                        } else {
                            v.clone()
                        };
                        (v.clone(), s)
                    })
                    .collect()
            } else if !t.album_artist.is_empty() {
                let s = if use_sort && !t.album_artist_sort.is_empty() {
                    t.album_artist_sort.clone()
                } else {
                    t.album_artist.clone()
                };
                vec![(t.album_artist.clone(), s)]
            } else {
                Vec::new()
            };
            if cfg.contributing_artists_with_main {
                for a in &t.artists {
                    if !vals.iter().any(|(v, _)| v.eq_ignore_ascii_case(a)) {
                        vals.push((a.clone(), a.clone()));
                    }
                }
            }
            vals
        }
        "Artist" | "Contributing Artist" => {
            if !t.artists.is_empty() {
                t.artists
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let s = if i == 0 && use_sort && !t.artist_sort.is_empty() {
                            t.artist_sort.clone()
                        } else {
                            v.clone()
                        };
                        (v.clone(), s)
                    })
                    .collect()
            } else if !t.artist.is_empty() {
                let s = if use_sort && !t.artist_sort.is_empty() {
                    t.artist_sort.clone()
                } else {
                    t.artist.clone()
                };
                vec![(t.artist.clone(), s)]
            } else {
                Vec::new()
            }
        }
        "Album" => {
            if t.album.is_empty() {
                Vec::new()
            } else {
                let s = if use_sort && !t.album_sort.is_empty() {
                    t.album_sort.clone()
                } else {
                    t.album.clone()
                };
                vec![(t.album.clone(), s)]
            }
        }
        "Composer" | "Composer / Work" => {
            if !t.composers.is_empty() {
                t.composers.iter().map(|v| (v.clone(), v.clone())).collect()
            } else {
                single(&t.composer)
            }
        }
        "Conductor" => {
            if !t.conductors.is_empty() {
                t.conductors.iter().map(|v| (v.clone(), v.clone())).collect()
            } else {
                single(&t.conductor)
            }
        }
        "Work" => single(&t.work),
        "Movement" => single(&t.movement),
        "Disc Subtitle" => single(&t.disc_subtitle),
        "Orchestra" => single(&t.orchestra),
        "Soloists" => single(&t.soloists),
        "Chorus" => single(&t.chorus),
        "Period" => single(&t.period),
        "Encoder" => single(&t.encoder),
        "Encoded by" => single(&t.encoded_by),
        "Encoder Settings" => single(&t.encoder_settings),
        "Genre" => {
            if !t.genres.is_empty() {
                t.genres.iter().map(|v| (v.clone(), v.clone())).collect()
            } else {
                single(&t.genre)
            }
        }
        "Style" => {
            if !t.styles.is_empty() {
                t.styles.iter().map(|v| (v.clone(), v.clone())).collect()
            } else {
                single(&t.style)
            }
        }
        "Decade" => t
            .year
            .and_then(decade_for_year)
            .map(|d| {
                let s = format!("{d}s");
                vec![(s.clone(), s)]
            })
            .unwrap_or_default(),
        "Year" => t
            .year
            .map(|y| {
                let s = y.to_string();
                vec![(s.clone(), s)]
            })
            .unwrap_or_default(),
        "Rating" => t
            .rating
            .map(|r| {
                let s = format!("{r} Stars");
                vec![(s.clone(), s)]
            })
            .unwrap_or_default(),
        "Compilation" => {
            let s = if t.compilation { "Yes" } else { "No" }.to_string();
            vec![(s.clone(), s)]
        }
        "Bits" => {
            let s = t.bits_label();
            vec![(s.clone(), s)]
        }
        "Channels" => {
            let s = t.channels_label();
            vec![(s.clone(), s)]
        }
        "Frequency" => {
            let s = t.frequency_label();
            vec![(s.clone(), s)]
        }
        "Type" => {
            let s = t.format.display_type().to_string();
            vec![(s.clone(), s)]
        }
        custom => {
            let key = custom.trim().to_ascii_lowercase();
            t.extra_tags
                .get(&key)
                .map(|vs| vs.iter().map(|v| (v.clone(), v.clone())).collect())
                .unwrap_or_default()
        }
    }
}

fn is_grouping_category(name: &str) -> bool {
    matches!(
        name,
        "Album"
            | "Work"
            | "Album Artist"
            | "Artist"
            | "Genre"
            | "Decade"
            | "Year"
            | "Composer"
            | "Conductor"
            | "Orchestra"
            | "Soloists"
            | "Chorus"
            | "Period"
    )
}

fn resolve_node<'a>(tree: &'a [BrowseTreeNode], path: &[usize]) -> Option<&'a BrowseTreeNode> {
    let mut cur = tree;
    let mut last = None;
    for &idx in path {
        let node = cur.get(idx)?;
        last = Some(node);
        cur = &node.children;
    }
    last
}

fn first_art(tracks: &[&Track], cfg: &AppConfig) -> Option<String> {
    if !cfg.upstream_artwork {
        return None;
    }
    tracks.iter().find_map(|t| t.art_hash.clone())
}

fn sort_album_tracks(tracks: &mut [&Track]) {
    tracks.sort_by(|a, b| {
        a.album
            .to_lowercase()
            .cmp(&b.album.to_lowercase())
            .then_with(|| a.disc_number.unwrap_or(1).cmp(&b.disc_number.unwrap_or(1)))
            .then_with(|| a.track_number.unwrap_or(9999).cmp(&b.track_number.unwrap_or(9999)))
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    });
}

pub fn format_album_title(
    album: &str,
    artist: &str,
    year: Option<i32>,
    bits: u16,
    sample_rate: u32,
    format_name: &str,
    cfg: &AppConfig,
) -> String {
    if !cfg.album_title_template.trim().is_empty() {
        let khz = if sample_rate % 1000 == 0 {
            format!("{}", sample_rate / 1000)
        } else {
            format!("{:.1}", sample_rate as f64 / 1000.0)
        };
        let year_str = year.map(|y| y.to_string()).unwrap_or_default();
        let rendered = cfg
            .album_title_template
            .replace("{album}", album)
            .replace("{artist}", artist)
            .replace("{album_artist}", artist)
            .replace("{year}", &year_str)
            .replace("{bits}", &bits.to_string())
            .replace("{khz}", &khz)
            .replace("{rate}", &sample_rate.to_string())
            .replace("{format}", format_name);
        return clean_template_output(&rendered, album);
    }
    if cfg.album_with_artist && !artist.is_empty() {
        format!("{album} - {artist}")
    } else {
        album.to_string()
    }
}

pub fn format_track_title(
    t: &Track,
    is_album_view: bool,
    cfg: &AppConfig,
    cp: &ControlPointPolicy,
) -> String {
    if !cfg.track_title_template.trim().is_empty() {
        let khz = if t.sample_rate % 1000 == 0 {
            format!("{}", t.sample_rate / 1000)
        } else {
            format!("{:.1}", t.sample_rate as f64 / 1000.0)
        };
        let tr = t.track_number.map(|n| n.to_string()).unwrap_or_default();
        let tr02 = t.track_number.map(|n| format!("{n:02}")).unwrap_or_default();
        let disc = t.disc_number.map(|n| n.to_string()).unwrap_or_default();
        let year = t.year.map(|y| y.to_string()).unwrap_or_default();
        let rendered = cfg
            .track_title_template
            .replace("{title}", &t.title)
            .replace("{artist}", &t.artist)
            .replace("{album_artist}", &t.album_artist)
            .replace("{album}", &t.album)
            .replace("{year}", &year)
            .replace("{track:02}", &tr02)
            .replace("{track}", &tr)
            .replace("{disc}", &disc)
            .replace("{disc_subtitle}", &t.disc_subtitle)
            .replace("{movement}", &t.movement)
            .replace("{composer}", &t.composer)
            .replace("{genre}", &t.genre)
            .replace("{format}", t.format.display_type())
            .replace("{bits}", &t.bits_per_sample.to_string())
            .replace("{khz}", &khz)
            .replace("{rate}", &t.sample_rate.to_string())
            .replace("{channels}", &t.channels.to_string());
        return clean_template_output(&rendered, &t.title);
    }

    let mut out = t.title.clone();
    if is_album_view && cfg.va_artist_prefix && t.compilation && !cp.no_front_artist {
        out = format!("{} - {out}", t.artist);
    }
    if is_album_view && cfg.multi_disc_track_prefix && !cp.no_multi_disc_title {
        if let (Some(d), Some(tr)) = (t.disc_number, t.track_number) {
            if t.disc_total.unwrap_or(1) > 1 || d > 1 {
                return format!("{d}.{tr:02} {out}");
            }
        }
    }
    if is_album_view && cfg.track_num_prefix && !cp.no_prepend_track_num {
        if let Some(tr) = t.track_number {
            return format!("{tr:02} - {out}");
        }
    }
    out
}

fn clean_template_output(s: &str, fallback: &str) -> String {
    let mut out = s
        .replace("[]", "")
        .replace("()", "")
        .replace(" -  ", " ")
        .trim()
        .to_string();
    while out.contains("  ") {
        out = out.replace("  ", " ");
    }
    if out.is_empty() {
        fallback.to_string()
    } else {
        out
    }
}

/// Full UPnP ContentDirectory Search supporting Albums, Artists, Composers, Genres, Playlists, and Tracks.
#[allow(clippy::too_many_arguments)]
pub fn search_upnp(
    criteria: &str,
    sort_criteria: &str,
    start_index: usize,
    requested_count: usize,
    index: &LibraryIndex,
    cfg: &AppConfig,
    cp: &ControlPointPolicy,
    user_images_dir: Option<&Path>,
) -> BrowseResult {
    if cp.no_browse {
        return BrowseResult {
            entries: Vec::new(),
            total_matches: 0,
        };
    }

    let parsed = parse_search_query(criteria);
    let mut entries: Vec<BrowseEntry> = match parsed.target_class {
        SearchClass::Album => search_album_containers(index, &parsed.clauses, cfg),
        SearchClass::Artist => search_artist_containers(index, &parsed.clauses, cfg),
        SearchClass::Composer => search_composer_containers(index, &parsed.clauses, cfg),
        SearchClass::Genre => search_genre_containers(index, &parsed.clauses, cfg),
        SearchClass::Playlist => search_playlist_containers(index, &parsed.clauses),
        SearchClass::Track | SearchClass::Any => index
            .tracks
            .iter()
            .filter(|t| parsed.clauses.is_empty() || matches_track_clauses(t, &parsed.clauses))
            .take(2000)
            .map(|t| BrowseEntry::AudioTrack {
                id: ObjectRef::Track {
                    id: t.id,
                    stream_override: None,
                }
                .encode(),
                parent_id: "0".to_string(),
                display_title: format_track_title(t, false, cfg, cp),
                track: t.clone(),
                stream_override: None,
            })
            .collect(),
    };

    decorate_container_icons(&mut entries, cfg, user_images_dir);
    if !sort_criteria.trim().is_empty() {
        apply_sort_criteria(&mut entries, sort_criteria);
    }

    let total = entries.len();
    let take = if requested_count == 0 { total } else { requested_count };
    let page = entries.into_iter().skip(start_index).take(take).collect();
    BrowseResult {
        entries: page,
        total_matches: total,
    }
}

fn eval_container_clauses<F: Fn(&SearchClause) -> bool>(clauses: &[SearchClause], f: F) -> bool {
    if clauses.is_empty() {
        return true;
    }
    let mut acc = true;
    for (idx, c) in clauses.iter().enumerate() {
        let hit = f(c);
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

fn search_album_containers(
    index: &LibraryIndex,
    clauses: &[SearchClause],
    cfg: &AppConfig,
) -> Vec<BrowseEntry> {
    let mut map: HashMap<
        (String, String),
        (usize, Option<i32>, Option<String>, u16, u32, &'static str, Vec<&Track>),
    > = HashMap::new();
    for t in index.tracks.iter() {
        let e = map
            .entry((t.album_artist.clone(), t.album.clone()))
            .or_insert_with(|| {
                (
                    0,
                    t.year,
                    t.art_hash.clone(),
                    t.bits_per_sample,
                    t.sample_rate,
                    t.format.display_type(),
                    Vec::new(),
                )
            });
        e.0 += 1;
        if e.2.is_none() && t.art_hash.is_some() {
            e.2 = t.art_hash.clone();
        }
        e.6.push(t);
    }

    let mut out: Vec<BrowseEntry> = map
        .into_iter()
        .filter(|((aa, alb), (_, _, _, _, _, _, tracks))| {
            eval_container_clauses(clauses, |c| match c.field.as_str() {
                "dc:title" | "upnp:album" => {
                    eval_text_match(alb, c.op, &c.value)
                        || tracks.iter().any(|t| {
                            !t.disc_subtitle.is_empty()
                                && eval_text_match(&t.disc_subtitle, c.op, &c.value)
                        })
                }
                "upnp:artist" | "dc:creator" | "upnp:albumartist" => {
                    eval_text_match(aa, c.op, &c.value)
                        || tracks.iter().any(|t| {
                            eval_text_match(&t.artist, c.op, &c.value)
                                || t.artists.iter().any(|a| eval_text_match(a, c.op, &c.value))
                        })
                }
                "upnp:genre" => tracks.iter().any(|t| {
                    eval_text_match(&t.genre, c.op, &c.value)
                        || t.genres.iter().any(|g| eval_text_match(g, c.op, &c.value))
                }),
                "upnp:composer" => tracks.iter().any(|t| {
                    eval_text_match(&t.composer, c.op, &c.value)
                        || t.composers.iter().any(|x| eval_text_match(x, c.op, &c.value))
                }),
                _ => eval_text_match(alb, c.op, &c.value) || eval_text_match(aa, c.op, &c.value),
            })
        })
        .map(|((aa, alb), (cnt, yr, art, bits, sr, fmt, _))| {
            let filters = vec![
                BrowseFilter {
                    field: "Album Artist".to_string(),
                    value: aa.clone(),
                    exclude: false,
                },
                BrowseFilter {
                    field: "Album".to_string(),
                    value: alb.clone(),
                    exclude: false,
                },
            ];
            let title = format_album_title(&alb, &aa, yr, bits, sr, fmt, cfg);
            BrowseEntry::Container {
                id: ObjectRef::TreeValue {
                    path: Vec::new(),
                    filters,
                    stream_override: None,
                }
                .encode(),
                parent_id: "0".to_string(),
                title,
                upnp_class: "object.container.album.musicAlbum",
                child_count: cnt,
                art_hash: art,
                icon_path: None,
                artist: Some(aa),
                album: Some(alb),
                genre: None,
                year: yr,
            }
        })
        .collect();
    out.sort_by(|a, b| entry_title(a).to_lowercase().cmp(&entry_title(b).to_lowercase()));
    out
}

fn search_artist_containers(
    index: &LibraryIndex,
    clauses: &[SearchClause],
    cfg: &AppConfig,
) -> Vec<BrowseEntry> {
    let mut map: HashMap<String, (usize, Option<String>)> = HashMap::new();
    for t in index.tracks.iter() {
        let mut names: Vec<&str> = Vec::new();
        if !t.album_artists.is_empty() {
            names.extend(t.album_artists.iter().map(String::as_str));
        } else if !t.album_artist.is_empty() {
            names.push(&t.album_artist);
        }
        for a in &t.artists {
            if !names.iter().any(|n| n.eq_ignore_ascii_case(a)) {
                names.push(a.as_str());
            }
        }
        for n in names {
            if n.trim().is_empty() {
                continue;
            }
            let e = map.entry(n.to_string()).or_insert((0, t.art_hash.clone()));
            e.0 += 1;
            if e.1.is_none() && t.art_hash.is_some() {
                e.1 = t.art_hash.clone();
            }
        }
    }
    let mut out: Vec<BrowseEntry> = map
        .into_iter()
        .filter(|(name, _)| eval_container_clauses(clauses, |c| eval_text_match(name, c.op, &c.value)))
        .map(|(name, (cnt, art))| {
            let filters = vec![BrowseFilter {
                field: "Artist".to_string(),
                value: name.clone(),
                exclude: false,
            }];
            mk_container(
                ObjectRef::TreeValue {
                    path: Vec::new(),
                    filters,
                    stream_override: None,
                }
                .encode(),
                "0".to_string(),
                name,
                "object.container.person.musicArtist",
                cnt,
                if cfg.upstream_artwork { art } else { None },
            )
        })
        .collect();
    out.sort_by(|a, b| entry_title(a).to_lowercase().cmp(&entry_title(b).to_lowercase()));
    out
}

fn search_composer_containers(
    index: &LibraryIndex,
    clauses: &[SearchClause],
    cfg: &AppConfig,
) -> Vec<BrowseEntry> {
    let mut map: HashMap<String, (usize, Option<String>)> = HashMap::new();
    for t in index.tracks.iter() {
        let vals: Vec<&str> = if !t.composers.is_empty() {
            t.composers.iter().map(String::as_str).collect()
        } else if !t.composer.is_empty() {
            vec![t.composer.as_str()]
        } else {
            Vec::new()
        };
        for c in vals {
            let e = map.entry(c.to_string()).or_insert((0, t.art_hash.clone()));
            e.0 += 1;
        }
    }
    let mut out: Vec<BrowseEntry> = map
        .into_iter()
        .filter(|(name, _)| eval_container_clauses(clauses, |c| eval_text_match(name, c.op, &c.value)))
        .map(|(name, (cnt, art))| {
            mk_container(
                ObjectRef::TreeValue {
                    path: Vec::new(),
                    filters: vec![BrowseFilter {
                        field: "Composer".to_string(),
                        value: name.clone(),
                        exclude: false,
                    }],
                    stream_override: None,
                }
                .encode(),
                "0".to_string(),
                name,
                "object.container.person.musicArtist",
                cnt,
                if cfg.upstream_artwork { art } else { None },
            )
        })
        .collect();
    out.sort_by(|a, b| entry_title(a).to_lowercase().cmp(&entry_title(b).to_lowercase()));
    out
}

fn search_genre_containers(
    index: &LibraryIndex,
    clauses: &[SearchClause],
    cfg: &AppConfig,
) -> Vec<BrowseEntry> {
    let mut map: HashMap<String, (usize, Option<String>)> = HashMap::new();
    for t in index.tracks.iter() {
        let vals: Vec<&str> = if !t.genres.is_empty() {
            t.genres.iter().map(String::as_str).collect()
        } else if !t.genre.is_empty() {
            vec![t.genre.as_str()]
        } else {
            Vec::new()
        };
        for g in vals {
            let e = map.entry(g.to_string()).or_insert((0, t.art_hash.clone()));
            e.0 += 1;
        }
    }
    let mut out: Vec<BrowseEntry> = map
        .into_iter()
        .filter(|(name, _)| eval_container_clauses(clauses, |c| eval_text_match(name, c.op, &c.value)))
        .map(|(name, (cnt, art))| {
            mk_container(
                ObjectRef::TreeValue {
                    path: Vec::new(),
                    filters: vec![BrowseFilter {
                        field: "Genre".to_string(),
                        value: name.clone(),
                        exclude: false,
                    }],
                    stream_override: None,
                }
                .encode(),
                "0".to_string(),
                name,
                "object.container.genre.musicGenre",
                cnt,
                if cfg.upstream_artwork { art } else { None },
            )
        })
        .collect();
    out.sort_by(|a, b| entry_title(a).to_lowercase().cmp(&entry_title(b).to_lowercase()));
    out
}

fn search_playlist_containers(index: &LibraryIndex, clauses: &[SearchClause]) -> Vec<BrowseEntry> {
    index
        .playlists
        .iter()
        .enumerate()
        .filter(|(_, pl)| eval_container_clauses(clauses, |c| eval_text_match(&pl.name, c.op, &c.value)))
        .map(|(i, pl)| {
            mk_container(
                ObjectRef::Playlist {
                    index: i,
                    stream_override: None,
                }
                .encode(),
                "0".to_string(),
                pl.name.clone(),
                "object.container.playlistContainer",
                pl.track_ids.len(),
                None,
            )
        })
        .collect()
}

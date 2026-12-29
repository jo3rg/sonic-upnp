use crate::config::{AToZGrouping, AppConfig, SortTagHandling};
use crate::icons::{category_slug, find_user_image};
use crate::index::{LibraryIndex, LivePlayCounters};
use crate::model::{BrowseTreeNode, Track};
use crate::radio::{RadioStation, parse_user_radio_stations};
use crate::rules::ControlPointPolicy;
use crate::transcode::EffectiveStream;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

const USER_IMAGE_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC.remove(b'.').remove(b'-').remove(b'_');
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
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
                let mut rng = rand::thread_rng();
                tracks.shuffle(&mut rng);
                tracks.truncate(cfg.dynamic_playlist_count.max(50));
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
            if node.a_to_z && az_bucket.is_none() && matching.len() > 25 {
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
                    display_title: if cfg.title_with_artist && !cp.no_end_artist {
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
        | "Jukebox Album Selection" => evaluate_smart_albums(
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
        | "Jukebox Track Selection" => evaluate_smart_tracks(
            parent_id,
            name,
            filters,
            &ov_opt,
            index,
            counters,
            cfg,
            cp,
        ),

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
    let mut groups: HashMap<String, (String, usize, Option<String>, Option<String>, Option<i32>)> =
        HashMap::new();

    for t in &matching {
        for (display_val, sort_val) in extract_field_values(t, field, cfg) {
            let entry = groups.entry(display_val.clone()).or_insert_with(|| {
                (
                    sort_val.to_ascii_lowercase(),
                    0,
                    t.art_hash.clone(),
                    Some(t.album_artist.clone()),
                    t.year,
                )
            });
            entry.1 += 1;
            if entry.2.is_none() && t.art_hash.is_some() {
                entry.2 = t.art_hash.clone();
            }
        }
    }

    if field == "Album" && filters.is_empty() && cfg.hide_albums_max_tracks > 0 {
        groups.retain(|_, v| v.1 > cfg.hide_albums_max_tracks);
    }

    let mut items: Vec<(String, String, usize, Option<String>, Option<String>, Option<i32>)> =
        groups
            .into_iter()
            .map(|(k, (sk, cnt, art, artist, year))| (k, sk, cnt, art, artist, year))
            .collect();

    if field == "Year" {
        items.sort_by(|a, b| b.0.cmp(&a.0));
    } else {
        items.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    }

    if node.a_to_z && az_bucket.is_none() && items.len() > 20 {
        return build_az_buckets(
            parent_id,
            path,
            filters,
            stream_override,
            items.iter().map(|(name, sort_k, _, art, _, _)| {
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
        items.retain(|(name, sort_k, _, _, _, _)| {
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
        .map(|(val, _, cnt, art, artist, year)| {
            let mut next_filters = filters.to_vec();
            next_filters.push(BrowseFilter {
                field: field.to_string(),
                value: val.clone(),
                exclude: false,
            });
            let display_title = if field == "Album" && cfg.album_with_artist {
                if let Some(ref a) = artist {
                    format!("{val} - {a}")
                } else {
                    val.clone()
                }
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

    if node.a_to_z && az_bucket.is_none() && list.len() > 20 {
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
    let mut map: HashMap<(String, String), (usize, i64, i64, u64, Option<String>, Option<i32>)> =
        HashMap::new();
    for t in &matching {
        let (pc, lp) = counters
            .get(t.id)
            .map(|(c, ts)| (c.max(t.play_count), ts.max(t.last_played.unwrap_or(0))))
            .unwrap_or((t.play_count, t.last_played.unwrap_or(0)));
        let e = map
            .entry((t.album_artist.clone(), t.album.clone()))
            .or_insert((0, 0, 0, 0, t.art_hash.clone(), t.year));
        e.0 += 1;
        e.1 = e.1.max(t.added_at);
        e.2 = e.2.max(lp);
        e.3 += pc as u64;
        if e.4.is_none() && t.art_hash.is_some() {
            e.4 = t.art_hash.clone();
        }
    }

    let mut list: Vec<_> = map.into_iter().collect();
    match mode {
        "New Albums" => list.sort_by(|a, b| b.1.1.cmp(&a.1.1)),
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
        .map(|((aa, alb), (cnt, _, _, _, art, yr))| {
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
            BrowseEntry::Container {
                id: ObjectRef::TreeValue {
                    path: Vec::new(),
                    filters: next_filters,
                    stream_override: stream_override.clone(),
                }
                .encode(),
                parent_id: parent_id.to_string(),
                title: format!("{alb} - {aa}"),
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
    let score = |t: &Track| -> (u32, i64) {
        counters
            .get(t.id)
            .map(|(c, ts)| (c.max(t.play_count), ts.max(t.last_played.unwrap_or(0))))
            .unwrap_or((t.play_count, t.last_played.unwrap_or(0)))
    };

    match mode {
        "New Tracks" => tracks.sort_by(|a, b| b.added_at.cmp(&a.added_at)),
        "Recent Tracks" => {
            tracks.retain(|t| score(t).1 > 0);
            tracks.sort_by(|a, b| score(b).1.cmp(&score(a).1));
        }
        "Top Tracks" => tracks.sort_by(|a, b| score(b).0.cmp(&score(a).0)),
        "Least Played Tracks" => tracks.sort_by(|a, b| score(a).0.cmp(&score(b).0)),
        "Jukebox Track Selection" => {
            let mut rng = rand::thread_rng();
            tracks.shuffle(&mut rng);
        }
        _ => {}
    }

    let limit = cfg.dynamic_playlist_count.clamp(10, 500);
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

    for t in &index.tracks {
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

pub fn format_track_title(
    t: &Track,
    is_album_view: bool,
    cfg: &AppConfig,
    cp: &ControlPointPolicy,
) -> String {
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

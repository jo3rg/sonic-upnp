use sonic_upnp::browse::{BrowseEntry, ObjectRef, az_bucket_for, browse_object, parse_browse_tree};
use sonic_upnp::config::{AToZGrouping, AppConfig, DEFAULT_BROWSE_TREE_TEXT, StreamMode};
use sonic_upnp::index::{LibraryIndex, LivePlayCounters};
use sonic_upnp::model::{AudioFormat, Playlist, Track};
use sonic_upnp::radio::{RadioStation, parse_opml_audio_outlines};
use sonic_upnp::rules::{ControlPointPolicy, ExclusionRules};
use sonic_upnp::transcode::{EffectiveStream, resolve_stream_mode};
use std::collections::BTreeMap;
use std::fs;
use tempfile::TempDir;

fn sample_track(id: u64, title: &str, artist: &str, album: &str, genre: &str, year: i32, fmt: AudioFormat, sr: u32, bits: u16, added_at: i64, plays: u32) -> Track {
    let mut extra_tags = BTreeMap::new();
    extra_tags.insert("mood".to_string(), vec!["Late Night".to_string()]);
    Track {
        id,
        path: format!("/share/Music/{artist}/{album}/{title}.{}", fmt.ext()),
        folder: format!("/share/Music/{artist}/{album}"),
        filename: format!("{title}.{}", fmt.ext()),
        mtime: 1000,
        size: 10_000_000,
        format: fmt,
        title: title.to_string(),
        artist: artist.to_string(),
        artist_sort: artist.to_string(),
        album_artist: artist.to_string(),
        album_artist_sort: artist.to_string(),
        album: album.to_string(),
        album_sort: album.to_string(),
        composer: "J.S. Bach".to_string(),
        conductor: "Herbert von Karajan".to_string(),
        work: "Goldberg Variations".to_string(),
        genre: genre.to_string(),
        style: "Acoustic".to_string(),
        year: Some(year),
        track_number: Some(id as u32),
        disc_number: Some(1),
        disc_total: Some(1),
        rating: Some(5),
        compilation: false,
        artists: vec![artist.to_string()],
        album_artists: vec![artist.to_string()],
        composers: vec!["J.S. Bach".to_string()],
        conductors: vec!["Herbert von Karajan".to_string()],
        genres: vec![genre.to_string()],
        styles: vec!["Acoustic".to_string()],
        orchestra: "Berliner Philharmoniker".to_string(),
        soloists: artist.to_string(),
        chorus: String::new(),
        period: "Baroque".to_string(),
        encoder: "FLAC 1.4.3".to_string(),
        encoded_by: "Test Ripper".to_string(),
        encoder_settings: "-8".to_string(),
        extra_tags,
        duration_ms: 240_000,
        sample_rate: sr,
        bits_per_sample: bits,
        channels: 2,
        bitrate_kbps: 2822,
        replaygain_track_gain: Some(-6.5),
        replaygain_album_gain: Some(-5.2),
        art_hash: Some("deadbeef.jpg".to_string()),
        added_at,
        play_count: plays,
        last_played: if plays > 0 { Some(added_at + 100) } else { None },
    }
}

#[test]
fn full_browse_tree_and_dynamic_browsing() {
    let mut t2 = sample_track(2, "So What", "Miles Davis", "Kind of Blue", "Jazz", 1959, AudioFormat::Dsf, 2_822_400, 1, 200, 3);
    t2.artists = vec!["Miles Davis".to_string(), "John Coltrane".to_string()];
    t2.genres = vec!["Jazz".to_string(), "Modal Jazz".to_string()];

    let tracks = vec![
        sample_track(1, "Aria", "Glenn Gould", "Goldberg 1981", "Classical", 1981, AudioFormat::Flac, 96_000, 24, 100, 12),
        t2,
        sample_track(3, "Time", "Pink Floyd", "Dark Side", "Rock", 1973, AudioFormat::Flac, 44_100, 16, 300, 0),
    ];
    let playlists = vec![Playlist {
        name: "Audiophile Demo".to_string(),
        path: "/share/Music/demo.m3u".to_string(),
        track_ids: vec![1, 2],
    }];
    let idx = LibraryIndex::build(tracks, playlists, 1, 1);
    let counters = LivePlayCounters::new(1);
    let mut cfg = AppConfig::default();
    cfg.media_folders = vec!["/share/Music".to_string()];
    cfg.user_radio_stations = "https://stream.example.com/jazz|Smooth Jazz FM".to_string();
    let cp = ControlPointPolicy::default();
    let tree = parse_browse_tree(DEFAULT_BROWSE_TREE_TEXT);

    let tunein = vec![RadioStation {
        name: "BBC Radio 3".to_string(),
        url: "http://stream.example.com/bbc3".to_string(),
        genre: "Classical".to_string(),
        bitrate: 320,
        codec: "AAC".to_string(),
        favicon: String::new(),
    }];

    // Prepare a custom user container image to verify override priority
    let img_dir = TempDir::new().unwrap();
    fs::write(img_dir.path().join("Genre.png"), b"\x89PNG\r\n\x1a\n").unwrap();

    // 1. Root has expected top-level containers + category/user icons
    let root = browse_object("0", false, 0, 100, "", &tree, &idx, &counters, &cfg, &cp, &[], &tunein, Some(img_dir.path()));
    let root_titles: Vec<String> = root.entries.iter().filter_map(|e| match e {
        BrowseEntry::Container { title, .. } => Some(title.clone()),
        _ => None,
    }).collect();
    for expected in ["Album Artist", "Album", "Title", "Composer", "Genre", "Dynamic Browsing", "Playlists", "Internet Radio", "Additional"] {
        assert!(root_titles.iter().any(|t| t == expected), "Missing root container: {expected}");
    }
    let genre_icon = root.entries.iter().find_map(|e| match e {
        BrowseEntry::Container { title, icon_path, .. } if title == "Genre" => icon_path.clone(),
        _ => None,
    });
    assert_eq!(genre_icon.as_deref(), Some("/icon/user/Genre.png"));
    let album_icon = root.entries.iter().find_map(|e| match e {
        BrowseEntry::Container { title, icon_path, .. } if title == "Album" => icon_path.clone(),
        _ => None,
    });
    assert!(album_icon.as_deref().unwrap_or("").starts_with("/icon/cat/"));

    // 2. Dynamic Browsing -> Exclude Jazz -> All Tracks should yield 2 tracks (Classical + Rock)
    let dyn_root = ObjectRef::Dynamic {
        filters: vec![],
        exclude_mode: true,
        facet: Some("Genre".to_string()),
        az_bucket: None,
        stream_override: None,
    }.encode();
    let dyn_genres = browse_object(&dyn_root, false, 0, 50, "", &tree, &idx, &counters, &cfg, &cp, &[], &tunein, None);
    let excl_jazz = dyn_genres.entries.iter().find_map(|e| match e {
        BrowseEntry::Container { id, title, .. } if title == "- Jazz" => Some(id.clone()),
        _ => None,
    }).expect("Expected '- Jazz' exclude container");
    let after_excl = browse_object(&excl_jazz, false, 0, 50, "", &tree, &idx, &counters, &cfg, &cp, &[], &tunein, None);
    let all_tracks_id = after_excl.entries.iter().find_map(|e| match e {
        BrowseEntry::Container { id, title, .. } if title == "[All Tracks]" => Some(id.clone()),
        _ => None,
    }).expect("Expected [All Tracks]");
    let filtered = browse_object(&all_tracks_id, false, 0, 50, "", &tree, &idx, &counters, &cfg, &cp, &[], &tunein, None);
    assert_eq!(filtered.total_matches, 2);

    // 3. Multi-value Genre shows both "Jazz" and "Modal Jazz"
    let genre_node = ObjectRef::TreeNode {
        path: vec![4], // Genre
        filters: vec![],
        az_bucket: None,
        stream_override: None,
    }.encode();
    let genres_res = browse_object(&genre_node, false, 0, 50, "", &tree, &idx, &counters, &cfg, &cp, &[], &tunein, None);
    let g_titles: Vec<String> = genres_res.entries.iter().filter_map(|e| match e {
        BrowseEntry::Container { title, .. } => Some(title.clone()),
        _ => None,
    }).collect();
    assert!(g_titles.contains(&"Modal Jazz".to_string()), "Multi-value genre missing: {g_titles:?}");

    // 4. SortCriteria (-dc:title reverses order)
    let genres_desc = browse_object(&genre_node, false, 0, 50, "-dc:title", &tree, &idx, &counters, &cfg, &cp, &[], &tunein, None);
    let g_desc: Vec<String> = genres_desc.entries.iter().filter_map(|e| match e {
        BrowseEntry::Container { title, .. } => Some(title.clone()),
        _ => None,
    }).collect();
    assert_eq!(g_desc.first().map(|s| s.as_str()), Some("Rock"));

    // 5. Custom database field ("Mood") browsable in a custom tree
    let custom_tree = parse_browse_tree("Mood\n_root_\n");
    let mood_root = ObjectRef::TreeNode {
        path: vec![0],
        filters: vec![],
        az_bucket: None,
        stream_override: None,
    }.encode();
    let moods = browse_object(&mood_root, false, 0, 50, "", &custom_tree, &idx, &counters, &cfg, &cp, &[], &tunein, None);
    assert!(moods.entries.iter().any(|e| matches!(e, BrowseEntry::Container { title, .. } if title == "Late Night")));

    // 6. Internet Radio -> User Radio Stations & TuneIn Presets
    let user_radio = ObjectRef::Radio { kind: "user".to_string() }.encode();
    let stations = browse_object(&user_radio, false, 0, 50, "", &tree, &idx, &counters, &cfg, &cp, &[], &tunein, None);
    assert_eq!(stations.total_matches, 1);

    let tunein_radio = ObjectRef::Radio { kind: "tunein".to_string() }.encode();
    let ti_stations = browse_object(&tunein_radio, false, 0, 50, "", &tree, &idx, &counters, &cfg, &cp, &[], &tunein, None);
    assert_eq!(ti_stations.total_matches, 1);

    // 7. Folders & Filename Browsing
    let folder_root = ObjectRef::Folder { dir: "/share/Music".to_string(), stream_override: None }.encode();
    let subdirs = browse_object(&folder_root, false, 0, 50, "", &tree, &idx, &counters, &cfg, &cp, &[], &tunein, None);
    assert_eq!(subdirs.total_matches, 3);

    // 8. Exclusion rules ([excludeall] + [>48khz] keeps only 96kHz FLAC & DSD64)
    let rules = ExclusionRules::parse("[excludeall]\n[>48khz]\n");
    let kept: Vec<_> = idx.tracks.iter().filter(|t| !rules.should_exclude(t)).collect();
    assert_eq!(kept.len(), 2);

    // 9. A-Z grouping buckets
    assert_eq!(az_bucket_for("Miles Davis", AToZGrouping::Single), "M");
    assert_eq!(az_bucket_for("Miles Davis", AToZGrouping::Three), "MNO");
    assert_eq!(az_bucket_for("10,000 Maniacs", AToZGrouping::Single), "0-9");

    // 10. StreamMode::AsIsSingle keeps stereo Direct and downmixes 6ch to WAV
    let mut cfg_single = AppConfig::default();
    cfg_single.stream_formats.insert("flac".to_string(), StreamMode::AsIsSingle);
    let mut stereo = idx.tracks[0].clone();
    stereo.channels = 2;
    assert_eq!(resolve_stream_mode(&stereo, &cfg_single, &cp, None), EffectiveStream::Direct);
    let mut surround = stereo.clone();
    surround.channels = 6;
    assert_eq!(resolve_stream_mode(&surround, &cfg_single, &cp, None), EffectiveStream::Wav);

    // 11. TuneIn OPML XML parser
    let sample_opml = r#"<opml version="1"><body>
        <outline type="audio" text="FIP Radio (France)" URL="http://icecast.radiofrance.fr/fip-hifi.aac" bitrate="192" formats="aac" subtext="Eclectic" image="http://img.example.com/fip.png"/>
        <outline type="link" text="More" URL="http://example.com/more"/>
    </body></opml>"#;
    let parsed_opml = parse_opml_audio_outlines(sample_opml);
    assert_eq!(parsed_opml.len(), 1);
    assert_eq!(parsed_opml[0].name, "FIP Radio (France)");
    assert_eq!(parsed_opml[0].bitrate, 192);
}

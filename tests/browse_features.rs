use sonic_upnp::browse::{
    BrowseEntry, ObjectRef, az_bucket_for, browse_object, build_album_mix_tracks, decade_for_year,
    format_album_title, format_track_title, parse_browse_tree, search_upnp, smart_shuffle_tracks,
};
use sonic_upnp::config::{
    AToZGrouping, AppConfig, DEFAULT_BROWSE_TREE_TEXT, SmartFolderRule, SmartViewMode, StreamMode,
};
use sonic_upnp::index::{LibraryIndex, LivePlayCounters};
use sonic_upnp::model::{AudioFormat, Playlist, Track};
use sonic_upnp::radio::{RadioStation, parse_opml_audio_outlines};
use sonic_upnp::rules::{
    ControlPointPolicy, ExclusionRules, evaluate_cp_overrides, matches_smart_query,
};
use sonic_upnp::scanner::{move_article_to_suffix, remap_playlist_entry};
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
        disc_subtitle: "Studio Session".to_string(),
        movement: "I. Allegro".to_string(),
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

#[test]
fn wave1_wiim_features_container_search_smart_shuffle_templates_and_remaps() {
    let now = chrono::Utc::now().timestamp();
    let tracks = vec![
        sample_track(1, "Aria", "Glenn Gould", "Goldberg 1981", "Classical", 1981, AudioFormat::Flac, 96_000, 24, now - 5 * 86_400, 12),
        sample_track(2, "So What", "Miles Davis", "Kind of Blue", "Jazz", 1959, AudioFormat::Dsf, 2_822_400, 1, now - 10 * 86_400, 0),
        sample_track(3, "Time", "Pink Floyd", "Dark Side", "Rock", 1973, AudioFormat::Flac, 44_100, 16, now - 200 * 86_400, 0),
        sample_track(4, "Money", "Pink Floyd", "Dark Side", "Rock", 1973, AudioFormat::Wma, 44_100, 16, now - 200 * 86_400, 5),
        sample_track(5, "Blue in Green", "Miles Davis", "Kind of Blue", "Jazz", 1959, AudioFormat::Flac, 192_000, 24, now - 2 * 86_400, 0),
    ];
    let playlists = vec![Playlist {
        name: "Late Night Jazz".to_string(),
        path: "/share/Music/jazz.m3u".to_string(),
        track_ids: vec![2, 5],
    }];
    let idx = LibraryIndex::build(tracks, playlists, 1, 1);
    let counters = LivePlayCounters::new(1);
    let mut cfg = AppConfig::default();
    cfg.smart_folders = vec![SmartFolderRule {
        name: "Hi-Res Unplayed Jazz".to_string(),
        query: "genre:Jazz hires plays==0 !album:Live".to_string(),
        view_mode: SmartViewMode::Tracks,
        limit: 50,
    }];
    let cp = ControlPointPolicy::default();

    // 1. UPnP Container Search: Albums, Artists, Playlists (WiiM Home search tabs)
    let alb_res = search_upnp(
        r#"upnp:class derivedfrom "object.container.album.musicAlbum" and (dc:title contains "Kind" or upnp:artist contains "Miles")"#,
        "",
        0,
        20,
        &idx,
        &cfg,
        &cp,
        None,
    );
    assert_eq!(alb_res.total_matches, 1);
    assert!(matches!(&alb_res.entries[0], BrowseEntry::Container { upnp_class, album: Some(a), .. } if *upnp_class == "object.container.album.musicAlbum" && a == "Kind of Blue"));

    let art_res = search_upnp(
        r#"upnp:class derivedfrom "object.container.person.musicArtist" and dc:title contains "Pink""#,
        "",
        0,
        20,
        &idx,
        &cfg,
        &cp,
        None,
    );
    assert_eq!(art_res.total_matches, 1);

    let pl_res = search_upnp(
        r#"upnp:class derivedfrom "object.container.playlistContainer" and dc:title contains "Jazz""#,
        "",
        0,
        20,
        &idx,
        &cfg,
        &cp,
        None,
    );
    assert_eq!(pl_res.total_matches, 1);

    // 2. Smart Folder query evaluator & browsing
    assert!(matches_smart_query(&idx.tracks[1], "genre:Jazz hires plays==0 !album:Live", now, 0, None));
    assert!(!matches_smart_query(&idx.tracks[3], "genre:Jazz hires plays==0", now, 5, None));
    let sf_ref = ObjectRef::SmartFolder { index: 0, stream_override: None }.encode();
    let tree = parse_browse_tree(DEFAULT_BROWSE_TREE_TEXT);
    let sf_entries = browse_object(&sf_ref, false, 0, 50, "", &tree, &idx, &counters, &cfg, &cp, &[], &[], None);
    assert_eq!(sf_entries.total_matches, 2); // Both Miles Davis hi-res unplayed tracks

    // 3. Smart Shuffle respects artist spacing when distinct artists exist
    let refs: Vec<&Track> = idx.tracks.iter().collect();
    cfg.smart_shuffle_enabled = true;
    cfg.smart_shuffle_artist_spacing = 1;
    let shuffled = smart_shuffle_tracks(refs, &counters, &cfg, 5);
    assert_eq!(shuffled.len(), 5);
    // With 3 artists (2 Miles, 2 Pink Floyd, 1 Glenn Gould) and spacing=1, first 3 picks shouldn't repeat back-to-back
    assert_ne!(shuffled[0].album_artist, shuffled[1].album_artist);

    // 4. Custom Album & Track Title Templates
    cfg.album_title_template = "[{year}] {album} [{bits}/{khz}]".to_string();
    assert_eq!(
        format_album_title("Dark Side", "Pink Floyd", Some(1973), 24, 96_000, "FLAC", &cfg),
        "[1973] Dark Side [24/96]"
    );
    cfg.track_title_template = "{track:02}. {title} [{format} {bits}/{khz}]".to_string();
    assert_eq!(
        format_track_title(&idx.tracks[0], true, &cfg, &cp),
        "01. Aria [FLAC 24/96]"
    );

    // 5. Configurable ignored sort articles
    assert_eq!(move_article_to_suffix("A Perfect Circle", &["The", "A", "An"]), "Perfect Circle, A");
    assert_eq!(move_article_to_suffix("Die Ärzte", &["The", "Der", "Die", "Das"]), "Ärzte, Die");

    // 6. Per-device per-format transcoding overrides (WiiM Ultra profile)
    let wiim_rules = "=WiiM\n[Transcode:wma=flac]\n[Transcode:dsf=dop]\n[MaxFreq:48000]\n";
    let wiim_cp = evaluate_cp_overrides(wiim_rules, "WiiM-Home/2.9", "192.168.1.39");
    assert_eq!(resolve_stream_mode(&idx.tracks[3], &cfg, &wiim_cp, None), EffectiveStream::Flac); // WMA -> FLAC
    assert_eq!(resolve_stream_mode(&idx.tracks[1], &cfg, &wiim_cp, None), EffectiveStream::Dop);  // DSF -> DoP
    assert_eq!(resolve_stream_mode(&idx.tracks[0], &cfg, &wiim_cp, None), EffectiveStream::Wav);  // 96kHz FLAC exceeds MaxFreq:48000 -> WAV
    assert_eq!(resolve_stream_mode(&idx.tracks[2], &cfg, &wiim_cp, None), EffectiveStream::Direct); // 44.1kHz FLAC -> bit-perfect Direct

    // 7. Cross-platform playlist path remapping
    let remaps = vec![
        ("z:/music/".to_string(), "/share/Multimedia/Music/".to_string()),
        ("/volumes/music/".to_string(), "/share/Multimedia/Music/".to_string()),
    ];
    assert_eq!(
        remap_playlist_entry(r"Z:\Music\Miles Davis\Kind of Blue\01.flac", &remaps),
        "/share/Multimedia/Music/Miles Davis/Kind of Blue/01.flac"
    );
    assert_eq!(
        remap_playlist_entry("/Volumes/Music/Pink Floyd/Time.flac", &remaps),
        "/share/Multimedia/Music/Pink Floyd/Time.flac"
    );
}

#[test]
fn mixes_track_album_and_decade_mix_work_end_to_end() {
    let mut tracks = Vec::new();
    let mut id = 1u64;
    // 3 albums across 3 decades with multiple tracks each (added out of track order to test album ordering)
    let specs = [
        ("Pink Floyd", "Dark Side of the Moon", "Rock", 1973, 4u32),
        ("Dire Straits", "Brothers in Arms", "Rock", 1985, 3u32),
        ("Miles Davis", "Kind of Blue", "Jazz", 1959, 3u32),
        ("Radiohead", "OK Computer", "Rock", 1997, 3u32),
        ("Daft Punk", "Random Access Memories", "Electronic", 2013, 3u32),
    ];
    for (artist, album, genre, year, n_tracks) in specs {
        for tr in (1..=n_tracks).rev() {
            let mut t = sample_track(
                id,
                &format!("{album} Track {tr}"),
                artist,
                album,
                genre,
                year,
                AudioFormat::Flac,
                44_100,
                16,
                1000 + id as i64,
                0,
            );
            t.track_number = Some(tr);
            tracks.push(t);
            id += 1;
        }
    }
    // Add one track without a year to ensure Decade Mix skips it cleanly
    let mut no_year = sample_track(id, "Undated Jam", "Unknown", "Bootleg", "Rock", 0, AudioFormat::Flac, 44_100, 16, 2000, 0);
    no_year.year = None;
    tracks.push(no_year);

    let idx = LibraryIndex::build(tracks, Vec::new(), 1, 1);
    let counters = LivePlayCounters::new(1);
    let mut cfg = AppConfig::default();
    cfg.dynamic_playlist_count = 100;
    let cp = ControlPointPolicy::default();
    let tree = parse_browse_tree(DEFAULT_BROWSE_TREE_TEXT);

    // 1. Root contains "Mixes" with Track Mix, Album Mix, Decade Mix
    let root = browse_object("0", false, 0, 100, "", &tree, &idx, &counters, &cfg, &cp, &[], &[], None);
    let mixes_id = root.entries.iter().find_map(|e| match e {
        BrowseEntry::Container { id, title, .. } if title == "Mixes" => Some(id.clone()),
        _ => None,
    }).expect("Root should contain Mixes");

    let mixes = browse_object(&mixes_id, false, 0, 50, "", &tree, &idx, &counters, &cfg, &cp, &[], &[], None);
    let mix_titles: Vec<&str> = mixes.entries.iter().filter_map(|e| match e {
        BrowseEntry::Container { title, .. } => Some(title.as_str()),
        _ => None,
    }).collect();
    assert_eq!(mix_titles, vec!["Track Mix", "Album Mix", "Decade Mix"]);

    // 2. Track Mix returns all 17 tracks shuffled
    let track_mix_id = mixes.entries.iter().find_map(|e| match e {
        BrowseEntry::Container { id, title, .. } if title == "Track Mix" => Some(id.clone()),
        _ => None,
    }).unwrap();
    let track_mix = browse_object(&track_mix_id, false, 0, 100, "", &tree, &idx, &counters, &cfg, &cp, &[], &[], None);
    assert_eq!(track_mix.total_matches, 17);
    assert!(track_mix.entries.iter().all(|e| matches!(e, BrowseEntry::AudioTrack { .. })));

    // 3. Album Mix returns complete albums in disc/track order, never interleaving tracks from different albums
    let album_mix_id = mixes.entries.iter().find_map(|e| match e {
        BrowseEntry::Container { id, title, .. } if title == "Album Mix" => Some(id.clone()),
        _ => None,
    }).unwrap();
    let album_mix = browse_object(&album_mix_id, false, 0, 100, "", &tree, &idx, &counters, &cfg, &cp, &[], &[], None);
    assert_eq!(album_mix.total_matches, 17);
    let mut seen_albums: Vec<String> = Vec::new();
    let mut prev_album = String::new();
    let mut prev_track_num = 0u32;
    for entry in &album_mix.entries {
        let BrowseEntry::AudioTrack { track, .. } = entry else {
            panic!("Album Mix must return audio tracks");
        };
        if track.album != prev_album {
            assert!(
                !seen_albums.contains(&track.album),
                "Album '{}' was split across non-contiguous positions",
                track.album
            );
            seen_albums.push(track.album.clone());
            prev_album = track.album.clone();
            prev_track_num = 0;
        }
        let tn = track.track_number.unwrap_or(0);
        assert!(tn >= prev_track_num, "Tracks inside album '{}' out of order", track.album);
        prev_track_num = tn;
    }

    // Album Mix respects limit without cutting off a subsequent album mid-way
    let refs: Vec<&Track> = idx.tracks.iter().collect();
    let limited = build_album_mix_tracks(refs, &counters, &cfg, 7);
    assert!(limited.len() <= 7 && !limited.is_empty());
    // Every album included in `limited` must have all of its tracks present
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for t in &limited {
        *counts.entry(t.album.clone()).or_default() += 1;
    }
    for (alb, got) in counts {
        let expected = idx.tracks.iter().filter(|t| t.album == alb).count();
        assert_eq!(got, expected, "Album '{alb}' was truncated in Album Mix");
    }

    // 4. Decade Mix lists [Random Decade] first, then decades newest-first
    let decade_mix_id = mixes.entries.iter().find_map(|e| match e {
        BrowseEntry::Container { id, title, .. } if title == "Decade Mix" => Some(id.clone()),
        _ => None,
    }).unwrap();
    let decade_entries = browse_object(&decade_mix_id, false, 0, 50, "", &tree, &idx, &counters, &cfg, &cp, &[], &[], None);
    let d_titles: Vec<&str> = decade_entries.entries.iter().filter_map(|e| match e {
        BrowseEntry::Container { title, .. } => Some(title.as_str()),
        _ => None,
    }).collect();
    assert_eq!(d_titles, vec!["[Random Decade]", "2010s", "1990s", "1980s", "1970s", "1950s"]);

    // Opening a specific decade ("1980s") returns only 1980s tracks
    let eighties_id = decade_entries.entries.iter().find_map(|e| match e {
        BrowseEntry::Container { id, title, .. } if title == "1980s" => Some(id.clone()),
        _ => None,
    }).unwrap();
    let eighties = browse_object(&eighties_id, false, 0, 50, "", &tree, &idx, &counters, &cfg, &cp, &[], &[], None);
    assert_eq!(eighties.total_matches, 3);
    for e in &eighties.entries {
        let BrowseEntry::AudioTrack { track, .. } = e else { panic!("expected track") };
        assert_eq!(track.year.and_then(decade_for_year), Some(1980));
    }

    // Opening [Random Decade] returns non-empty tracks all from the same decade
    let rand_decade_id = decade_entries.entries.iter().find_map(|e| match e {
        BrowseEntry::Container { id, title, .. } if title == "[Random Decade]" => Some(id.clone()),
        _ => None,
    }).unwrap();
    let rand_decade = browse_object(&rand_decade_id, false, 0, 50, "", &tree, &idx, &counters, &cfg, &cp, &[], &[], None);
    assert!(!rand_decade.entries.is_empty());
    let picked_decades: std::collections::HashSet<Option<i32>> = rand_decade.entries.iter().map(|e| match e {
        BrowseEntry::AudioTrack { track, .. } => track.year.and_then(decade_for_year),
        _ => None,
    }).collect();
    assert_eq!(picked_decades.len(), 1);
    assert!(!picked_decades.contains(&None));

    // 5. Bare "Mixes" node without children still exposes all three mixes
    let bare_tree = parse_browse_tree("Mixes\r\n");
    let bare_mixes_id = ObjectRef::TreeNode {
        path: vec![0],
        filters: vec![],
        az_bucket: None,
        stream_override: None,
    }.encode();
    let bare_mixes = browse_object(&bare_mixes_id, false, 0, 50, "", &bare_tree, &idx, &counters, &cfg, &cp, &[], &[], None);
    let bare_titles: Vec<&str> = bare_mixes.entries.iter().filter_map(|e| match e {
        BrowseEntry::Container { title, .. } => Some(title.as_str()),
        _ => None,
    }).collect();
    assert_eq!(bare_titles, vec!["Track Mix", "Album Mix", "Decade Mix"]);

    // 6. Genre -> Rock -> Mixes -> Decade Mix only lists decades that have Rock tracks
    let genre_id = ObjectRef::TreeNode {
        path: vec![4], // Genre
        filters: vec![],
        az_bucket: None,
        stream_override: None,
    }.encode();
    let genres = browse_object(&genre_id, false, 0, 50, "", &tree, &idx, &counters, &cfg, &cp, &[], &[], None);
    let rock_id = genres.entries.iter().find_map(|e| match e {
        BrowseEntry::Container { id, title, .. } if title == "Rock" => Some(id.clone()),
        _ => None,
    }).unwrap();
    let rock_children = browse_object(&rock_id, false, 0, 50, "", &tree, &idx, &counters, &cfg, &cp, &[], &[], None);
    let rock_mixes_id = rock_children.entries.iter().find_map(|e| match e {
        BrowseEntry::Container { id, title, .. } if title == "Mixes" => Some(id.clone()),
        _ => None,
    }).expect("Genre -> Rock -> root should include Mixes");
    let rock_mixes = browse_object(&rock_mixes_id, false, 0, 50, "", &tree, &idx, &counters, &cfg, &cp, &[], &[], None);
    let rock_decade_id = rock_mixes.entries.iter().find_map(|e| match e {
        BrowseEntry::Container { id, title, .. } if title == "Decade Mix" => Some(id.clone()),
        _ => None,
    }).unwrap();
    let rock_decades = browse_object(&rock_decade_id, false, 0, 50, "", &tree, &idx, &counters, &cfg, &cp, &[], &[], None);
    let rd_titles: Vec<&str> = rock_decades.entries.iter().filter_map(|e| match e {
        BrowseEntry::Container { title, .. } => Some(title.as_str()),
        _ => None,
    }).collect();
    assert_eq!(rd_titles, vec!["[Random Decade]", "1990s", "1980s", "1970s"]);
}

use sonic_upnp::browse::{browse_object, parse_browse_tree};
use sonic_upnp::config::{AppConfig, DEFAULT_BROWSE_TREE_TEXT};
use sonic_upnp::index::{LibraryIndex, LivePlayCounters};
use sonic_upnp::model::{AudioFormat, Track};
use sonic_upnp::rules::ControlPointPolicy;
use std::collections::BTreeMap;
use std::time::Instant;

#[test]
fn benchmark_50k_tracks_browse_and_search_latency() {
    let n = 50_000usize;
    let genres = ["Jazz", "Classical", "Rock", "Electronic", "Ambient", "Blues", "Folk", "Soul"];
    let formats = [AudioFormat::Flac, AudioFormat::Dsf, AudioFormat::Mp3, AudioFormat::M4a];

    let mut tracks = Vec::with_capacity(n);
    for i in 0..n {
        let artist_id = i % 500;
        let album_id = i % 4000;
        let fmt = formats[i % formats.len()];
        let artist = format!("Artist {artist_id:03}");
        let genre = genres[i % genres.len()].to_string();
        tracks.push(Track {
            id: (i + 1) as u64,
            path: format!("/share/Music/Artist_{artist_id:03}/Album_{album_id:04}/Track_{i:05}.{}", fmt.ext()),
            folder: format!("/share/Music/Artist_{artist_id:03}/Album_{album_id:04}"),
            filename: format!("Track_{i:05}.{}", fmt.ext()),
            mtime: 1_700_000_000,
            size: 25_000_000,
            format: fmt,
            title: format!("Symphony Movement {i}"),
            artist: artist.clone(),
            artist_sort: artist.clone(),
            album_artist: artist.clone(),
            album_artist_sort: artist.clone(),
            album: format!("Album {album_id:04}"),
            album_sort: format!("Album {album_id:04}"),
            composer: format!("Composer {}", i % 100),
            conductor: format!("Conductor {}", i % 40),
            work: format!("Work {}", i % 200),
            genre: genre.clone(),
            style: "Hi-Res".to_string(),
            year: Some(1960 + (i % 66) as i32),
            track_number: Some((i % 15 + 1) as u32),
            disc_number: Some(1),
            disc_total: Some(1),
            rating: Some((i % 5 + 1) as u8),
            compilation: i % 20 == 0,
            artists: vec![artist.clone()],
            album_artists: vec![artist],
            composers: vec![format!("Composer {}", i % 100)],
            conductors: vec![format!("Conductor {}", i % 40)],
            genres: vec![genre],
            styles: vec!["Hi-Res".to_string()],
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
            duration_ms: 215_000,
            sample_rate: if fmt.is_dsd() { 2_822_400 } else { 96_000 },
            bits_per_sample: if fmt.is_dsd() { 1 } else { 24 },
            channels: 2,
            bitrate_kbps: 2800,
            replaygain_track_gain: Some(-5.0),
            replaygain_album_gain: Some(-4.5),
            art_hash: Some("abcdef123456.jpg".to_string()),
            added_at: 1_700_000_000 + i as i64,
            play_count: (i % 10) as u32,
            last_played: Some(1_700_010_000),
        });
    }

    let t0 = Instant::now();
    let idx = LibraryIndex::build(tracks, Vec::new(), 1, 4000);
    let build_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let counters = LivePlayCounters::new(1);
    let cfg = AppConfig::default();
    let cp = ControlPointPolicy::default();
    let tree = parse_browse_tree(DEFAULT_BROWSE_TREE_TEXT);

    let t1 = Instant::now();
    let root = browse_object("0", false, 0, 50, "", &tree, &idx, &counters, &cfg, &cp, &[], &[], None);
    let root_ms = t1.elapsed().as_secs_f64() * 1000.0;

    // Browse Album Artist (A-Z buckets over 50k tracks)
    let aa_id = match &root.entries[0] {
        sonic_upnp::browse::BrowseEntry::Container { id, .. } => id.clone(),
        _ => panic!("expected container"),
    };
    let t2 = Instant::now();
    let aa_res = browse_object(&aa_id, false, 0, 50, "", &tree, &idx, &counters, &cfg, &cp, &[], &[], None);
    let aa_ms = t2.elapsed().as_secs_f64() * 1000.0;

    let t3 = Instant::now();
    let hits = idx.search_tracks("dc:title contains \"Movement 4200\"", 100);
    let search_ms = t3.elapsed().as_secs_f64() * 1000.0;

    eprintln!(
        "50,000 tracks benchmark: index_build={build_ms:.2}ms, root_browse={root_ms:.3}ms, album_artist_az={aa_ms:.2}ms ({} buckets), search={search_ms:.2}ms ({} hits)",
        aa_res.total_matches,
        hits.len()
    );
    let t4 = Instant::now();
    let albums = idx.catalog().albums.len();
    let first_ms = t4.elapsed().as_secs_f64() * 1000.0;
    eprintln!("Subsonic catalog: first request {first_ms:.1}ms ({albums} albums)");
    assert_eq!(albums, idx.stats.albums);

    assert_eq!(idx.stats.tracks, 50_000);
    assert!(!hits.is_empty());
}

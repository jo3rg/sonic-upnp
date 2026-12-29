use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use sonic_upnp::browse::{parse_browse_tree, serialize_browse_tree};
use sonic_upnp::config::{ConfigPaths, DEFAULT_BROWSE_TREE_TEXT};
use sonic_upnp::state::AppState;
use sonic_upnp::transcode::{encode_dff_to_dop_wav, encode_dsf_to_dop_wav};
use sonic_upnp::upnp::server::build_upnp_router;
use sonic_upnp::web::server::build_web_router;
use std::fs;
use std::path::Path;
use tempfile::TempDir;
use tower::ServiceExt;

/// Create a minimal valid Sony DSF (DSD64 stereo, 4096-byte block/ch) with trailing ID3v2.3 tags.
fn write_test_dsf(path: &Path, title: &str, artist: &str, album: &str, genre: &str) {
    let channels: u32 = 2;
    let sample_rate: u32 = 2_822_400; // DSD64
    let block_size: u32 = 4096;
    let sample_count: u64 = 32768; // 4096 bytes * 8 bits per channel
    let data_payload = vec![0x69u8; (block_size as usize) * (channels as usize)];

    // Build minimal ID3v2.3 tag with TIT2, TPE1, TALB, TCON
    let mut frames = Vec::new();
    for (id, val) in [
        (b"TIT2", title),
        (b"TPE1", artist),
        (b"TALB", album),
        (b"TCON", genre),
    ] {
        let mut body = vec![3u8]; // UTF-8
        body.extend_from_slice(val.as_bytes());
        frames.extend_from_slice(id);
        frames.extend_from_slice(&(body.len() as u32).to_be_bytes());
        frames.extend_from_slice(&[0u8, 0u8]);
        frames.extend_from_slice(&body);
    }
    let sz = frames.len() as u32;
    let syncsafe = [
        ((sz >> 21) & 0x7f) as u8,
        ((sz >> 14) & 0x7f) as u8,
        ((sz >> 7) & 0x7f) as u8,
        (sz & 0x7f) as u8,
    ];
    let mut id3 = Vec::new();
    id3.extend_from_slice(b"ID3");
    id3.extend_from_slice(&[4, 0, 0]); // ID3v2.4
    id3.extend_from_slice(&syncsafe);
    id3.extend_from_slice(&frames);

    let data_chunk_size = 12u64 + data_payload.len() as u64;
    let meta_offset = 28u64 + 52u64 + data_chunk_size;
    let total_size = meta_offset + id3.len() as u64;

    let mut buf = Vec::with_capacity(total_size as usize);
    // DSD chunk (28 bytes)
    buf.extend_from_slice(b"DSD ");
    buf.extend_from_slice(&28u64.to_le_bytes());
    buf.extend_from_slice(&total_size.to_le_bytes());
    buf.extend_from_slice(&meta_offset.to_le_bytes());
    // fmt chunk (52 bytes)
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&52u64.to_le_bytes());
    buf.extend_from_slice(&1u32.to_le_bytes()); // version
    buf.extend_from_slice(&0u32.to_le_bytes()); // format id (DSD raw)
    buf.extend_from_slice(&2u32.to_le_bytes()); // stereo
    buf.extend_from_slice(&channels.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&1u32.to_le_bytes()); // bits per sample
    buf.extend_from_slice(&sample_count.to_le_bytes());
    buf.extend_from_slice(&block_size.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes()); // reserved
    // data chunk
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_chunk_size.to_le_bytes());
    buf.extend_from_slice(&data_payload);
    // trailing ID3v2
    buf.extend_from_slice(&id3);

    fs::write(path, buf).unwrap();
}

/// Write a minimal valid Philips DSDIFF (.dff, DSD64 stereo) file.
fn write_test_dff(path: &Path) {
    let mut prop = Vec::new();
    prop.extend_from_slice(b"SND ");
    // FS chunk
    prop.extend_from_slice(b"FS  ");
    prop.extend_from_slice(&4u64.to_be_bytes());
    prop.extend_from_slice(&2_822_400u32.to_be_bytes());
    // CHNL chunk
    prop.extend_from_slice(b"CHNL");
    prop.extend_from_slice(&10u64.to_be_bytes());
    prop.extend_from_slice(&2u16.to_be_bytes());
    prop.extend_from_slice(b"SLFTSRGT");
    // CMPR chunk
    prop.extend_from_slice(b"CMPR");
    prop.extend_from_slice(&4u64.to_be_bytes());
    prop.extend_from_slice(b"DSD ");

    let dsd_data = vec![0x69u8; 4096]; // 2048 stereo byte-pairs

    let mut body = Vec::new();
    body.extend_from_slice(b"DSD ");
    // FVER chunk
    body.extend_from_slice(b"FVER");
    body.extend_from_slice(&4u64.to_be_bytes());
    body.extend_from_slice(&0x0105_0000u32.to_be_bytes());
    // PROP chunk
    body.extend_from_slice(b"PROP");
    body.extend_from_slice(&(prop.len() as u64).to_be_bytes());
    body.extend_from_slice(&prop);
    // DSD audio chunk
    body.extend_from_slice(b"DSD ");
    body.extend_from_slice(&(dsd_data.len() as u64).to_be_bytes());
    body.extend_from_slice(&dsd_data);

    let mut buf = Vec::new();
    buf.extend_from_slice(b"FRM8");
    buf.extend_from_slice(&(body.len() as u64).to_be_bytes());
    buf.extend_from_slice(&body);
    fs::write(path, buf).unwrap();
}

/// Write a tiny valid 16-bit 44.1kHz stereo PCM WAV file
fn write_test_wav(path: &Path) {
    let data_len = 4410u32 * 4;
    let mut buf = Vec::new();
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_len).to_le_bytes());
    buf.extend_from_slice(b"WAVEfmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&44100u32.to_le_bytes());
    buf.extend_from_slice(&(44100u32 * 4).to_le_bytes());
    buf.extend_from_slice(&4u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_len.to_le_bytes());
    buf.resize(buf.len() + data_len as usize, 0);
    fs::write(path, buf).unwrap();
}

#[test]
fn browse_tree_round_trip() {
    let parsed = parse_browse_tree(DEFAULT_BROWSE_TREE_TEXT);
    assert!(!parsed.is_empty());
    let serialized = serialize_browse_tree(&parsed);
    let reparsed = parse_browse_tree(&serialized);
    assert_eq!(parsed.len(), reparsed.len());
    assert_eq!(parsed[0].name, "Album Artist");
    assert!(parsed[0].a_to_z);
    assert!(!parsed[0].track_listing);
}

#[tokio::test]
async fn end_to_end_scan_upnp_dop_and_web_api() {
    let tmp = TempDir::new().unwrap();
    let music_dir = tmp.path().join("Music");
    let album_dir = music_dir.join("The Miles Quartet").join("Kind of Rust");
    fs::create_dir_all(&album_dir).unwrap();

    // Cover art (minimal 1x1 PNG)
    let png_1x1: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
        0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
        0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
        0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
        0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    fs::write(album_dir.join("folder.png"), png_1x1).unwrap();

    let dsf_path = album_dir.join("01 - So Fast.dsf");
    write_test_dsf(&dsf_path, "So Fast", "The Miles Quartet; John Coltrane", "Kind of Rust", "Jazz/Fusion");
    let wav_path = album_dir.join("02 - Blue Zero.wav");
    write_test_wav(&wav_path);
    let dff_path = album_dir.join("03 - Pure DSDIFF.dff");
    write_test_dff(&dff_path);
    // Add QNAP .@__thumb/ fake .flac and AppleDouble ._*.mp3 that MUST be skipped with 0 errors
    let thumb_dir = album_dir.join(".@__thumb");
    fs::create_dir_all(&thumb_dir).unwrap();
    fs::write(thumb_dir.join("s100_01 - So Fast.flac"), b"\xFF\xD8\xFF\xE0NOT_A_FLAC").unwrap();
    fs::write(album_dir.join("._01 - So Fast.mp3"), b"AppleDoubleJunk").unwrap();

    fs::write(
        album_dir.join("favorites.m3u"),
        "01 - So Fast.dsf\n02 - Blue Zero.wav\n",
    )
    .unwrap();

    // Verify native Rust DoP encoders directly (both DSF and DFF)
    let dop_wav = encode_dsf_to_dop_wav(&dsf_path).unwrap();
    assert_eq!(&dop_wav[0..4], b"RIFF");
    assert_eq!(&dop_wav[8..12], b"WAVE");
    assert_eq!(dop_wav[46], 0x05); // First DoP marker byte in 24-bit LE frame
    assert_eq!(dop_wav[52], 0xFA); // Second alternating DoP marker byte

    let dff_dop_wav = encode_dff_to_dop_wav(&dff_path).unwrap();
    assert_eq!(&dff_dop_wav[0..4], b"RIFF");
    assert_eq!(&dff_dop_wav[8..12], b"WAVE");
    assert_eq!(dff_dop_wav[46], 0x05);
    assert_eq!(dff_dop_wav[52], 0xFA);

    let data_dir = tmp.path().join("data");
    let paths = ConfigPaths::from_data_dir(data_dir);
    let state = AppState::initialize(paths).unwrap();
    {
        let mut cfg = state.config.write().unwrap();
        cfg.media_folders = vec![music_dir.to_string_lossy().to_string()];
        cfg.tag_renames = "genre:=Jazz/Fusion:=Jazz".to_string();
    }

    // Run full scan
    state.trigger_scan(true).await.unwrap();
    {
        let idx = state.index.load();
        assert_eq!(idx.stats.tracks, 3);
        assert_eq!(idx.stats.dsd_tracks, 2);
        assert_eq!(idx.stats.playlists, 1);
        let dsf_track = idx.tracks.iter().find(|t| t.title == "So Fast").unwrap();
        assert_eq!(dsf_track.genre, "Jazz"); // tag rename applied!
        assert_eq!(dsf_track.artists, vec!["The Miles Quartet".to_string(), "John Coltrane".to_string()]);
        assert_eq!(dsf_track.artist_sort, "Miles Quartet, The"); // smart 'The' sorting!
        assert!(dsf_track.art_hash.is_some());
        let st = state.scan_status.lock().unwrap();
        assert_eq!(st.files_errors, 0, "QNAP .@__thumb and AppleDouble files must produce 0 errors");
    }

    // Run incremental scan and verify 100% cache hit
    state.trigger_scan(false).await.unwrap();
    {
        let st = state.scan_status.lock().unwrap();
        assert_eq!(st.files_cached, 3);
        assert_eq!(st.files_scanned, 0);
    }

    // Test UPnP HTTP endpoints
    let upnp = build_upnp_router(state.clone());

    let desc_resp = upnp
        .clone()
        .oneshot(Request::builder().uri("/DeviceDescription.xml").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(desc_resp.status(), StatusCode::OK);
    let desc_body = axum::body::to_bytes(desc_resp.into_body(), 65536).await.unwrap();
    let desc_str = String::from_utf8(desc_body.to_vec()).unwrap();
    assert!(desc_str.contains("DMS-1.50"));
    assert!(desc_str.contains("ContentDirectory:1"));

    // Test UPnP SOAP Browse on root ("0")
    let browse_soap = r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><u:Browse xmlns:u="urn:schemas-upnp-org:service:ContentDirectory:1"><ObjectID>0</ObjectID><BrowseFlag>BrowseDirectChildren</BrowseFlag><Filter>*</Filter><StartingIndex>0</StartingIndex><RequestedCount>50</RequestedCount><SortCriteria></SortCriteria></u:Browse></s:Body></s:Envelope>"#;
    let browse_resp = upnp
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/control/ContentDirectory")
                .header("SOAPACTION", "\"urn:schemas-upnp-org:service:ContentDirectory:1#Browse\"")
                .header(header::USER_AGENT, "WiiM-Home/2.0")
                .body(Body::from(browse_soap))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(browse_resp.status(), StatusCode::OK);
    let browse_body = String::from_utf8(
        axum::body::to_bytes(browse_resp.into_body(), 131072).await.unwrap().to_vec(),
    )
    .unwrap();
    assert!(browse_body.contains("Album Artist"));
    assert!(browse_body.contains("Dynamic Browsing"));
    assert!(browse_body.contains("Playlists"));

    // Test UPnP SOAP Search
    let search_soap = r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><u:Search xmlns:u="urn:schemas-upnp-org:service:ContentDirectory:1"><ContainerID>0</ContainerID><SearchCriteria>dc:title contains "So Fast"</SearchCriteria><Filter>*</Filter><StartingIndex>0</StartingIndex><RequestedCount>10</RequestedCount><SortCriteria></SortCriteria></u:Search></s:Body></s:Envelope>"#;
    let search_resp = upnp
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/control/ContentDirectory")
                .header("SOAPACTION", "\"urn:schemas-upnp-org:service:ContentDirectory:1#Search\"")
                .body(Body::from(search_soap))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(search_resp.status(), StatusCode::OK);
    let search_body = String::from_utf8(
        axum::body::to_bytes(search_resp.into_body(), 131072).await.unwrap().to_vec(),
    )
    .unwrap();
    assert!(search_body.contains("So Fast"));
    assert!(search_body.contains("audio/dsd"));

    // Test direct HTTP Range streaming + DoP streaming + Album Art serving
    let (track_id, art_hash) = {
        let idx = state.index.load();
        let t = idx.tracks.iter().find(|t| t.title == "So Fast").unwrap();
        (t.id, t.art_hash.clone().unwrap())
    };
    let range_resp = upnp
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/content/{track_id}.dsf"))
                .header(header::RANGE, "bytes=0-31")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(range_resp.status(), StatusCode::PARTIAL_CONTENT);
    let range_bytes = axum::body::to_bytes(range_resp.into_body(), 1024).await.unwrap();
    assert_eq!(range_bytes.len(), 32);
    assert_eq!(&range_bytes[0..4], b"DSD ");

    let dop_resp = upnp
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/content/{track_id}.wav?stream=dop"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dop_resp.status(), StatusCode::OK);
    let dop_bytes = axum::body::to_bytes(dop_resp.into_body(), 1024 * 1024).await.unwrap();
    assert_eq!(&dop_bytes[0..4], b"RIFF");

    let art_resp = upnp
        .clone()
        .oneshot(Request::builder().uri(format!("/aa/{art_hash}")).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(art_resp.status(), StatusCode::OK);

    // Thumbnail & built-in category icon endpoints
    let thumb_resp = upnp
        .clone()
        .oneshot(Request::builder().uri(format!("/aa/{art_hash}?thumb=1")).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(thumb_resp.status(), StatusCode::OK);

    let cat_icon_resp = upnp
        .clone()
        .oneshot(Request::builder().uri("/icon/cat/AlbumArtist.png").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(cat_icon_resp.status(), StatusCode::OK);
    let icon_bytes = axum::body::to_bytes(cat_icon_resp.into_body(), 65536).await.unwrap();
    assert_eq!(&icon_bytes[0..4], b"\x89PNG");

    // GENA SUBSCRIBE & UNSUBSCRIBE
    let sub_resp = upnp
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::from_bytes(b"SUBSCRIBE").unwrap())
                .uri("/event/ContentDirectory")
                .header("CALLBACK", "<http://127.0.0.1:9999/notify>")
                .header("NT", "upnp:event")
                .header("TIMEOUT", "Second-1800")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sub_resp.status(), StatusCode::OK);
    let sid = sub_resp.headers().get("SID").unwrap().to_str().unwrap().to_string();
    assert!(sid.starts_with("uuid:"));
    let unsub_resp = upnp
        .oneshot(
            Request::builder()
                .method(Method::from_bytes(b"UNSUBSCRIBE").unwrap())
                .uri("/event/ContentDirectory")
                .header("SID", &sid)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unsub_resp.status(), StatusCode::OK);

    // Test Web UI API
    let web = build_web_router(state.clone());
    let status_resp = web
        .clone()
        .oneshot(Request::builder().uri("/api/status").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(status_resp.status(), StatusCode::OK);
    let status_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(status_resp.into_body(), 65536).await.unwrap(),
    )
    .unwrap();
    assert_eq!(status_json["stats"]["tracks"], 3);
    assert_eq!(status_json["stats"]["dsd_tracks"], 2);
    assert!(status_json["control_points"].as_array().unwrap().iter().any(|c| c["user_agent"] == "WiiM-Home/2.0"));

    // Create and edit a secondary UPnP instance (PUT /api/instances/{id})
    let add_inst = web
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/instances")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"name":"Classical Room","upnp_port":26127}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(add_inst.status(), StatusCode::OK);
    let inst_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(add_inst.into_body(), 16384).await.unwrap(),
    )
    .unwrap();
    let inst_id = inst_json["instances"][0]["id"].as_u64().unwrap() as u32;
    let put_inst = web
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(format!("/api/instances/{inst_id}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"name":"Classical Room","upnp_port":26127,"enabled":true,"media_folders":["/share/Classical"],"exclusions":"[excludeall]\n[>48khz]\n","browse_tree":"Composer\n_root_\n"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_inst.status(), StatusCode::OK);
    {
        let cfg = state.config.read().unwrap();
        let saved = cfg.sub_instances.iter().find(|s| s.id == inst_id).unwrap();
        assert_eq!(saved.browse_tree.as_deref(), Some("Composer\n_root_\n"));
    }

    let index_resp = web
        .clone()
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(index_resp.status(), StatusCode::OK);

    // Test PIN protection, backup export, and browse tree save
    let pin_resp = web
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/pin")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"current_pin":"","new_pin":"4242"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pin_resp.status(), StatusCode::OK);
    let cookie = pin_resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    // Without cookie -> 401
    let unauth = web
        .clone()
        .oneshot(Request::builder().uri("/api/status").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // With cookie -> 200 backup export
    let backup = web
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/backup/export")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(backup.status(), StatusCode::OK);

    // Verify control point blocking and overrides
    {
        let mut cfg = state.config.write().unwrap();
        cfg.blocked_control_points = "EvilRenderer".to_string();
    }
    let upnp2 = build_upnp_router(state.clone());
    let blocked_resp = upnp2
        .clone()
        .oneshot(
            Request::builder()
                .uri("/DeviceDescription.xml")
                .header(header::USER_AGENT, "EvilRenderer/1.0")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(blocked_resp.status(), StatusCode::FORBIDDEN);

    // Verify ChorusDS [NoBrowse] override returns 0 entries
    let chorus_resp = upnp2
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/control/ContentDirectory")
                .header("SOAPACTION", "\"urn:schemas-upnp-org:service:ContentDirectory:1#Browse\"")
                .header(header::USER_AGENT, "ChorusDS/3.0")
                .body(Body::from(browse_soap))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(chorus_resp.status(), StatusCode::OK);
    let chorus_body = String::from_utf8(
        axum::body::to_bytes(chorus_resp.into_body(), 65536).await.unwrap().to_vec(),
    )
    .unwrap();
    assert!(chorus_body.contains("<TotalMatches>0</TotalMatches>"));
}

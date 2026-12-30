# Sonic UPnP — High-Performance UPnP/DLNA Audio Server for QNAP

A statically linked UPnP/DLNA audio server written in Rust for QNAP NAS (QTS 4.x / 5.x / QuTS hero, `x86_64`), with fast scans, browsing from memory, and low RAM and CPU use.

## Highlights
- **Single Static Binary (`x86_64-unknown-linux-musl`):** Zero glibc version dependencies.
- **Parallel Multi-Core Tag & DSD Scanner:** Rayon + pure-Rust `lofty` + zero-copy native `DSF`/`DFF` parser with `(mtime, size)` incremental caching in an ACID `redb` database.
- **Lock-Free Sub-Millisecond Browsing:** Immutable `ArcSwap<LibraryIndex>` serves UPnP `Browse` and `Search` directly from RAM without blocking during rescans.
- **Features:**
  - Customizable Browse Tree (visual + plain-text `{_a_to_z_}`, `{_no_track_list_}`, `root` subtrees)
  - 22 audio formats (FLAC, DSF, DFF, MP3, M4A/AAC, WAV, AIFF, OGG, Opus, WavPack, APE, WMA, TAK, SHN, AC3, EAC3, TTA, SPX, W64, MKA, DTS, MLP) with `ffprobe` + path fallback for legacy/non-standard containers
  - Multi-value tags (`;`, `\\`, ` / ` preserving `AC/DC`), `combine_similar_artists`, `tpe2_as_orchestra`, configurable ignored sort articles (`The, A, An, ...`), classical/encoder fields (`Disc Subtitle`, `Movement`, `Orchestra`, `Soloists`, `Chorus`, `Period`, `Encoder`, `Encoded by`, `Encoder Settings`), and custom user-defined `database_fields`
  - Full UPnP `Search` supporting **Albums, Artists, Composers, Genres, Playlists, and Tracks** (built for WiiM Home App's global search bar)
  - Smart Shuffle (artist anti-repeat spacing + unplayed track weighting), built-in Smart Virtual Folders (`Never Played`, `Forgotten Gems`, `Recently Added (30/90 Days)`, `Hi-Res Audio`), custom rule-based **Smart Folders**, custom Album/Track title format templates, Auto A–Z threshold, and drag-and-drop Browse Tree editor
  - Per-device, per-format transcoding overrides (`[Transcode:wma=flac]`, `[Transcode:dsf=dop]`, `[MaxFreq:192000]`) with 1-click WiiM Ultra preset, plus cross-platform `.m3u`/`.m3u8` playlist path remapping and hot-reloading `inotify` watching for both media & playlist folders
  - All categories: Album Artist, Artist, Album, Title, Composer, Conductor, Genre, Style, Year, Rating, Compilation, Contributing Artist, Album by Release / Release (INV) / Artist, Composer / Work, Bits, Channels, Frequency, Type, Folders & Filename Browsing, Playlists (M3U/M3U8/PLS), `[Details]`
  - Dynamic Browsing with iterative multi-facet include and `[Exclude...]` filtering
  - Smart containers: New / Recent / Top / Least Played Albums & Tracks, Top Artists, Jukebox Track/Album Selection, `[All Tracks]`, `[Shuffle Tracks]`, plus SOAP `SortCriteria` and real GENA `SUBSCRIBE`/`NOTIFY` eventing
  - Audio streaming & DSP: Direct bit-perfect HTTP `Range` streaming, **native Rust DoP (DSD-over-PCM) for both DSF and DFF**, `AsIsSingle` (>2ch auto-downmix), `Stream As` container, per-format streaming rules, FFmpeg transcoding (WAV/LPCM/MP3/FLAC), ReplayGain (Track/Album + 24-bit + preamp dB), Max Bits/Frequency/Channels caps
  - Internet Radio: Manual streams (`<url>|<name>`), TuneIn OPML presets, and live RadioBrowser directory
  - Control Point Management: Recent CPs, Allowed/Blocked lists, Control Point Overrides (`=PLAYSTATION 3`, `[ForceToWAVE]`, `[SimpleBrowse]`, `[NoBrowse]`, etc.)
  - Album Art & Icons: Embedded + folder art extraction with dedicated `browse_artwork_size` thumbnails, UpStream Artwork, custom user container images, and built-in PNG category/A–Z icons
  - Multi-Instance Support (including per-instance custom Browse Trees), Config Backup/Restore JSON, Indexing Error Log, and optional Web UI PIN lock
  - QNAP-hardened scanner automatically skipping `.@__thumb`, `@Recycle`, `.AppleDouble`, and `._*` metadata files

## Default Ports
- **UPnP/DLNA MediaServer:** `26126` (`http://<qnap-ip>:26126/DeviceDescription.xml`)
- **Web Configuration UI:** `45538` (`http://<qnap-ip>:45538/`)

Both ports can be changed in **Indexing & display**.

## Installing on QNAP
### Option 1: QNAP App Center (Recommended)
1. Open **App Center** in QTS / QuTS hero.
2. Open **Settings** (gear icon) -> **General** -> enable **Allow installation of applications without a valid digital signature**.
3. Click **Install Manually** (`+` icon), select `dist/SonicUPnP_0.3.0_x86_64.qpkg`, and click **Install**.
4. Click **Open** on the Sonic UPnP app icon (or browse to `http://<qnap-ip>:45538/`).

### Option 2: Direct Install via SSH
```sh
ssh admin@<qnap-ip> 'cat > /tmp/SonicUPnP_0.3.0_x86_64.qpkg' < dist/SonicUPnP_0.3.0_x86_64.qpkg
ssh admin@<qnap-ip> "sh /tmp/SonicUPnP_0.3.0_x86_64.qpkg && rm -f /tmp/SonicUPnP_0.3.0_x86_64.qpkg"
```

## Building from Source
```bash
cargo test --offline
cargo build --release --target x86_64-unknown-linux-musl
python3 qpkg/build_qpkg.py
```

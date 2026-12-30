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
  - **Now playing:** which client streams what, source vs. output format, direct / DoP / transcoded, ReplayGain, bytes sent
  - **Library health:** missing cover art, year or genre, inconsistent album artists, split albums, possible duplicates (read-only)
  - **Scrobbling** to ListenBrainz and Last.fm with a persistent retry queue, and **webhooks** for playback and scan events
  - **API keys** for scripts, alongside the Web UI PIN
  - **Music apps:** OpenSubsonic API for Symfonium, Feishin, Amperfy, Substreamer and similar players, sharing index, artwork and transcoding with the UPnP side
  - **Folder-only rescans:** a changed file rescans its folder instead of the whole library
  - QNAP-hardened scanner automatically skipping `.@__thumb`, `@Recycle`, `.AppleDouble`, and `._*` metadata files

## Default Ports
- **UPnP/DLNA MediaServer:** `26126` (`http://<qnap-ip>:26126/DeviceDescription.xml`)
- **Web Configuration UI:** `45538` (`http://<qnap-ip>:45538/`)

Both ports can be changed in **Indexing & display**.

## Installing on QNAP
### Option 1: QNAP App Center (Recommended)
1. Open **App Center** in QTS / QuTS hero.
2. Open **Settings** (gear icon) -> **General** -> enable **Allow installation of applications without a valid digital signature**.
3. Click **Install Manually** (`+` icon), select `dist/SonicUPnP_0.6.0_x86_64.qpkg`, and click **Install**.
4. Click **Open** on the Sonic UPnP app icon (or browse to `http://<qnap-ip>:45538/`).

### Option 2: Direct Install via SSH
```sh
ssh admin@<qnap-ip> 'cat > /tmp/SonicUPnP_0.6.0_x86_64.qpkg' < dist/SonicUPnP_0.6.0_x86_64.qpkg
ssh admin@<qnap-ip> "sh /tmp/SonicUPnP_0.6.0_x86_64.qpkg && rm -f /tmp/SonicUPnP_0.6.0_x86_64.qpkg"
```

## Music apps (OpenSubsonic)
Off by default. Turn it on under **Integrations → Music apps**, then add a *Subsonic* server in the app:

- **Server:** `http://<qnap-ip>:45538`
- **Username and password:** shown on the same page. Apps with API-key sign-in can use the password as the key.

The password is generated, opens only `/rest`, and cannot change settings. It has to be stored readable in `config.toml`, because the Subsonic protocol signs in with an MD5 of password and salt. The connection is plain HTTP; use a VPN away from home.

- **Streaming:** the original file, unless the app asks for a lower bit rate or another format. Lossy requests are answered with MP3, whatever codec the app prefers. Formats set to be converted under **Audio & DSP** reach apps as FLAC. If FFmpeg cannot read a file, the original is sent; the FFmpeg in QTS has no AAC, AC3 or DTS decoder, so M4A files with AAC are never converted. ReplayGain and output caps are not applied; apps get the ReplayGain values instead.
- **Plays** count when the app reports them. They then update play counts, scrobble and trigger webhooks like UPnP plays.
- **Playlists** created in an app are stored in Sonic UPnP's data directory and also appear on UPnP players. Playlist files on the music share are read-only in apps.
- **Not supported yet:** favourites, ratings, lyrics, saved play queues, podcasts. Additional UPnP instances are not available to apps.

## Integrations
### What counts as a listen
DLNA servers never see play, pause or stop, only HTTP requests. Sonic UPnP counts a track as listened once half of it (at most 4 minutes) has passed **and** at least that much audio was delivered. Stopping early, skipping and gapless preloading are therefore not scrobbled. Tracks of 30 seconds or less never are.

Limitation: if a player has already buffered the whole file, a pause or stop after that point is invisible to the server and the track may still be counted.

Play counts used by Smart Folders are unchanged: on UPnP players they still increase when a stream starts.

### Webhooks
Each selected event is sent as a JSON `POST` and retried once. Events: `playback.started`, `playback.listened`, `scan.completed`, `scan.failed`.

```json
{
  "event": "playback.started",
  "timestamp": "2026-12-30T13:00:00+00:00",
  "server": { "name": "Sonic UPnP", "version": "0.6.0" },
  "data": { "client_ip": "192.168.1.50", "user_agent": "…", "started_at": 1798635600, "track": { "title": "…", "artist": "…", "album": "…" } }
}
```

### API keys
Create a key under **System → API keys**. Keys only restrict access once a PIN is set; without a PIN the API is open to your network.

```sh
curl -X POST -H "Authorization: Bearer sa_…" http://<qnap-ip>:45538/api/rescan
curl -H "Authorization: Bearer sa_…" http://<qnap-ip>:45538/api/streams
```

HTTPS requests (Last.fm, ListenBrainz, `https://` webhooks) use the `curl` that ships with QTS. Tokens are stored in `config.toml` (readable by the service account only) and are left out of API responses and backups.

## Building from Source
```bash
cargo test --offline
cargo build --release --target x86_64-unknown-linux-musl
python3 qpkg/build_qpkg.py
```

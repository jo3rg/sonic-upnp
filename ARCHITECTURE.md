# Sonic UPnP Architecture

> **Purpose:** Explain how Sonic UPnP is structured, why key technical choices were made, and which boundaries future changes must preserve.
> **Audience:** Contributors, packagers, and anyone auditing the server before running it on a NAS.
> **Related:** [README.md](README.md) · [DESIGN.md](DESIGN.md)

---

## System overview

A single static Rust process serves three front ends from one lock-free in-memory library snapshot:

- **UPnP / DLNA MediaServer (`:26126`):** `ContentDirectory:1` (`Browse`, `Search`), `ConnectionManager:1`, HTTP `Range` audio delivery (`/content/*`), cached artwork and category badges (`/aa/*`, `/icon/*`), SSDP multicast discovery, and GENA eventing.
- **OpenSubsonic API (`:45538/rest/*`):** Phone and desktop music apps (Symfonium, Feishin, Amperfy, Substreamer) sharing the same index, artwork, playlists, audio delivery, and playback tracking.
- **Web UI and REST API (`:45538/` and `/api/*`):** Offline-first configuration console, live stream monitor, library health audit, and automation endpoints.

```mermaid
flowchart TB
  subgraph Storage["Disk (QNAP Data Directory)"]
    CFG["config.toml &amp; browse_tree.txt"]
    DB[("library.redb\n(tracks, play counts, folder cache)")]
    ART["art_cache/ &amp; user_images/"]
    PL["playlists/*.m3u8"]
  end

  subgraph Ingest["Scanning &amp; Watch Pipeline"]
    FS["Music &amp; Playlist Shares"] -->|Rayon + lofty + native DSF/DFF| SCAN["scanner.rs"]
    FS -->|inotify folder events| WATCH["Folder-scoped Rescan"]
    WATCH --> SCAN
  end

  SCAN --> DB
  SCAN --> ART
  SCAN -->|Atomic swap| IDX["ArcSwap&lt;LibraryIndex&gt;\n(Immutable RAM Snapshot)"]
  PL --> IDX

  subgraph FrontEnds["Single Process Front Ends"]
    UPNP["upnp/server.rs :26126\nSOAP Browse · Search · SSDP · GENA"]
    SUB["subsonic/ :45538/rest\nOpenSubsonic JSON &amp; XML"]
    WEB["web/server.rs :45538\nWeb UI · REST API · Health"]
  end

  IDX --> UPNP
  IDX --> SUB
  IDX --> WEB

  UPNP --> STREAM["stream.rs\nRange · Native DoP · FFmpeg DSP"]
  SUB --> STREAM
  STREAM --> PLAY["playback.rs\nDelivery-based Listen Tracker"]
  PLAY --> INT["integrations.rs\nListenBrainz · Last.fm · Webhooks"]
```

### Core performance invariants

1. **In-process parallel tag reading:** Rayon walks the library and parses tags with pure-Rust `lofty` plus a zero-copy `DSF`/`DFF` parser. No per-file subprocesses are spawned for standard formats.
2. **Lock-free reads during rescans:** `LibraryIndex` is immutable once built and published via `ArcSwap`. UPnP `Browse`, UPnP `Search`, and OpenSubsonic endpoints never wait on a scan or database lock.
3. **Zero-buffering audio streaming:** Files stream directly from disk with HTTP `Range` support, or through streaming native DoP / FFmpeg pipes, without loading tracks into memory.

---

## Architecture Decision Records (ADRs)

### ADR-001: Pure-Rust static `x86_64-unknown-linux-musl` binary
- **Context:** QNAP QTS 4.x, QTS 5.x, and QuTS hero ship different, often older `glibc` versions. Dynamically linked binaries break across firmware updates.
- **Decision:** Build exclusively with pure-Rust crates (`tokio`, `axum`, `redb`, `lofty`, `rayon`, `arc-swap`, `socket2`, `notify`, `serde`, `toml`) and target `x86_64-unknown-linux-musl`.
- **Consequences:** One ~3.5 MB executable with zero shared-library dependencies that runs on any `x86_64` QNAP firmware.

### ADR-002: Lock-free `LibraryIndex` backed by `redb`
- **Context:** Collections of 50,000–250,000+ tracks hit SQLite lock contention and query latency during control-point browsing, especially while background rescans write updates.
- **Decision:** Persist track metadata, play history, and folder cache in crash-safe `redb` (`library.redb`). Build a compact `LibraryIndex` in RAM and swap it atomically via `ArcSwap` after each scan.
- **Consequences:** Sub-millisecond lock-free browsing; incremental scans skip unchanged files using `(path, mtime, size)` checks.

### ADR-003: Non-conflicting default ports
- **Context:** NAS units frequently run several media servers side by side (Plex, Jellyfin, MinimServer, QNAP Media Streaming Add-on).
- **Decision:** Default to UPnP port `26126` and Web/OpenSubsonic port `45538`, both configurable in the Web UI and `config.toml`.
- **Consequences:** Sonic UPnP installs and runs alongside other media servers without port collisions.

### ADR-004: Infer UPnP listens from audio delivery, not HTTP requests
- **Context:** DLNA renderers preload the next track for gapless playback, reconnect with `Range` requests, and close sockets on skip. Counting raw HTTP requests scrobbles tracks nobody heard.
- **Decision:** `PlaybackTracker` maintains one active and one preloading session per client IP. A listen is emitted only after half the track's duration (capped at 4 minutes) has elapsed **and** at least that much audio has been delivered. Tracks of 30 seconds or less are never scrobbled.
- **Consequences:** Negligible overhead (one relaxed atomic add per 64–128 KiB chunk). Limitation: if a renderer buffers an entire track ahead of playback, pausing after full delivery is invisible to the server.

### ADR-005: System `curl` for outbound HTTPS
- **Context:** ListenBrainz, Last.fm, and `https://` webhooks require TLS. Bundling a Rust TLS stack and CA store increases binary size and certificate maintenance.
- **Decision:** Plain HTTP uses Tokio sockets directly. HTTPS invokes QTS's system `curl`, passing headers and tokens via `stdin` config so secrets never appear in `ps`. Redirects are disabled.
- **Consequences:** Keeps the static binary small and uses QTS's maintained CA certificates. Environments without `curl` surface a clear integration error.

### ADR-006: OpenSubsonic on the shared index and stream pipeline
- **Context:** Mobile and desktop music apps speak Subsonic rather than UPnP. Maintaining a separate database or streaming stack would double RAM and diverge in behavior.
- **Decision:** Serve `/rest/*` on the web port directly from the shared `ArcSwap<LibraryIndex>`. Build the Subsonic artist/album `Catalog` lazily via `OnceLock` on first app request. Route all audio through `stream::deliver`, the same delivery engine UPnP uses.
- **Auth boundary:** OpenSubsonic uses its own generated password scoped strictly to `/rest/*`. It must remain readable in `config.toml` (`0600`) because Subsonic token auth computes `md5(password + salt)`. The Web UI PIN and REST API keys remain SHA-256 hashed and are not accepted on `/rest/*`.
- **Consequences:** Zero extra RAM when no music app is used; shared artwork, playlists, and scrobbling when enabled.

### ADR-007: Folder-scoped incremental rescans
- **Context:** Re-walking an entire music share on every file change wastes I/O and wakes sleeping NAS disks.
- **Decision:** The `inotify` watcher debounces dirty folders (1.5 s quiet window, 20 s max), rescans only affected directories on top of the current index, and writes only changed rows to `redb`. Overflow events or changes spanning >500 folders fall back to a full incremental scan.
- **Consequences:** Adding an album updates the library in under a second; QTS thumbnail/metadata churn (`.@__thumb`, `._*`, `@Recycle`) triggers no scan.

### ADR-008: App playlists stored in the data directory
- **Context:** OpenSubsonic apps expect to create, edit, and delete playlists, while the user's music share should remain read-only.
- **Decision:** Store app-managed playlists as `.m3u8` files under `<data>/playlists/` and merge them with scanned share playlists under the scan publication lock.
- **Consequences:** Music shares are never modified; playlists created in Symfonium or Feishin immediately appear on UPnP players too.

### ADR-009: Playable Mixes (`Track Mix`, `Album Mix`, `Decade Mix`) as first-class UPnP containers
- **Context:** Traditional UPnP "random album" folders return nested album containers, forcing listeners on WiiM or similar control points to open albums one at a time.
- **Decision:** Expose `Mixes` (`Track Mix`, `Album Mix`, `Decade Mix`) as `playlistContainer` endpoints in `browse.rs`. `Album Mix` emits complete albums in disc/track order back-to-back up to `dynamic_playlist_count` without truncating the final album; `Decade Mix` offers `[Random Decade]` plus every decade in the library. All mixes respect active `BrowseFilter` stacks.
- **Consequences:** One-tap continuous mixes on UPnP players, reusable both at root and inside filtered branches (for example `Genre -> Rock -> Mixes`).

---

## Module map

Each module owns a single responsibility and boundary:

| Module | Owns | Boundary / Notes |
|---|---|---|
| `src/config.rs` | `AppConfig`, `DEFAULT_BROWSE_TREE_TEXT`, `BROWSE_OPTIONS`, `ConfigPaths`, PIN/API-key hashing | Secret redaction (`redact` / `adopt_secrets`) is enforced here before config leaves the server |
| `src/model.rs` | Core domain structs (`Track`, `AudioFormat`, `Playlist`, `BrowseTreeNode`, `LibraryStats`) | Pure data types shared across scanner, index, UPnP, Subsonic, and Web UI |
| `src/store.rs` | `redb` ACID persistence for tracks, play counts, and artwork hash cache | Only module that touches `library.redb` |
| `src/scanner.rs` | Parallel Rayon `lofty` + native DSD (`DSF`/`DFF`) scanner, art extraction, playlist parsing, normalization | Produces complete snapshots; never mutates live browse state directly |
| `src/dsd.rs` | Zero-copy `DSF`/`DFF` header parser and native Rust DoP (DSD-over-PCM) framing | Pure Rust; no FFmpeg dependency for DSD playback |
| `src/index.rs` | Immutable `LibraryIndex`, `LivePlayCounters`, UPnP `SearchCriteria` parser | Published via `ArcSwap`; Subsonic `Catalog` initialized lazily via `OnceLock` |
| `src/browse.rs` | Browse tree parser/serializer, `ObjectRef` postcard encoding, UPnP `Browse` & `Search`, Mixes, Smart Shuffle | Stateless evaluation over `(LibraryIndex, AppConfig, ControlPointPolicy)` |
| `src/rules.rs` | Control-point overrides, exclusion rules, tag renames, Smart Folder query parser | Pure rule evaluation shared by scanner, browse, and transcoder |
| `src/transcode.rs` | Stream-mode resolution (`Direct`, `DoP`, `WAV`, `LPCM`, `MP3`, `FLAC`), ReplayGain & cap planning | Decides *how* a track should be delivered; does not perform HTTP I/O |
| `src/stream.rs` | Unified HTTP audio delivery (`Range`, DoP stream, FFmpeg pipe with original-file fallback) | Single streaming implementation used by both UPnP and OpenSubsonic |
| `src/playback.rs` | Live stream registry, per-IP active/preloading sessions, started/listened event emission | Bridges `stream.rs` byte delivery to `integrations.rs` and the Now Playing UI |
| `src/integrations.rs` | ListenBrainz, Last.fm signing/submission, persistent retry queue, webhook dispatch | Runs on a background Tokio task; never blocks audio streaming |
| `src/outbound.rs` | Outbound HTTP (Tokio) and HTTPS (`curl` via stdin config) client | Prevents secrets from leaking into command-line arguments |
| `src/subsonic/` | OpenSubsonic `/rest/*` routing, auth, lazy `Catalog`, JSON/XML response rendering | Isolated front end over `LibraryIndex` and `stream::deliver` |
| `src/playlists.rs` | Managed `.m3u8` playlist CRUD in `<data>/playlists/` | Keeps music shares read-only |
| `src/health.rs` | Read-only library audit (missing art/year/genre, split albums, inconsistent artists, duplicates) | Pure inspection over `LibraryIndex` |
| `src/icons.rs` | Built-in 120×120 PNG category/A-Z/mix badge generator and user custom image lookup | Pure Rust `image` rendering; zero external assets |
| `src/radio.rs` | Manual radio list parser, TuneIn OPML parser, RadioBrowser fetcher | Populates in-memory station caches |
| `src/upnp/` | `ssdp.rs` multicast discovery, `xml.rs` DIDL-Lite/SOAP/SCPD, `server.rs` Axum routes | Speaks UPnP/DLNA 1.50 |
| `src/web/` | `server.rs` + `integrations.rs` Axum REST API and embedded static UI (`web/`) | Enforces PIN session cookies and bearer API-key auth |
| `qpkg/build_qpkg.py` | Reproducible `.qpkg` packager producing `dist/SonicUPnP_<ver>_x86_64.qpkg` | Pure Python 3; no QNAP QDK host required |

---

## On-disk data layout

All runtime state lives under the data directory (on QNAP: `/share/<volume>/.qpkg/SonicUPnP/data/.SonicUPnP/`):

```text
.SonicUPnP/
├── config.toml          # Server, DSP, rules, and integration settings (mode 0600)
├── browse_tree.txt      # Plain-text UPnP browse hierarchy
├── library.redb         # ACID track metadata, play history, and folder cache
├── art_cache/           # Extracted and resized album artwork thumbnails
├── user_images/         # Optional user-uploaded container icons (e.g. Genre.png)
└── playlists/           # App-created .m3u8 playlists (OpenSubsonic + UPnP)
```

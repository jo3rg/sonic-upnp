# Sonic UPnP — UPnP/DLNA Audio Server for QNAP

## 1. Overview

One process serves three front ends from a single in-memory library:

- **UPnP/DLNA** (`MediaServer:1`): `ContentDirectory` with `Browse` and `Search`, `ConnectionManager`, audio under `/content/*`, album art under `/aa/*`, SSDP discovery and GENA events.
- **OpenSubsonic** (`/rest/*`) for phone and desktop players.
- **Web UI and REST API** (`/`, `/api/*`) for configuration, status and integrations.

Design choices behind the speed:

1. Tags are read in parallel inside the process (Rayon, `lofty`, a native DSF/DFF header parser). No helper processes per file.
2. `redb` persists the library; every browse and search is answered from an immutable index in RAM that is swapped atomically after a scan.
3. DIDL-Lite is written straight into a buffer, and files are streamed with HTTP `Range` support without being loaded into memory.

The browse tree is plain text: one path per line, levels separated by backslashes, with the directives `{_a_to_z_}` and `{_no_track_list_}`.

---

## 2. Architecture Decision Records (ADRs)

### ADR-001: Pure-Rust Static `x86_64-unknown-linux-musl` Binary
- **Context:** QNAP QTS 4.x/5.x and QuTS hero run varying older glibc versions. A dynamically linked binary would depend on the firmware.
- **Decision:** Use pure-Rust crates (`tokio`, `axum`, `redb`, `lofty`, `rayon`, `arc-swap`, `socket2`, `notify`, `serde`, `toml`) and compile with `--target x86_64-unknown-linux-musl`.
- **Consequences:** Single self-contained executable with zero shared library dependencies; works on any x86_64 QNAP firmware.

### ADR-002: Lock-Free In-Memory `LibraryIndex` + `redb` Persistent Cache
- **Context:** Large FLAC/DSD collections (50k–250k+ tracks) suffer from SQLite lock contention and multi-join latency during control-point browsing, especially during background rescans.
- **Decision:** Persist scanned track metadata, play history, and folder cache in a crash-safe `redb` database (`library.redb`). Build a compact `LibraryIndex` in RAM swapped atomically via `ArcSwap` after scans.
- **Consequences:** Reads are completely lock-free and never block during rescans; incremental scans skip unchanged files via `(path, mtime, size)` checks.

### ADR-003: Default Ports
- **Context:** A NAS often runs several media servers at once, so common ports may be taken.
- **Decision:** UPnP port `26126` and web port `45538`, both configurable in the Web UI and `config.toml`.
- **Consequences:** Runs next to other media servers without configuration.

### ADR-004: Infer Listening from Delivery, Not Requests
- **Context:** Renderers preload the next track, reconnect with `Range`, and abort on skip. Counting requests would scrobble tracks nobody heard.
- **Decision:** `PlaybackTracker` keeps one current and one preloading session per client IP. A listen needs both elapsed time and delivered bytes to pass the threshold. Response bodies are wrapped in a counting reader whose drop ends the stream.
- **Consequences:** One relaxed atomic add per 64–128 KiB chunk. Two players behind one IP share a session. Pauses after full buffering cannot be detected.

### ADR-005: System `curl` for Outbound HTTPS
- **Context:** Scrobbling needs TLS; a Rust TLS stack adds crates, binary size and a CA bundle to maintain.
- **Decision:** Plain HTTP uses a Tokio socket. HTTPS runs the QTS `curl`, configured through stdin so tokens never appear in the process list. Redirects are not followed.
- **Consequences:** No new crates. HTTPS integrations fail with a clear message where `curl` is missing.

### ADR-006: OpenSubsonic on the Shared Index
- **Context:** Phone and desktop players speak Subsonic, not UPnP. A second library model would double RAM and drift apart.
- **Decision:** `/rest/*` runs on the web port and reads the same `ArcSwap<LibraryIndex>`. Album and artist entries (`Catalog`) hold positions into the track list and are built on the first request. One JSON model is rendered as JSON or XML. Audio goes through `stream::deliver`, the code path UPnP uses.
- **Authentication:** one generated password in its own scope. It must be readable, because token sign-in is `md5(password + salt)`; the PIN and API keys stay hashed and are not accepted here.
- **Plays:** the protocol lets apps report plays, so sessions marked `self_reporting` never create events from delivery.
- **Consequences:** No new crates, and no cost while no app connects. Ids are hashes of names and paths, so they survive rescans but change when an album is renamed.

### ADR-007: Folder-Scoped Rescans
- **Context:** Every file event used to walk the library, re-read all folder covers and rewrite the whole track table.
- **Decision:** The watcher collects affected folders, waits for 1.5 s of quiet (20 s at most) and rescans only those on top of the current index. Only changed rows are written. Lost events or more than 500 folders fall back to a complete incremental scan.
- **Consequences:** Cost follows the size of the change. Events for QTS thumbnails and unrelated files cause no scan at all.

### ADR-008: App Playlists as Files in the Data Directory
- **Context:** Apps create playlists; the music share must not be written to.
- **Decision:** One `.m3u8` per playlist under `<data>/playlists`, holding track paths. They are merged into the index next to scanned playlists, under a lock shared with scan publication.
- **Consequences:** UPnP players see them too. Tracks that are temporarily missing stay in the file.

---

## 3. Module Decomposition

| Module | Responsibility |
|---|---|
| `src/config.rs` | Load/save `config.toml`, `browse_tree.txt`, QNAP folder auto-detection, exclusions, tag rename rules, PIN hashing |
| `src/model.rs` | Core domain types: `Track`, `AudioFormat`, `BrowseTreeNode`, `ScanState`, `ControlPointInfo`, `ServerStats` |
| `src/store.rs` | `redb` ACID persistence for track metadata cache, play counts/timestamps, and disk album art cache |
| `src/scanner.rs` | Parallel Rayon `lofty` + DSD (`DSF`/`DFF`) scanner, folder/embedded art extraction, M3U/PLS playlists, normalization, watcher |
| `src/index.rs` | `LibraryIndex` + `ArcSwap` holder, sort/normalization tables, fast UPnP `Search` |
| `src/browse.rs` | Browse tree parser/serializer & container/item evaluator (A–Z, Dynamic Browsing, smart playlists, folder tree) |
| `src/playback.rs` | Live stream registry, per-client listening sessions, started/listened events |
| `src/integrations.rs` | ListenBrainz and Last.fm submission, retry queue worker, webhook dispatch |
| `src/stream.rs` | Audio delivery for both front ends: `Range`, DoP, FFmpeg |
| `src/subsonic/` | OpenSubsonic endpoints, sign-in, catalog, JSON/XML rendering |
| `src/playlists.rs` | Playlists created by apps |
| `src/outbound.rs` | Outbound HTTP (Tokio socket) and HTTPS (system `curl`) |
| `src/health.rs` | Read-only library audit |
| `src/web/integrations.rs` | REST endpoints for streams, health, integrations and API keys |
| `src/upnp/ssdp.rs` | Multicast SSDP `239.255.255.250:1900` discovery, `M-SEARCH` replies, `ssdp:alive`/`ssdp:byebye` |
| `src/upnp/xml.rs` | DeviceDescription, ContentDirectory & ConnectionManager SCPDs, SOAP responses, DIDL-Lite 1.0 + DLNA 1.50 XML |
| `src/upnp/server.rs` | Axum UPnP HTTP server (`/DeviceDescription.xml`, `/scpd/*`, `/control/*`, `/event/*`, `/content/*`, `/aa/*`) |
| `src/web/server.rs` | Axum Web Configuration UI & REST API (`/`, `/api/*`, embedded static UI assets) |
| `qpkg/build_qpkg.py` | Reproducible QNAP `.qpkg` packager generating `SonicUPnP_<ver>_x86_64.qpkg` |

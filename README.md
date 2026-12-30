<div align="center">
  <img src="assets/brand/sonic-upnp-app-icon.svg" alt="Sonic UPnP logo" width="96" height="96" />
  <h1>Sonic UPnP</h1>
  <p><strong>A fast, self-contained UPnP/DLNA and OpenSubsonic audio server for QNAP NAS, written in Rust.</strong></p>

  <p>
    <a href="https://github.com/jo3rg/sonic-upnp/releases/latest"><img src="https://img.shields.io/github/v/release/jo3rg/sonic-upnp?style=flat-square&color=1d4ed8" alt="Latest release" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPLv3-15803d?style=flat-square" alt="AGPLv3 License" /></a>
    <img src="https://img.shields.io/badge/QNAP-QTS%20%2F%20QuTS%20hero%20x86__64-0f172a?style=flat-square" alt="QNAP x86_64" />
    <img src="https://img.shields.io/badge/binary-static%20musl%20(~3.5%20MB)-6d28d9?style=flat-square" alt="Static musl binary" />
    <img src="https://img.shields.io/badge/protocols-UPnP%2FDLNA%20%2B%20OpenSubsonic-0e7490?style=flat-square" alt="UPnP/DLNA and OpenSubsonic" />
  </p>

  <p>
    <a href="#install-on-qnap">Install</a> ·
    <a href="#what-it-does">Features</a> ·
    <a href="#mixes-and-smart-browsing">Mixes</a> ·
    <a href="#music-apps-opensubsonic">Music Apps</a> ·
    <a href="#web-ui-screenshots">Screenshots</a> ·
    <a href="#how-it-works">Architecture</a> ·
    <a href="#build-from-source">Build</a>
  </p>
</div>

---

Sonic UPnP turns a QNAP NAS into a dedicated audio server for hi-fi streamers (WiiM, Naim, Linn, Cambridge Audio, Sonos, and other UPnP/DLNA renderers) and mobile or desktop music apps (Symfonium, Feishin, Amperfy, Substreamer).

It ships as a single statically linked `x86_64-unknown-linux-musl` binary packaged as a QNAP `.qpkg` installer: no Docker container, no JVM, no glibc dependency, and no database server to maintain.

<p align="center">
  <img src="docs/screenshots/overview.png" alt="Sonic UPnP Overview dashboard" width="900" />
</p>

---

## Why Sonic UPnP

Most NAS media servers either trade away browsing speed on large libraries, ship heavy runtimes, or separate UPnP players from phone apps. Sonic UPnP is built around three practical goals:

- **Instant browsing at library scale:** Metadata is cached in an embedded ACID `redb` database and served from an immutable in-memory index (`ArcSwap<LibraryIndex>`). Browsing and search never block during background rescans.
- **Bit-perfect by default, flexible when needed:** Stream original files over HTTP `Range`, wrap `DSF`/`DFF` in native Rust DoP (DSD-over-PCM) with zero external tools, or transcode per format and per device using QTS's built-in FFmpeg.
- **One library for every player:** UPnP/DLNA streamers and OpenSubsonic apps share the same index, artwork cache, playlists, play counts, and scrobbling pipeline.

---

## Install on QNAP

**Requirements:** An `x86_64` QNAP NAS running QTS 4.x, QTS 5.x, or QuTS hero.

### Option 1: QNAP App Center (recommended)

1. Download the latest `SonicUPnP_<version>_x86_64.qpkg` from [GitHub Releases](https://github.com/jo3rg/sonic-upnp/releases/latest).
2. Open **App Center** in QTS or QuTS hero.
3. Open **Settings** (gear icon) -> **General** and enable **Allow installation of applications without a valid digital signature**.
4. Click **Install Manually** (`+` icon), choose the downloaded `.qpkg` file, and click **Install**.
5. Click **Open** on the Sonic UPnP icon, or visit `http://<qnap-ip>:45538/`.

### Option 2: Install over SSH

```sh
ssh admin@<qnap-ip> 'cat > /tmp/SonicUPnP_0.7.0_x86_64.qpkg' < SonicUPnP_0.7.0_x86_64.qpkg
ssh admin@<qnap-ip> 'sh /tmp/SonicUPnP_0.7.0_x86_64.qpkg; rm -f /tmp/SonicUPnP_0.7.0_x86_64.qpkg'
```

### First steps after install

1. Open `http://<qnap-ip>:45538/` -> **Folders** and verify your music share is listed (common QNAP music paths are auto-detected).
2. Wait for the initial scan to finish in **Overview** (a 5,000-track FLAC library scans in seconds and uses ~37 MB of RAM).
3. Open your UPnP player (for example **WiiM Home** -> **Home Music Share** -> **Sonic UPnP**) and start listening.
4. Set a Web UI PIN under **System** if other people share your LAN.

| Service | Default Port | Endpoint |
|---|---|---|
| UPnP / DLNA MediaServer | `26126` | `http://<qnap-ip>:26126/DeviceDescription.xml` |
| Web UI, REST API & OpenSubsonic | `45538` | `http://<qnap-ip>:45538/` |

Both ports can be changed in **Indexing & display**.

---

## What it does

### Mixes and smart browsing

Sonic UPnP puts instant, playable mixes at the top of your UPnP browse tree alongside full tag-based and folder-based navigation:

| Feature | What you get on your player |
|---|---|
| **Track Mix** | Smart-shuffled playlist across your library (weights unplayed and rarely played tracks higher and spaces out repeated artists). |
| **Album Mix** | Randomly ordered complete albums played back-to-back in disc and track order, without cutting off an album mid-way at the track limit. |
| **Decade Mix** | **`[Random Decade]`** for one-tap surprise mixes, plus every decade in your library (`2020s`, `2010s`, `2000s`, `1990s`, `1980s`, ...). |
| **Filter-aware Mixes** | Mixes work inside filtered branches too, such as `Genre -> Rock -> Mixes -> Decade Mix`. |
| **Dynamic Browsing** | Drill down iteratively across any combination of Artist, Album Artist, Genre, Style, Decade, Year, Rating, Format, Bits, or Frequency, including `[Exclude...]`. |
| **Smart Folders** | Built-in views (`New/Recent/Top/Least Played`, `Never Played`, `Forgotten Gems`, `Recently Added 30/90 Days`, `Hi-Res Audio`) plus custom query-based Smart Folders (for example `genre:Jazz hires plays==0 !album:Live`). |
| **Global UPnP Search** | Searches **Albums, Artists, Composers, Genres, Playlists, and Tracks**, tailored for control points like the WiiM Home global search bar. |
| **Custom Browse Tree** | Drag-and-drop visual editor or plain-text directives (`{_a_to_z_}`, `{_no_track_list_}`, `root`) with configurable A-Z bucket grouping and auto A-Z thresholds. |

<details>
<summary>All supported browse categories and tag features</summary>

- **Categories:** `Album Artist`, `Artist`, `Album`, `Title`, `Composer`, `Conductor`, `Orchestra`, `Soloists`, `Chorus`, `Period`, `Genre`, `Style`, `Decade`, `Year`, `Rating`, `Compilation`, `Contributing Artist`, `Album Artist / Album`, `Album by Release`, `Album by Release (INV)`, `Album by Artist`, `Composer / Work`, `Work`, `Movement`, `Disc Subtitle`, `Encoder`, `Encoded by`, `Encoder Settings`, `Bits`, `Channels`, `Frequency`, `Type`, `Mixes` (`Track Mix`, `Album Mix`, `Decade Mix`), `Dynamic Browsing`, `Smart Folders`, `Playlists` (M3U/M3U8/PLS), `Internet Radio`, `Folders & Filename Browsing`, `Stream As`, `[Details]`.
- **Tag normalization:** Multi-value tags (`;`, `\\`, ` / ` while preserving `AC/DC`), configurable ignored sort articles (`The, A, An, ...`), `combine_similar_artists`, `tpe2_as_orchestra`, custom album/track title templates, custom `database_fields`, tag rename rules, and exclusion rules.
- **QNAP-safe scanning:** Parallel Rayon scanner using pure-Rust `lofty` + zero-copy `DSF`/`DFF` parsing, folder-only `inotify` rescans when files change, and automatic skipping of `.@__thumb`, `@Recycle`, `.AppleDouble`, and `._*`.

</details>

### Audio streaming, DSD, and DSP

- **Direct bit-perfect streaming** with HTTP `Range` support for gapless playback and seeking.
- **Native Rust DoP (DSD-over-PCM)** for both `DSF` and `DFF` files with no FFmpeg required.
- **Per-format & per-device transcoding:** Stream `As Is`, `As Is Single` (bit-perfect stereo, auto-downmix >2ch to WAV), `WAV`, `LPCM`, `MP3`, `FLAC`, or `DoP`.
- **Device profiles:** Per-renderer overrides (`[Transcode:wma=flac]`, `[Transcode:dsf=dop]`, `[MaxFreq:192000]`, `[MaxBits:24]`, `[MaxChannels:2]`, `[ForceToWAVE]`, `[SimpleBrowse]`) including a 1-click **WiiM Ultra** preset.
- **ReplayGain DSP:** Track or Album mode, optional 24-bit output, and separate preamp dB for tagged and untagged tracks.

<details>
<summary>All 22 supported audio formats</summary>

`FLAC`, `DSF`, `DFF`, `MP3`, `M4A / AAC / ALAC`, `WAV`, `AIFF`, `OGG`, `Opus`, `WavPack (.wv)`, `APE`, `WMA`, `TAK`, `SHN`, `AC3`, `E-AC3`, `TTA`, `Speex (.spx)`, `Wave64 (.w64)`, `MKA`, `DTS`, `MLP` (with `ffprobe` + path fallback for non-standard containers).

</details>

### Music apps (OpenSubsonic)

OpenSubsonic support is off by default. Enable it under **Integrations -> Music apps**, then add a **Subsonic** server in **Symfonium**, **Feishin**, **Amperfy**, or **Substreamer**:

- **Server URL:** `http://<qnap-ip>:45538`
- **Credentials:** Username and generated password shown on the Integrations page (apps that use API-key sign-in can paste the password as the key).

Key details:
- The generated password opens only `/rest` and cannot change server settings. Use a VPN when connecting from outside your home network.
- Apps receive original files unless they request a bitrate cap or format conversion. If QTS's FFmpeg lacks a decoder (for example AAC, AC3, or DTS), Sonic UPnP falls back to sending the original file rather than failing.
- Plays reported by apps update play counts, scrobble, and fire webhooks just like UPnP plays.
- Playlists created in apps are stored in Sonic UPnP's data directory (never modifying your music share) and also appear on UPnP players.

### Monitoring, health, scrobbling, and automation

- **Now playing:** Live view of active streams showing client IP/User-Agent, track, source vs. output format, direct / DoP / transcoded mode, ReplayGain, elapsed time, and bytes sent.
- **Library health:** Read-only audit flagging missing cover art, missing year or genre, inconsistent album artists, split albums, and likely duplicates.
- **Scrobbling:** ListenBrainz and Last.fm with a persistent retry queue. A UPnP track counts as listened only after half its length (at most 4 minutes) has elapsed **and** at least that much audio was delivered, preventing skips and gapless preloads from scrobbling.
- **Webhooks & API keys:** JSON `POST` webhooks for `playback.started`, `playback.listened`, `scan.completed`, and `scan.failed` (for Home Assistant or custom scripts), plus bearer API keys under **System -> API keys**.
- **Internet radio & multi-instance:** Manual streams (`<url>|<name>`), TuneIn OPML presets, RadioBrowser top stations, and optional extra UPnP instances with independent folders and browse trees.

<details>
<summary>Webhook payload and REST API examples</summary>

Webhook `POST` body:

```json
{
  "event": "playback.started",
  "timestamp": "2026-12-30T13:00:00+00:00",
  "server": { "name": "Sonic UPnP", "version": "0.7.0" },
  "data": {
    "client_ip": "192.0.2.50",
    "user_agent": "WiiM-Home/3.0",
    "started_at": 1798635600,
    "track": { "title": "So What", "artist": "Miles Davis", "album": "Kind of Blue" }
  }
}
```

Trigger a rescan or inspect active streams with an API key (effective once a PIN is set):

```sh
curl -X POST -H "Authorization: Bearer sa_..." http://<qnap-ip>:45538/api/rescan
curl -H "Authorization: Bearer sa_..." http://<qnap-ip>:45538/api/streams
```

</details>

---

## Web UI screenshots

<table>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/browse-tree.png" alt="Visual Browse Tree editor" />
      <p align="center"><strong>Browse Tree editor</strong> — drag-and-drop hierarchy with Mixes and Dynamic Browsing</p>
    </td>
    <td width="50%">
      <img src="docs/screenshots/audio-dsp.png" alt="Audio and DSP settings" />
      <p align="center"><strong>Audio &amp; DSP</strong> — per-format streaming modes, DoP, ReplayGain, and output caps</p>
    </td>
  </tr>
  <tr>
    <td colspan="2" align="center">
      <img src="docs/screenshots/integrations.png" alt="Integrations settings" width="760" />
      <p align="center"><strong>Integrations</strong> — OpenSubsonic music apps, ListenBrainz, Last.fm, and webhooks</p>
    </td>
  </tr>
</table>

---

## How it works

One process serves all three front ends from the same lock-free in-memory snapshot:

```mermaid
flowchart LR
  Files["Music Share\n(FLAC, DSF/DFF, MP3, ...)"] -->|Rayon + lofty + inotify| Scanner["Parallel Scanner"]
  Scanner -->|Incremental cache| DB[("redb\nlibrary.redb")]
  Scanner -->|Atomic swap| Index["ArcSwap&lt;LibraryIndex&gt;\n(Lock-free RAM index)"]

  Index --> UPnP["UPnP / DLNA :26126\n(WiiM, Naim, Linn, ...)"]
  Index --> Subsonic["OpenSubsonic :45538/rest\n(Symfonium, Feishin, ...)"]
  Index --> WebUI["Web UI &amp; REST :45538\n(Config, Health, Live Streams)"]

  UPnP --> Stream["Shared Audio Delivery\n(Range / Native DoP / FFmpeg)"]
  Subsonic --> Stream
  Stream --> Tracker["Playback Tracker"]
  Tracker --> Outbound["ListenBrainz · Last.fm · Webhooks"]
```

For design rationale and Architecture Decision Records, see [ARCHITECTURE.md](ARCHITECTURE.md) and [DESIGN.md](DESIGN.md).

---

## Build from source

**Prerequisites:** Rust toolchain with the `x86_64-unknown-linux-musl` target (`rustup target add x86_64-unknown-linux-musl`) and Python 3.

```sh
cargo test
cargo build --release --target x86_64-unknown-linux-musl
python3 qpkg/build_qpkg.py
```

The QNAP package is written to `dist/SonicUPnP_<version>_x86_64.qpkg`.

---

## License

GNU Affero General Public License v3.0 (`AGPL-3.0-only`). See [LICENSE](LICENSE).

# Sonic UPnP Web UI Design Contract

## 1. Mode, Job, and Invariants
- **User & Use Scene:** QNAP NAS owner managing a large local FLAC/DSD music library from a desktop or tablet browser on their home LAN (offline, no internet required).
- **Primary Task:** Confirm the UPnP server is running and indexed, trigger incremental/full rescans, manage watched music/playlist folders, customize the UPnP Browse Tree (including A–Z and track-listing toggles), and tune indexing/display rules.
- **Mode:** **Operate** (local appliance controller).
- **Scope:** QNAP appliance interface with calm forms, native dialogs instead of raw alerts, and unambiguous scan states.
- **Invariants:**
  - 100% offline self-contained (zero external CDN fonts, scripts, or icons).
  - Real measured state only (no fabricated progress bars or fake metrics; clearly separate idle, scanning, saving, and error states).
  - Browse tree serialization (`\`, `{_a_to_z_}`, `{_no_track_list_}`) preserved between visual editor and raw text mode.
  - Native `<dialog>` confirmations for destructive/costly actions (Full Rescan, Reset Browse Tree to Defaults, Clear Control Points).
  - Keyboard accessible, responsive down to 390px, tabular numerals for counts/ports/timings.

## 2. Layout Direction
- **Chosen:** Compact top appliance bar (server identity, live state badge, UPnP/Web ports, primary **Rescan** action) + horizontal destination tabs (**Overview**, **Browse tree**, **Folders**, **Audio & DSP**, **Indexing & display**, **Internet radio**, **Rules & control points**, **Library health**, **Integrations**, **System**) over a single structured work region.
- **Tradeoff:** Chose top tabs over a permanent sidebar to maximize horizontal space for deep browse-tree hierarchies and wide folder paths on both laptops and QTS iframe windows (`1178×600`).

## 3. Design Tokens
- **Theme:** Light daytime utility console (matches QTS desktop / browser use).
  - `--bg`: `#f5f5f2` (warm neutral canvas)
  - `--surface`: `#ffffff`
  - `--surface-subtle`: `#eeede8`
  - `--border`: `#d8d6ce`
  - `--text`: `#1a1c1e`
  - `--text-muted`: `#5b6068`
  - `--accent`: `#1d4ed8` (action blue, high contrast)
  - `--ok`: `#15803d`, `--warn`: `#b45309`, `--danger`: `#b91c1c`
- **Typography:** System UI sans (`system-ui, -apple-system, sans-serif`) for UI copy, system monospace (`ui-monospace, SFMono-Regular, monospace`) for file paths, raw browse tree, ports, and UDN; `font-variant-numeric: tabular-nums` on all counters and metrics.
- **Controls (1–10):** Expression `3`, Density `7`, Motion `2`.

## 4. Product-Specific Distinguishing Choice
- **Dual-Mode Synchronized Browse Tree Editor with Live Preview:** Users can edit their UPnP Browse Tree either visually (tree rows with inline category picker, `A–Z` and `Track list` switches, insert before/into/after, move up/down, delete) or in plain text (`{_a_to_z_}`, `{_no_track_list_}`), and immediately see the effective UPnP container hierarchy without guessing syntax.

- **Now playing states what the server knows.** It reports delivery ("Fully sent to client"), never "playing" or "paused", because DLNA does not expose the player state. A failed refresh keeps the last rows and marks them as old.
- **Saved credentials are shown only as "Saved".** Empty fields keep the stored value; removing one is a separate, confirmed action. The music app password is the exception: it has to be typed into every app, so it can be shown, but only in a PIN session and never by default.

## 5. Verification Plan
- Run `awesome-webdesign-skill/scripts/audit_ui.py` against embedded `index.html`, `app.css`, and `app.js`.
- Run automated Rust integration tests exercising all `/api/*` endpoints, UPnP SOAP `Browse`/`Search`, HTTP `Range` audio streaming, and album art caching against real generated FLAC/MP3/DSF test fixtures.

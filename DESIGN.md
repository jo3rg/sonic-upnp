# Sonic UPnP Web UI Design Contract

> **Purpose:** Define the interaction model, visual tokens, and behavioral invariants of the embedded Sonic UPnP Web UI so future UI changes stay consistent, honest, and fast on QNAP NAS devices.
> **Audience:** Contributors modifying `web/index.html`, `web/app.css`, `web/app.js`, or `src/web/`.
> **Related:** [README.md](README.md) · [ARCHITECTURE.md](ARCHITECTURE.md)

---

## 1. User, scene, and non-negotiable invariants

- **Primary user:** A QNAP NAS owner managing a local hi-fi music library from a desktop or tablet browser on their home LAN, either directly (`http://<qnap-ip>:45538/`) or embedded inside a QTS App Center iframe (`1178×680`).
- **Mode:** **Operate** — a calm, high-clarity local appliance console rather than a marketing app.
- **Core jobs:** Verify server health and active streams, run incremental or full rescans, manage watched folders, edit the UPnP Browse Tree, configure per-format DSP/transcoding, and connect music apps or scrobbling.

### Invariants

1. **100% offline self-contained:** Zero external CDN fonts, scripts, stylesheets, or icon packs. All assets are embedded into the static binary at compile time.
2. **Real measured state only:** Never render synthetic progress bars or guessed player states. Separate `Idle`, `Scanning`, `Saving`, and `Error` states explicitly.
3. **Honest Now Playing semantics:** DLNA does not report pause or stop back to a media server. The UI reports what the server actually knows (for example `Streaming` or `Fully sent to client`) and marks stale rows if a poll fails.
4. **Lossless dual-mode Browse Tree:** Switching between the visual drag-and-drop editor and plain text (`\`, `{_a_to_z_}`, `{_no_track_list_}`) preserves every node and directive without silent rewrites.
5. **Safe destructive actions:** Full Rescan, Reset Browse Tree to Defaults, Clear Control Points, and credential removals require native `<dialog>` confirmation (never `window.alert` or `window.confirm`).
6. **Secret hygiene:** Stored tokens and API keys are never echoed back to the browser; fields show `Saved` and leaving them blank preserves the existing secret. The OpenSubsonic password is the sole exception because users must enter it into mobile apps, and it is revealed only inside an authenticated session when explicitly requested.
7. **Responsive and keyboard accessible:** Usable down to `390px` width, with full keyboard navigation and `tabular-nums` on all counters, ports, bitrates, and timings.

---

## 2. Layout architecture

```text
┌──────────────────────────────────────────────────────────────────────────────┐
│ Sonic UPnP  [Running]  v0.7.0 · UPnP :26126 · Web :45538   [Rescan] [Full]   │
├──────────────────────────────────────────────────────────────────────────────┤
│ Overview │ Browse tree │ Folders │ Audio & DSP │ Indexing │ Radio │ Rules … │
├──────────────────────────────────────────────────────────────────────────────┤
│                                                                              │
│                      Single structured work region                           │
│           (cards, tables, and forms aligned to a 12-column grid)             │
│                                                                              │
└──────────────────────────────────────────────────────────────────────────────┘
```

- **Why top tabs instead of a permanent sidebar:** Deep browse-tree hierarchies, long QNAP share paths (`/share/CE_CACHEDEV1_DATA/Multimedia/Music`), and multi-column stream tables need full horizontal width, especially inside QTS's `1178×680` iframe window.
- **Destination tabs (10):** `Overview`, `Browse tree`, `Folders`, `Audio & DSP`, `Indexing & display`, `Internet radio`, `Rules & control points`, `Library health`, `Integrations`, `System`.

---

## 3. Visual design tokens

The console uses a light, daytime utility palette designed for legibility next to QTS desktop windows:

| Token | Value | Role |
|---|---|---|
| `--bg` | `#f5f5f2` | Warm neutral page canvas |
| `--surface` | `#ffffff` | Primary cards, tables, and inputs |
| `--surface-subtle` | `#eeede8` | Secondary panels, nested browse rows, hover fills |
| `--border` | `#d8d6ce` | Hairline card and input borders |
| `--text` | `#1a1c1e` | Primary copy and headings |
| `--text-muted` | `#5b6068` | Secondary labels, helper text, timestamps |
| `--accent` | `#1d4ed8` | Primary actions, active focus rings |
| `--ok` | `#15803d` | Running status, healthy checks |
| `--warn` | `#b45309` | Non-blocking warnings, stale refresh notices |
| `--danger` | `#b91c1c` | Destructive confirmations, scan errors |

- **Typography:** System UI sans (`system-ui, -apple-system, sans-serif`) for interface copy; system monospace (`ui-monospace, SFMono-Regular, monospace`) for file paths, raw browse tree text, ports, and UDNs; `font-variant-numeric: tabular-nums` on every metric and counter.
- **Tuning (1–10 scale):** Expression `3`, Density `7`, Motion `2` (subtle state transitions only; no decorative animations).

---

## 4. Signature interaction: dual-mode Browse Tree editor

Most UPnP servers force users to hand-edit cryptic text files or lock them into a rigid hierarchy. Sonic UPnP provides a synchronized two-way editor:

- **Visual mode:** Drag rows to reorder or drop onto the right half of a row to nest; toggle `A-Z` and `Track list` inline; pick any built-in category (including `Mixes`, `Track Mix`, `Album Mix`, `Decade Mix`, `Decade`), custom database field, or `root` subtree from a dropdown.
- **Plain-text mode:** Edit the exact `browse_tree.txt` format (`\` for nesting, `{_a_to_z_}`, `{_no_track_list_}`) for quick copy/paste or backup sharing.

<p align="center">
  <img src="docs/screenshots/browse-tree.png" alt="Dual-mode Browse Tree editor" width="840" />
</p>

---

## 5. Verification checklist

Before shipping any Web UI or REST API change:

1. **Automated backend & API tests:** Run `cargo test` to verify all `/api/*` endpoints, secret redaction (`secrets_are_never_returned_and_survive_config_saves`), PIN/API-key auth, browse-tree round-tripping, UPnP SOAP `Browse`/`Search`, and OpenSubsonic endpoints.
2. **Offline check:** Confirm `web/index.html`, `web/app.css`, and `web/app.js` contain zero external `http://` or `https://` asset URLs.
3. **Viewport check:** Verify layout at both desktop (`1360×900`), QTS iframe (`1178×680`), and narrow mobile (`390px`) widths with zero horizontal overflow on primary forms.
4. **Live NAS smoke check:** Confirm real stats, scan transitions, and Now Playing delivery states render accurately against an active library.

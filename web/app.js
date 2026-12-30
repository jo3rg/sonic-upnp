(() => {
  "use strict";

  const ALL_FORMATS = [
    "flac", "dsf", "dff", "mp3", "m4a", "wav", "aiff", "ogg", "opus", "wv", "ape",
    "wma", "tak", "shn", "ac3", "eac3", "tta", "spx", "w64", "mka", "dts", "mlp"
  ];
  const STREAM_MODES = [
    ["as_is", "as is (direct)"],
    ["as_is_single", "as is single"],
    ["wav", "as WAV"],
    ["lpcm", "as LPCM"],
    ["mp3", "as MP3"],
    ["flac", "as FLAC"],
    ["dop", "as DoP (DSD over PCM)"],
  ];

  let gConfig = null;
  let gBrowseNodes = [];
  let gBrowseOptions = [];
  let gBrowseMode = "visual";
  let gFsTarget = "media";
  let gFsCurrentPath = "/share";
  let gConfirmAction = null;
  let gPollTimer = null;

  const $ = (id) => document.getElementById(id);

  function showBanner(msg, kind = "ok") {
    const el = $("banner");
    el.textContent = msg;
    el.className = "banner " + kind;
    el.classList.remove("hidden");
  }

  function clearBanner() {
    $("banner").classList.add("hidden");
  }

  function formatBytes(bytes) {
    if (!bytes) return "0 B";
    const units = ["B", "KB", "MB", "GB", "TB"];
    let i = 0;
    let v = bytes;
    while (v >= 1024 && i < units.length - 1) {
      v /= 1024;
      i++;
    }
    return `${v.toFixed(i === 0 ? 0 : 1)} ${units[i]}`;
  }

  async function api(url, opts = {}) {
    const res = await fetch(url, opts);
    if (res.status === 401) {
      $("pin-gate").classList.remove("hidden");
      $("pin-login-input").focus();
      throw new Error("PIN authentication required");
    }
    const text = await res.text();
    let data = {};
    try { data = text ? JSON.parse(text) : {}; } catch (_) {}
    if (!res.ok) {
      throw new Error(data.error || `Request failed (${res.status})`);
    }
    return data;
  }

  function openConfirm(title, body, onConfirm) {
    $("confirm-title").textContent = title;
    $("confirm-body").textContent = body;
    gConfirmAction = onConfirm;
    $("confirm-dialog").showModal();
  }

  // Tabs
  document.querySelectorAll(".tab").forEach((btn) => {
    btn.addEventListener("click", () => {
      document.querySelectorAll(".tab").forEach((b) => b.classList.remove("active"));
      btn.classList.add("active");
      const target = btn.dataset.tab;
      document.querySelectorAll(".panel").forEach((p) => p.classList.add("hidden"));
      $("tab-" + target).classList.remove("hidden");
      if (target === "system") {
        loadErrors();
        loadImages();
        loadKeys();
      } else if (target === "health") {
        loadHealth();
      } else if (target === "integrations") {
        loadIntegrations();
        loadApps();
      } else if (target === "overview") {
        refreshStreams();
      }
    });
  });

  function el(tag, props = {}, ...children) {
    const node = Object.assign(document.createElement(tag), props);
    node.append(...children);
    return node;
  }

  function formatTime(ms) {
    const s = Math.floor(ms / 1000);
    const pad = (n) => String(n).padStart(2, "0");
    return s >= 3600
      ? `${Math.floor(s / 3600)}:${pad(Math.floor(s / 60) % 60)}:${pad(s % 60)}`
      : `${Math.floor(s / 60)}:${pad(s % 60)}`;
  }

  const postJson = (url, body) => api(url, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });

  // Now playing
  const STREAM_STATES = {
    streaming: "Streaming",
    sent: "Fully sent to client",
    closed: "Client disconnected",
    preloading: "Preloading next track",
  };

  function describeAudio(f) {
    const parts = [f.codec];
    if (f.bits) parts.push(`${f.bits}-bit`);
    if (f.sample_rate >= 1000000) parts.push(`${(f.sample_rate / 1000000).toFixed(1)} MHz`);
    else if (f.sample_rate) parts.push(`${f.sample_rate / 1000} kHz`);
    if (f.channels) parts.push(`${f.channels} ch`);
    return parts.join(" · ");
  }

  function describeProcessing(f) {
    if (f.processing === "direct") return "Direct, unmodified file";
    if (f.processing === "dop") return `DSD over PCM → ${describeAudio(f.output)}`;
    const gain = f.gain_db == null ? "" : `, gain ${f.gain_db > 0 ? "+" : ""}${f.gain_db.toFixed(1)} dB`;
    return `Transcoded → ${describeAudio(f.output)}${gain}`;
  }

  async function refreshStreams() {
    if ($("tab-overview").classList.contains("hidden")) return;
    try {
      const { sessions } = await api("/api/streams");
      const rows = sessions.map((s) => {
        const sub = (text) => el("span", { className: "cell-sub", textContent: text });
        const sent = s.total_bytes
          ? `${formatBytes(s.bytes_sent)} of ${formatBytes(s.total_bytes)}`
          : formatBytes(s.bytes_sent);
        const preloading = s.state === "preloading";
        return el("tr", {},
          el("td", {}, el("span", { className: "mono", textContent: s.client_ip }), sub(s.user_agent || "(no User-Agent)")),
          el("td", {}, s.track.title, sub(`${s.track.artist} – ${s.track.album}`)),
          el("td", {}, describeAudio(s.format.source), sub(describeProcessing(s.format))),
          el("td", {}, STREAM_STATES[s.state] || s.state, ...(s.listened ? [sub("Counted as listened")] : [])),
          el("td", { className: "num", textContent: preloading ? "—" : `${formatTime(Math.min(s.elapsed_ms, s.track.duration_ms || s.elapsed_ms))} / ${formatTime(s.track.duration_ms)}` }),
          el("td", { className: "num", textContent: sent }));
      });
      if (!rows.length) {
        rows.push(el("tr", {}, el("td", { colSpan: 6, className: "muted", textContent: "Nothing is playing. Tracks appear here when a client starts streaming." })));
      }
      $("np-tbody").replaceChildren(...rows);
      $("np-observed").textContent = `Updated ${new Date().toLocaleTimeString()}`;
      $("np-observed").classList.remove("text-err");
    } catch (_) {
      $("np-observed").textContent = "Could not refresh. Showing the last known state.";
      $("np-observed").classList.add("text-err");
    }
  }

  // Library health
  const HEALTH_LABELS = {
    missing_art: ["Missing cover art", "Albums with tracks that have no embedded or folder image"],
    album_artist_mismatch: ["Inconsistent album artist", "One album in one folder, but tagged with different album artists"],
    split_album: ["Split albums", "Same album spelled differently, so it shows up more than once"],
    missing_year: ["Missing year", "Albums with tracks that have no year tag"],
    missing_genre: ["Missing genre", "Albums with tracks that have no genre tag"],
    duplicate_track: ["Possible duplicates", "Same artist, album, title and length in more than one file"],
  };

  async function loadHealth() {
    const btn = $("btn-health-refresh");
    if (btn.disabled) return;
    btn.disabled = true;
    $("health-summary").textContent = "Checking the library…";
    try {
      const { report, unreadable_files: unreadable, generated_at: at } = await api("/api/health");
      const findings = report.categories.reduce((n, c) => n + c.count, 0);
      const files = unreadable ? ` ${unreadable} unreadable files are listed under System → Indexing errors.` : "";
      $("health-summary").textContent = report.tracks === 0
        ? "No tracks are indexed yet. Add a music folder first."
        : `${findings.toLocaleString()} findings in ${report.albums.toLocaleString()} albums and ${report.tracks.toLocaleString()} tracks, checked ${new Date(at).toLocaleTimeString()}.${files}`;
      $("health-list").replaceChildren(...report.categories.map((c) => {
        const [title, help] = HEALTH_LABELS[c.id] || [c.id, ""];
        const head = el("summary", {},
          el("strong", { textContent: `${title}: ` }),
          el("span", { className: "num", textContent: c.count ? c.count.toLocaleString() : "none" }),
          el("span", { className: "cell-sub", textContent: help }));
        const items = c.items.map((i) => el("li", {},
          i.title, el("span", { className: "cell-sub", textContent: i.detail }),
          ...i.paths.map((p) => el("code", { textContent: p }))));
        if (c.count > c.items.length) {
          items.push(el("li", { className: "muted", textContent: `Showing the first ${c.items.length} of ${c.count.toLocaleString()}.` }));
        }
        if (!items.length) items.push(el("li", { className: "muted", textContent: "Nothing found." }));
        return el("details", {}, head, el("ul", {}, ...items));
      }));
    } catch (e) {
      $("health-summary").textContent = `The check failed: ${e.message}`;
    } finally {
      btn.disabled = false;
    }
  }

  $("btn-health-refresh").addEventListener("click", loadHealth);

  // Integrations
  let gWebhooks = [];
  let gWebhookEvents = [];
  const WEBHOOK_EVENT_LABELS = {
    "playback.started": "Playback started",
    "playback.listened": "Track listened",
    "scan.completed": "Scan completed",
    "scan.failed": "Scan failed",
  };

  function showResult(node, result) {
    node.textContent = result ? `${result.message} (${new Date(result.at).toLocaleString()})` : "";
    node.className = "small " + (result ? (result.ok ? "text-ok" : "text-err") : "");
  }

  function renderScrobblers(data) {
    const waiting = (n) => (n ? ` · ${n} waiting to be sent` : "");
    const lb = data.listenbrainz;
    $("lb-enabled").checked = lb.enabled;
    $("lb-url").value = lb.url;
    $("lb-token").value = "";
    $("lb-token").placeholder = lb.token_set ? "Saved" : "";
    $("lb-clear").disabled = !lb.token_set;
    $("lb-state").textContent = (lb.token_set ? "Token saved" : "No token") + waiting(lb.queued);
    showResult($("lb-result"), lb.last_result);

    const fm = data.lastfm;
    $("lfm-enabled").checked = fm.enabled;
    $("lfm-key").value = "";
    $("lfm-secret").value = "";
    $("lfm-key").placeholder = $("lfm-secret").placeholder = fm.credentials_set ? "Saved" : "";
    $("lfm-connect").disabled = !fm.credentials_set;
    $("lfm-connect").textContent = fm.username != null ? "Reconnect account" : "Connect account";
    $("lfm-state").textContent = (fm.username != null ? `Connected as ${fm.username}` : "Not connected") + waiting(fm.queued);
    showResult($("lfm-result"), fm.last_result);
  }

  async function loadIntegrations() {
    try {
      const data = await api("/api/integrations");
      renderScrobblers(data);
      gWebhookEvents = data.webhook_events;
      gWebhooks = data.webhooks;
      renderWebhooks();
    } catch (e) {
      showBanner(`Could not load integrations: ${e.message}`, "err");
    }
  }

  $("lb-form").addEventListener("submit", async (ev) => {
    ev.preventDefault();
    const body = { listenbrainz_enabled: $("lb-enabled").checked, listenbrainz_url: $("lb-url").value };
    const token = $("lb-token").value.trim();
    if (token) body.listenbrainz_token = token;
    try {
      const data = await postJson("/api/integrations", body);
      renderScrobblers(data);
      if (!data.listenbrainz.token_set) {
        showBanner("ListenBrainz settings saved. Enter a user token to submit listens.", "ok");
        return;
      }
      const who = await api("/api/integrations/listenbrainz/verify", { method: "POST" });
      showBanner(`ListenBrainz settings saved. The token belongs to ${who.username}.`, "ok");
    } catch (e) {
      showBanner(`ListenBrainz: ${e.message}`, "err");
    }
  });

  $("lb-clear").addEventListener("click", () => {
    openConfirm("Remove ListenBrainz token?", "Listens are no longer submitted until you enter a token again.", async () => {
      renderScrobblers(await postJson("/api/integrations", { listenbrainz_token: "", listenbrainz_enabled: false }));
      showBanner("ListenBrainz token removed.", "ok");
    });
  });

  $("lfm-form").addEventListener("submit", async (ev) => {
    ev.preventDefault();
    const body = { lastfm_enabled: $("lfm-enabled").checked };
    const key = $("lfm-key").value.trim();
    const secret = $("lfm-secret").value.trim();
    if (!!key !== !!secret) {
      showBanner("Last.fm: enter both the API key and the shared secret.", "err");
      return;
    }
    if (key) Object.assign(body, { lastfm_api_key: key, lastfm_shared_secret: secret });
    try {
      const data = await postJson("/api/integrations", body);
      renderScrobblers(data);
      showBanner(data.lastfm.username != null
        ? "Last.fm settings saved."
        : "Last.fm settings saved. Connect your account to submit listens.", "ok");
    } catch (e) {
      showBanner(`Last.fm: ${e.message}`, "err");
    }
  });

  $("lfm-connect").addEventListener("click", async () => {
    try {
      const { auth_url: url } = await api("/api/integrations/lastfm/start", { method: "POST" });
      $("lfm-auth-link").href = url;
      $("lfm-auth").classList.remove("hidden");
      $("lfm-auth-link").focus();
    } catch (e) {
      showBanner(e.message, "err");
    }
  });

  $("lfm-finish").addEventListener("click", async () => {
    try {
      const data = await api("/api/integrations/lastfm/finish", { method: "POST" });
      renderScrobblers(data);
      $("lfm-auth").classList.add("hidden");
      showBanner(`Last.fm account ${data.lastfm.username} connected.`, "ok");
    } catch (e) {
      showBanner(`${e.message}. Approve access on Last.fm first, then finish connecting.`, "err");
    }
  });

  function renderWebhooks() {
    const checkbox = (label, checked, onChange) => {
      const cb = el("input", { type: "checkbox", checked });
      cb.addEventListener("change", () => onChange(cb.checked));
      return el("label", { className: "check" }, cb, label);
    };
    const field = (label, value, placeholder, onInput) => {
      const input = el("input", { type: "text", value, placeholder, spellcheck: false });
      input.addEventListener("input", () => onInput(input.value));
      return el("label", { className: "field" }, el("span", { textContent: label }), input);
    };
    const nodes = gWebhooks.map((hook, idx) => {
      const result = el("span", { role: "status" });
      showResult(result, hook.last_delivery);
      if (hook.last_delivery) result.textContent = `Last delivery: ${result.textContent}`;
      const test = el("button", { type: "button", className: "btn btn-secondary btn-sm", textContent: "Send test" });
      test.addEventListener("click", async () => {
        test.disabled = true;
        result.className = "small muted";
        result.textContent = "Sending test…";
        try {
          const r = await postJson("/api/integrations/webhooks/test", { url: hook.url });
          result.className = "small text-ok";
          result.textContent = `Test delivered: ${r.message}`;
        } catch (e) {
          result.className = "small text-err";
          result.textContent = `Test failed: ${e.message}`;
        } finally {
          test.disabled = false;
        }
      });
      const remove = el("button", { type: "button", className: "btn btn-quiet btn-sm", textContent: "Remove" });
      remove.addEventListener("click", () => {
        gWebhooks.splice(idx, 1);
        renderWebhooks();
        showBanner("Webhook removed from the list. Save webhooks to apply.", "ok");
      });
      return el("div", { className: "webhook" },
        el("div", { className: "webhook-fields" },
          field("Name", hook.name, "Home Assistant", (v) => { hook.name = v; }),
          field("URL", hook.url, "http://homeassistant.local:8123/api/webhook/…", (v) => { hook.url = v; })),
        el("div", { className: "webhook-options" },
          checkbox("Enabled", hook.enabled, (v) => { hook.enabled = v; }),
          ...gWebhookEvents.map((name) => checkbox(WEBHOOK_EVENT_LABELS[name] || name, hook.events.includes(name), (on) => {
            hook.events = on ? [...hook.events, name] : hook.events.filter((x) => x !== name);
          }))),
        el("div", { className: "webhook-options" }, test, remove, result));
    });
    if (!nodes.length) nodes.push(el("p", { className: "muted small", textContent: "No webhooks configured." }));
    $("wh-list").replaceChildren(...nodes);
  }

  $("wh-add").addEventListener("click", () => {
    gWebhooks.push({ name: "", url: "", enabled: true, events: ["playback.started"] });
    renderWebhooks();
    $("wh-list").lastElementChild.querySelector("input").focus();
  });

  $("wh-save").addEventListener("click", async () => {
    try {
      const webhooks = gWebhooks.map(({ name, url, enabled, events }) => ({ name, url, enabled, events }));
      const data = await postJson("/api/integrations", { webhooks });
      gWebhooks = data.webhooks;
      renderWebhooks();
      showBanner("Webhooks saved.", "ok");
    } catch (e) {
      showBanner(e.message, "err");
    }
  });

  // Music apps
  function renderApps(data) {
    $("app-state").textContent = data.enabled ? "On" : "Off";
    $("app-login").classList.toggle("hidden", !data.enabled);
    $("app-new").classList.toggle("hidden", !data.enabled);
    $("app-url").value = location.origin;
    $("app-user").value = data.username;
    $("app-password").value = data.password;
    const toggle = $("app-toggle");
    toggle.disabled = false;
    toggle.textContent = data.enabled ? "Turn off" : "Turn on";
    toggle.className = data.enabled ? "btn btn-secondary" : "btn btn-primary";
    toggle.dataset.enabled = data.enabled;
  }

  function showAppPassword(visible) {
    $("app-password").type = visible ? "text" : "password";
    $("app-show").textContent = visible ? "Hide password" : "Show password";
  }

  async function loadApps() {
    showAppPassword(false);
    try {
      renderApps(await api("/api/subsonic"));
    } catch (e) {
      $("app-state").textContent = `Could not load: ${e.message}`;
    }
  }

  async function saveApps(change, message) {
    try {
      renderApps(await postJson("/api/subsonic", change));
      showBanner(message, "ok");
    } catch (e) {
      showBanner(e.message, "err");
    }
  }

  $("app-show").addEventListener("click", () => showAppPassword($("app-password").type === "password"));

  $("app-toggle").addEventListener("click", () => {
    if ($("app-toggle").dataset.enabled !== "true") {
      saveApps({ enabled: true }, "Music apps can connect now.");
      return;
    }
    openConfirm("Turn off access for music apps?", "Connected apps stop working until you turn it on again. The password is kept.",
      () => saveApps({ enabled: false }, "Music apps can no longer connect."));
  });

  $("app-new").addEventListener("click", () => openConfirm(
    "Create a new password?",
    "The current password stops working immediately. Every app has to be signed in again with the new one.",
    () => saveApps({ new_password: true }, "New password created.")));

  // API keys
  function renderKeys(data) {
    $("keys-pin-note").classList.toggle("hidden", data.pin_enabled);
    const items = data.keys.map((k) => {
      const revoke = el("button", { type: "button", className: "btn btn-quiet btn-sm", textContent: "Revoke" });
      revoke.addEventListener("click", () => openConfirm(
        `Revoke API key “${k.name}”?`,
        "Scripts using this key lose access immediately. This cannot be undone.",
        async () => {
          renderKeys(await api("/api/keys/" + encodeURIComponent(k.id), { method: "DELETE" }));
          $("key-created").classList.add("hidden");
          showBanner(`API key “${k.name}” revoked.`, "ok");
        }));
      return el("li", { className: "folder-item" },
        el("span", {}, k.name, el("span", { className: "cell-sub", textContent: `${k.prefix}… · created ${new Date(k.created_at).toLocaleDateString()}` })),
        revoke);
    });
    if (!items.length) items.push(el("li", { className: "muted small", textContent: "No API keys." }));
    $("keys-list").replaceChildren(...items);
  }

  async function loadKeys() {
    $("key-created").classList.add("hidden");
    $("key-value").textContent = "";
    try { renderKeys(await api("/api/keys")); } catch (e) { showBanner(`Could not load API keys: ${e.message}`, "err"); }
  }

  $("key-form").addEventListener("submit", async (ev) => {
    ev.preventDefault();
    try {
      const data = await postJson("/api/keys", { name: $("key-name").value });
      renderKeys(data);
      $("key-name").value = "";
      $("key-value").textContent = data.key;
      $("key-created").classList.remove("hidden");
    } catch (e) {
      showBanner(e.message, "err");
    }
  });

  // Live Status Polling (never overwrites forms or clears banners)
  async function refreshStatus() {
    try {
      const s = await api("/api/status");
      $("hdr-name").textContent = s.friendly_name;
      $("hdr-meta").textContent = `v${s.version} · UPnP :${s.upnp_port} · Web :${s.web_port}`;

      const badge = $("hdr-badge");
      if (s.scan.scanning) {
        badge.textContent = `Scanning (${s.scan.files_scanned + s.scan.files_cached}/${s.scan.files_discovered})`;
        badge.className = "badge badge-busy";
      } else if (s.scan.last_error) {
        badge.textContent = "Scan error";
        badge.className = "badge badge-err";
      } else {
        badge.textContent = "Running";
        badge.className = "badge badge-idle";
      }

      $("btn-rescan").disabled = s.scan.scanning;
      $("btn-rescan-full").disabled = s.scan.scanning;

      $("st-tracks").textContent = s.stats.tracks.toLocaleString();
      $("st-albums").textContent = s.stats.albums.toLocaleString();
      $("st-artists").textContent = s.stats.album_artists.toLocaleString();
      $("st-flac").textContent = s.stats.flac_tracks.toLocaleString();
      $("st-dsd").textContent = s.stats.dsd_tracks.toLocaleString();
      $("st-art").textContent = s.stats.artwork_count.toLocaleString();
      $("st-size").textContent = formatBytes(s.stats.total_bytes);
      $("st-scan-ms").textContent = s.scan.last_scan_duration_ms != null
        ? `${(s.scan.last_scan_duration_ms / 1000).toFixed(2)}s`
        : "—";

      $("st-observed").textContent = `Updated ${new Date().toLocaleTimeString()}`;
      $("st-desc-url").textContent = s.device_description_url;
      $("st-udn").textContent = s.udn;
      $("st-update-id").textContent = String(s.stats.system_update_id);
      $("st-ffmpeg").textContent = s.ffmpeg_detected
        ? `Available (${s.ffmpeg_detected})`
        : "Not detected (direct & native DoP streaming active)";
      $("st-scan-detail").textContent = s.scan.scanning
        ? `Scanning (${s.scan.mode}): ${s.scan.files_scanned} parsed, ${s.scan.files_cached} cached of ${s.scan.files_discovered}`
        : s.scan.last_scan_finished_at
          ? `Idle — last ${s.scan.mode || "incremental"} scan finished at ${new Date(s.scan.last_scan_finished_at).toLocaleString()}`
          : "Idle";
      $("st-err-count").textContent = String(s.indexing_error_count);
      $("st-radio-count").textContent = `${s.radio_browser_count} RadioBrowser, ${s.tunein_count || 0} TuneIn`;

      // Formats table
      const fmtEntries = Object.entries(s.stats.format_counts || {}).sort((a, b) => b[1] - a[1]);
      const fmtBody = $("fmt-tbody");
      fmtBody.innerHTML = "";
      if (fmtEntries.length === 0) {
        const tr = document.createElement("tr");
        tr.innerHTML = `<td colspan="2" class="muted">No tracks indexed yet.</td>`;
        fmtBody.appendChild(tr);
      } else {
        for (const [fmt, cnt] of fmtEntries) {
          const tr = document.createElement("tr");
          const td1 = document.createElement("td");
          td1.textContent = fmt;
          const td2 = document.createElement("td");
          td2.className = "num";
          td2.textContent = cnt.toLocaleString();
          tr.append(td1, td2);
          fmtBody.appendChild(tr);
        }
      }

      // Control points table
      const cpBody = $("cp-tbody");
      cpBody.innerHTML = "";
      if (!s.control_points || s.control_points.length === 0) {
        const tr = document.createElement("tr");
        tr.innerHTML = `<td colspan="4" class="muted">No UPnP control points observed since server start.</td>`;
        cpBody.appendChild(tr);
      } else {
        for (const cp of s.control_points) {
          const tr = document.createElement("tr");
          const c1 = document.createElement("td"); c1.className = "mono"; c1.textContent = cp.ip;
          const c2 = document.createElement("td"); c2.textContent = cp.user_agent;
          const c3 = document.createElement("td"); c3.className = "num"; c3.textContent = cp.requests.toLocaleString();
          const c4 = document.createElement("td"); c4.textContent = new Date(cp.last_seen).toLocaleString();
          tr.append(c1, c2, c3, c4);
          cpBody.appendChild(tr);
        }
      }
    } catch (_) {
      $("hdr-badge").textContent = "Disconnected";
      $("hdr-badge").className = "badge badge-err";
    }
  }

  // Config Load & Bind
  async function loadConfig() {
    gConfig = await api("/api/config");
    renderFolders();
    renderStreamFormats();
    renderIncludeFormats();
    renderSmartFolders();
    renderInstances();

    $("cfg-name").value = gConfig.friendly_name || "";
    $("cfg-upnp-port").value = gConfig.upnp_port;
    $("cfg-web-port").value = gConfig.web_port;
    $("cfg-watch").checked = !!gConfig.watch_folders;
    $("cfg-interval").value = gConfig.rescan_interval_mins || 0;
    $("cfg-the").value = gConfig.the_handling;
    $("cfg-sort-articles").value = gConfig.sort_ignore_articles ?? "The, A, An";
    $("cfg-multidisc").value = gConfig.multi_disc_handling;
    $("cfg-album-folder").value = gConfig.album_defined_by_folder;
    $("cfg-fill-aa").checked = !!gConfig.fill_missing_album_artist;
    $("cfg-fill-artist").checked = !!gConfig.fill_missing_artist;
    $("cfg-combine-artists").checked = !!gConfig.combine_similar_artists;
    $("cfg-tpe2-orch").checked = !!gConfig.tpe2_as_orchestra;
    $("cfg-db-fields").value = gConfig.database_fields || "";
    $("cfg-playlist-remaps").value = gConfig.playlist_path_remaps || "";

    $("cfg-sort-tag").value = gConfig.sort_tag_handling;
    $("cfg-az").value = gConfig.a_to_z_grouping;
    $("cfg-auto-az").value = gConfig.auto_az_threshold || 0;
    $("cfg-album-tpl").value = gConfig.album_title_template || "";
    $("cfg-track-tpl").value = gConfig.track_title_template || "";
    $("cfg-smart-shuffle").checked = gConfig.smart_shuffle_enabled !== false;
    $("cfg-shuffle-spacing").value = gConfig.smart_shuffle_artist_spacing ?? 4;
    $("cfg-shuffle-weight").value = gConfig.smart_shuffle_unplayed_weight ?? 2.5;
    $("cfg-track-prefix").checked = !!gConfig.track_num_prefix;
    $("cfg-va-prefix").checked = !!gConfig.va_artist_prefix;
    $("cfg-title-artist").checked = !!gConfig.title_with_artist;
    $("cfg-album-artist").checked = !!gConfig.album_with_artist;
    $("cfg-md-track-prefix").checked = !!gConfig.multi_disc_track_prefix;
    $("cfg-all-shuffle").checked = !!gConfig.show_all_and_shuffle;
    $("cfg-upstream-art").checked = !!gConfig.upstream_artwork;
    $("cfg-cat-icons").checked = gConfig.enable_category_icons !== false;
    $("cfg-contrib-main").checked = !!gConfig.contributing_artists_with_main;
    $("cfg-hide-albums").value = String(gConfig.hide_albums_max_tracks || 0);
    $("cfg-dyn-count").value = gConfig.dynamic_playlist_count || 200;
    $("cfg-art-size").value = String(gConfig.main_artwork_size || 0);
    $("cfg-thumb-size").value = String(gConfig.browse_artwork_size || 0);
    $("cfg-art-fmt").value = gConfig.artwork_format || "original";

    $("cfg-rg-mode").value = gConfig.replaygain_mode || "off";
    $("cfg-rg-24bit").checked = !!gConfig.replaygain_24bit;
    $("cfg-rg-active-db").value = gConfig.replaygain_active_db ?? 0;
    $("cfg-rg-inactive-db").value = gConfig.replaygain_inactive_db ?? 0;
    $("cfg-max-bits").value = String(gConfig.max_bits || 0);
    $("cfg-max-freq").value = String(gConfig.max_frequency || 0);
    $("cfg-max-ch").value = String(gConfig.max_channels || 0);
    $("cfg-mp3-br").value = String(gConfig.mp3_bitrate_kbps || 320);
    $("cfg-ffmpeg-path").value = gConfig.ffmpeg_path || "";

    $("cfg-rb-enable").checked = !!gConfig.enable_radio_browser;
    $("cfg-rb-country").value = gConfig.radio_browser_country || "";
    $("cfg-tunein").value = gConfig.tunein_username || "";
    $("cfg-user-radio").value = gConfig.user_radio_stations || "";

    $("cfg-exclusions").value = gConfig.exclusions || "";
    $("cfg-renames").value = gConfig.tag_renames || "";
    $("cfg-cp-overrides").value = gConfig.control_point_overrides || "";
    $("cfg-cp-allowed").value = gConfig.allowed_control_points || "";
    $("cfg-cp-blocked").value = gConfig.blocked_control_points || "";
  }

  function renderFolders() {
    const draw = (ulId, list) => {
      const ul = $(ulId);
      ul.innerHTML = "";
      if (!list.length) {
        const li = document.createElement("li");
        li.className = "muted small";
        li.textContent = "No folders configured.";
        ul.appendChild(li);
        return;
      }
      list.forEach((folder, idx) => {
        const li = document.createElement("li");
        li.className = "folder-item";
        const code = document.createElement("code");
        code.textContent = folder;
        const del = document.createElement("button");
        del.type = "button";
        del.className = "btn btn-quiet btn-sm";
        del.textContent = "Remove";
        del.addEventListener("click", () => {
          list.splice(idx, 1);
          renderFolders();
        });
        li.append(code, del);
        ul.appendChild(li);
      });
    };
    draw("media-folder-list", gConfig.media_folders);
    draw("playlist-folder-list", gConfig.playlist_folders);
  }

  function renderStreamFormats() {
    const tb = $("stream-fmt-tbody");
    tb.innerHTML = "";
    gConfig.stream_formats = gConfig.stream_formats || {};
    for (const ext of ALL_FORMATS) {
      const tr = document.createElement("tr");
      const td1 = document.createElement("td");
      td1.className = "mono";
      td1.textContent = "." + ext;
      const td2 = document.createElement("td");
      const sel = document.createElement("select");
      sel.dataset.ext = ext;
      const cur = gConfig.stream_formats[ext] || "as_is";
      for (const [val, label] of STREAM_MODES) {
        const opt = document.createElement("option");
        opt.value = val;
        opt.textContent = label;
        opt.selected = val === cur;
        sel.appendChild(opt);
      }
      sel.addEventListener("change", () => {
        gConfig.stream_formats[ext] = sel.value;
      });
      td2.appendChild(sel);
      tr.append(td1, td2);
      tb.appendChild(tr);
    }
  }

  function renderIncludeFormats() {
    const wrap = $("include-formats-grid");
    wrap.innerHTML = "";
    const curSet = new Set(gConfig.include_formats || ALL_FORMATS);
    for (const ext of ALL_FORMATS) {
      const label = document.createElement("label");
      label.className = "check";
      const cb = document.createElement("input");
      cb.type = "checkbox";
      cb.checked = curSet.has(ext);
      cb.dataset.includeExt = ext;
      label.append(cb, document.createTextNode("." + ext));
      wrap.appendChild(label);
    }
  }

  function renderSmartFolders() {
    const tb = $("smart-folders-tbody");
    tb.innerHTML = "";
    gConfig.smart_folders = gConfig.smart_folders || [];
    if (!gConfig.smart_folders.length) {
      const tr = document.createElement("tr");
      const td = document.createElement("td");
      td.colSpan = 5;
      td.className = "muted small";
      td.textContent = "No custom smart folders yet. Click “+ Add smart folder” to create one.";
      tr.appendChild(td);
      tb.appendChild(tr);
      return;
    }
    gConfig.smart_folders.forEach((sf, idx) => {
      const tr = document.createElement("tr");

      const tdName = document.createElement("td");
      const inpName = document.createElement("input");
      inpName.type = "text";
      inpName.value = sf.name || "";
      inpName.setAttribute("aria-label", "Smart folder name");
      inpName.addEventListener("input", () => { sf.name = inpName.value; });
      tdName.appendChild(inpName);

      const tdQuery = document.createElement("td");
      const inpQuery = document.createElement("input");
      inpQuery.type = "text";
      inpQuery.className = "mono";
      inpQuery.value = sf.query || "";
      inpQuery.placeholder = "genre:Jazz bits>=24 !album:Live";
      inpQuery.setAttribute("aria-label", "Smart folder rule query");
      inpQuery.addEventListener("input", () => { sf.query = inpQuery.value; });
      tdQuery.appendChild(inpQuery);

      const tdView = document.createElement("td");
      const selView = document.createElement("select");
      selView.setAttribute("aria-label", "Smart folder view mode");
      for (const [val, lbl] of [["tracks", "Tracks"], ["albums", "Albums"], ["shuffle", "Smart Shuffle"]]) {
        const o = document.createElement("option");
        o.value = val;
        o.textContent = lbl;
        o.selected = (sf.view_mode || "tracks") === val;
        selView.appendChild(o);
      }
      selView.addEventListener("change", () => { sf.view_mode = selView.value; });
      tdView.appendChild(selView);

      const tdLim = document.createElement("td");
      const inpLim = document.createElement("input");
      inpLim.type = "number";
      inpLim.min = "10";
      inpLim.max = "500";
      inpLim.value = String(sf.limit || 250);
      inpLim.setAttribute("aria-label", "Smart folder limit");
      inpLim.addEventListener("input", () => { sf.limit = Math.max(10, Number(inpLim.value) || 250); });
      tdLim.appendChild(inpLim);

      const tdDel = document.createElement("td");
      const del = document.createElement("button");
      del.type = "button";
      del.className = "btn btn-quiet btn-sm";
      del.textContent = "Remove";
      del.addEventListener("click", () => {
        gConfig.smart_folders.splice(idx, 1);
        renderSmartFolders();
      });
      tdDel.appendChild(del);

      tr.append(tdName, tdQuery, tdView, tdLim, tdDel);
      tb.appendChild(tr);
    });
  }

  $("sf-add").addEventListener("click", () => {
    gConfig.smart_folders = gConfig.smart_folders || [];
    gConfig.smart_folders.push({
      name: "New Smart Folder",
      query: "hires plays==0",
      view_mode: "shuffle",
      limit: 200,
    });
    renderSmartFolders();
  });

  function collectConfigFromForm() {
    gConfig.friendly_name = $("cfg-name").value.trim() || "Sonic UPnP";
    gConfig.upnp_port = Number($("cfg-upnp-port").value) || 26126;
    gConfig.web_port = Number($("cfg-web-port").value) || 45538;
    gConfig.watch_folders = $("cfg-watch").checked;
    gConfig.rescan_interval_mins = Math.max(0, Number($("cfg-interval").value) || 0);
    gConfig.the_handling = $("cfg-the").value;
    gConfig.sort_ignore_articles = $("cfg-sort-articles").value.trim() || "The";
    gConfig.multi_disc_handling = $("cfg-multidisc").value;
    gConfig.album_defined_by_folder = $("cfg-album-folder").value;
    gConfig.fill_missing_album_artist = $("cfg-fill-aa").checked;
    gConfig.fill_missing_artist = $("cfg-fill-artist").checked;
    gConfig.combine_similar_artists = $("cfg-combine-artists").checked;
    gConfig.tpe2_as_orchestra = $("cfg-tpe2-orch").checked;
    gConfig.database_fields = $("cfg-db-fields").value;
    gConfig.playlist_path_remaps = $("cfg-playlist-remaps").value;
    gConfig.include_formats = Array.from(document.querySelectorAll("[data-include-ext]:checked")).map(
      (el) => el.dataset.includeExt
    );

    gConfig.sort_tag_handling = $("cfg-sort-tag").value;
    gConfig.a_to_z_grouping = $("cfg-az").value;
    gConfig.auto_az_threshold = Math.max(0, Number($("cfg-auto-az").value) || 0);
    gConfig.album_title_template = $("cfg-album-tpl").value;
    gConfig.track_title_template = $("cfg-track-tpl").value;
    gConfig.smart_shuffle_enabled = $("cfg-smart-shuffle").checked;
    gConfig.smart_shuffle_artist_spacing = Math.max(0, Math.min(20, Number($("cfg-shuffle-spacing").value) || 0));
    gConfig.smart_shuffle_unplayed_weight = Math.max(1, Math.min(10, Number($("cfg-shuffle-weight").value) || 2.5));
    gConfig.track_num_prefix = $("cfg-track-prefix").checked;
    gConfig.va_artist_prefix = $("cfg-va-prefix").checked;
    gConfig.title_with_artist = $("cfg-title-artist").checked;
    gConfig.album_with_artist = $("cfg-album-artist").checked;
    gConfig.multi_disc_track_prefix = $("cfg-md-track-prefix").checked;
    gConfig.show_all_and_shuffle = $("cfg-all-shuffle").checked;
    gConfig.upstream_artwork = $("cfg-upstream-art").checked;
    gConfig.enable_category_icons = $("cfg-cat-icons").checked;
    gConfig.contributing_artists_with_main = $("cfg-contrib-main").checked;
    gConfig.hide_albums_max_tracks = Number($("cfg-hide-albums").value) || 0;
    gConfig.dynamic_playlist_count = Math.max(10, Number($("cfg-dyn-count").value) || 200);
    gConfig.main_artwork_size = Number($("cfg-art-size").value) || 0;
    gConfig.browse_artwork_size = Number($("cfg-thumb-size").value) || 0;
    gConfig.artwork_format = $("cfg-art-fmt").value;

    gConfig.replaygain_mode = $("cfg-rg-mode").value;
    gConfig.replaygain_24bit = $("cfg-rg-24bit").checked;
    gConfig.replaygain_active_db = Number($("cfg-rg-active-db").value) || 0;
    gConfig.replaygain_inactive_db = Number($("cfg-rg-inactive-db").value) || 0;
    gConfig.max_bits = Number($("cfg-max-bits").value) || 0;
    gConfig.max_frequency = Number($("cfg-max-freq").value) || 0;
    gConfig.max_channels = Number($("cfg-max-ch").value) || 0;
    gConfig.mp3_bitrate_kbps = Number($("cfg-mp3-br").value) || 320;
    gConfig.ffmpeg_path = $("cfg-ffmpeg-path").value.trim();

    gConfig.enable_radio_browser = $("cfg-rb-enable").checked;
    gConfig.radio_browser_country = $("cfg-rb-country").value.trim().toUpperCase();
    gConfig.tunein_username = $("cfg-tunein").value.trim();
    gConfig.user_radio_stations = $("cfg-user-radio").value;

    gConfig.exclusions = $("cfg-exclusions").value;
    gConfig.tag_renames = $("cfg-renames").value;
    gConfig.control_point_overrides = $("cfg-cp-overrides").value;
    gConfig.allowed_control_points = $("cfg-cp-allowed").value;
    gConfig.blocked_control_points = $("cfg-cp-blocked").value;
  }

  document.querySelectorAll(".js-save-config").forEach((btn) => {
    btn.addEventListener("click", async () => {
      try {
        collectConfigFromForm();
        const res = await api("/api/config", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(gConfig),
        });
        showBanner(
          res.rescan_triggered
            ? "Configuration saved. Incremental library rescan started."
            : "Configuration saved.",
          "ok"
        );
        refreshStatus();
      } catch (e) {
        showBanner(e.message, "err");
      }
    });
  });

  // Browse Tree Editor
  async function loadBrowseTree() {
    const data = await api("/api/browsetree");
    gBrowseNodes = data.nodes || [];
    gBrowseOptions = data.options || [];
    $("bt-raw-text").value = data.raw || "";
    renderBrowseTree();
  }

  function renderBrowseTree() {
    const wrap = $("bt-visual-wrap");
    wrap.innerHTML = "";
    wrap.appendChild(buildTreeUl(gBrowseNodes));
  }

  let gDragNode = null;

  function isDescendant(parentNode, candidate) {
    if (!parentNode || !parentNode.children) return false;
    for (const ch of parentNode.children) {
      if (ch === candidate || isDescendant(ch, candidate)) return true;
    }
    return false;
  }

  function buildTreeUl(list) {
    const ul = document.createElement("ul");
    list.forEach((node, idx) => {
      const li = document.createElement("li");
      const row = document.createElement("div");
      row.className = "tree-row";
      row.draggable = true;

      const handle = document.createElement("span");
      handle.className = "drag-handle";
      handle.title = "Drag to reorder or nest";
      handle.textContent = "⋮⋮";

      row.addEventListener("dragstart", (ev) => {
        gDragNode = { list, idx, node };
        row.classList.add("is-dragging");
        ev.dataTransfer.effectAllowed = "move";
        ev.dataTransfer.setData("text/plain", node.name || "");
      });
      row.addEventListener("dragend", () => {
        row.classList.remove("is-dragging");
        document.querySelectorAll(".drag-over-before,.drag-over-inside").forEach((el) => {
          el.classList.remove("drag-over-before", "drag-over-inside");
        });
        gDragNode = null;
      });
      row.addEventListener("dragover", (ev) => {
        if (!gDragNode || gDragNode.node === node || isDescendant(gDragNode.node, node)) return;
        ev.preventDefault();
        const rect = row.getBoundingClientRect();
        const nest = ev.clientX - rect.left > rect.width * 0.55;
        row.classList.toggle("drag-over-inside", nest);
        row.classList.toggle("drag-over-before", !nest);
      });
      row.addEventListener("dragleave", () => {
        row.classList.remove("drag-over-before", "drag-over-inside");
      });
      row.addEventListener("drop", (ev) => {
        ev.preventDefault();
        if (!gDragNode || gDragNode.node === node || isDescendant(gDragNode.node, node)) return;
        const rect = row.getBoundingClientRect();
        const nest = ev.clientX - rect.left > rect.width * 0.55;
        const src = gDragNode;
        const moved = src.list.splice(src.idx, 1)[0];
        if (nest) {
          node.children = node.children || [];
          node.children.push(moved);
        } else {
          const targetIdx = list.indexOf(node);
          list.splice(targetIdx >= 0 ? targetIdx : list.length, 0, moved);
        }
        gDragNode = null;
        renderBrowseTree();
      });

      const sel = document.createElement("select");
      sel.setAttribute("aria-label", "Browse container category");
      const opts = gBrowseOptions.includes(node.name) ? gBrowseOptions : [node.name, ...gBrowseOptions];
      for (const optName of opts) {
        const o = document.createElement("option");
        o.value = optName;
        o.textContent = optName;
        o.selected = optName === node.name;
        sel.appendChild(o);
      }
      sel.addEventListener("change", () => { node.name = sel.value; });

      const azLabel = document.createElement("label");
      const azCb = document.createElement("input");
      azCb.type = "checkbox";
      azCb.checked = !!node.a_to_z;
      azCb.addEventListener("change", () => { node.a_to_z = azCb.checked; });
      azLabel.append(azCb, document.createTextNode("A–Z"));

      const tlLabel = document.createElement("label");
      const tlCb = document.createElement("input");
      tlCb.type = "checkbox";
      tlCb.checked = !!node.track_listing;
      tlCb.addEventListener("change", () => { node.track_listing = tlCb.checked; });
      tlLabel.append(tlCb, document.createTextNode("Track list"));

      const mkBtn = (label, fn) => {
        const b = document.createElement("button");
        b.type = "button";
        b.className = "btn btn-quiet btn-sm";
        b.textContent = label;
        b.addEventListener("click", fn);
        return b;
      };

      const upBtn = mkBtn("Up", () => {
        if (idx > 0) {
          [list[idx - 1], list[idx]] = [list[idx], list[idx - 1]];
          renderBrowseTree();
        }
      });
      const downBtn = mkBtn("Down", () => {
        if (idx + 1 < list.length) {
          [list[idx + 1], list[idx]] = [list[idx], list[idx + 1]];
          renderBrowseTree();
        }
      });
      const addChildBtn = mkBtn("+ Child", () => {
        node.children = node.children || [];
        node.children.push({ name: "Album", a_to_z: false, track_listing: true, children: [] });
        renderBrowseTree();
      });
      const delBtn = mkBtn("Remove", () => {
        list.splice(idx, 1);
        renderBrowseTree();
      });

      row.append(handle, sel, azLabel, tlLabel, upBtn, downBtn, addChildBtn, delBtn);
      li.appendChild(row);
      if (node.children && node.children.length > 0) {
        li.appendChild(buildTreeUl(node.children));
      }
      ul.appendChild(li);
    });
    return ul;
  }

  $("bt-mode-visual").addEventListener("click", () => {
    gBrowseMode = "visual";
    $("bt-mode-visual").classList.add("active-toggle");
    $("bt-mode-raw").classList.remove("active-toggle");
    $("bt-visual-wrap").classList.remove("hidden");
    $("bt-raw-wrap").classList.add("hidden");
  });

  $("bt-mode-raw").addEventListener("click", () => {
    gBrowseMode = "raw";
    $("bt-mode-raw").classList.add("active-toggle");
    $("bt-mode-visual").classList.remove("active-toggle");
    $("bt-visual-wrap").classList.add("hidden");
    $("bt-raw-wrap").classList.remove("hidden");
  });

  $("bt-add-root").addEventListener("click", () => {
    gBrowseNodes.push({ name: "Album Artist", a_to_z: true, track_listing: false, children: [] });
    renderBrowseTree();
  });

  $("bt-save").addEventListener("click", async () => {
    try {
      const payload = gBrowseMode === "visual"
        ? { nodes: gBrowseNodes }
        : { raw: $("bt-raw-text").value };
      const data = await api("/api/browsetree", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(payload),
      });
      gBrowseNodes = data.nodes || [];
      $("bt-raw-text").value = data.raw || "";
      renderBrowseTree();
      showBanner("Browse tree saved. Control points will see the updated layout immediately.", "ok");
    } catch (e) {
      showBanner(e.message, "err");
    }
  });

  $("bt-reset").addEventListener("click", () => {
    openConfirm(
      "Reset browse tree to defaults?",
      "This replaces your custom UPnP browse tree with the default Sonic UPnP hierarchy.",
      async () => {
        const data = await api("/api/browsetree/defaults", { method: "POST" });
        gBrowseNodes = data.nodes || [];
        $("bt-raw-text").value = data.raw || "";
        renderBrowseTree();
        showBanner("Browse tree restored to defaults.", "ok");
      }
    );
  });

  // Folder Picker Dialog
  async function openFsBrowser(target) {
    gFsTarget = target;
    $("fs-dialog-title").textContent = target === "media" ? "Select music folder" : "Select playlist folder";
    $("fs-dialog").showModal();
    await loadFsDir(gFsCurrentPath);
  }

  async function loadFsDir(path) {
    $("fs-error").textContent = "";
    try {
      const data = await api("/api/fs/list?path=" + encodeURIComponent(path));
      gFsCurrentPath = data.path;
      $("fs-cur-path").textContent = data.path;
      $("fs-file-count").textContent = `${data.dirs.length} folders, ${data.file_count || 0} files`;
      $("fs-up").disabled = !data.parent;
      $("fs-up").onclick = () => data.parent && loadFsDir(data.parent);

      const ul = $("fs-dir-list");
      ul.innerHTML = "";
      if (!data.dirs.length) {
        const li = document.createElement("li");
        li.style.padding = "10px";
        li.className = "muted small";
        li.textContent = "No subfolders in this directory.";
        ul.appendChild(li);
      } else {
        for (const d of data.dirs) {
          const li = document.createElement("li");
          const b = document.createElement("button");
          b.type = "button";
          b.textContent = d.name + "/";
          b.addEventListener("click", () => loadFsDir(d.path));
          li.appendChild(b);
          ul.appendChild(li);
        }
      }
    } catch (e) {
      $("fs-error").textContent = e.message;
    }
  }

  $("btn-browse-media").addEventListener("click", () => openFsBrowser("media"));
  $("btn-browse-playlist").addEventListener("click", () => openFsBrowser("playlist"));
  $("fs-close").addEventListener("click", () => $("fs-dialog").close());
  $("fs-cancel").addEventListener("click", () => $("fs-dialog").close());
  $("fs-select").addEventListener("click", () => {
    const list = gFsTarget === "media" ? gConfig.media_folders : gConfig.playlist_folders;
    if (!list.includes(gFsCurrentPath)) {
      list.push(gFsCurrentPath);
      renderFolders();
    }
    $("fs-dialog").close();
  });

  $("btn-add-media-manual").addEventListener("click", () => {
    const v = $("media-folder-manual").value.trim();
    if (v && !gConfig.media_folders.includes(v)) {
      gConfig.media_folders.push(v);
      $("media-folder-manual").value = "";
      renderFolders();
    }
  });
  $("btn-add-playlist-manual").addEventListener("click", () => {
    const v = $("playlist-folder-manual").value.trim();
    if (v && !gConfig.playlist_folders.includes(v)) {
      gConfig.playlist_folders.push(v);
      $("playlist-folder-manual").value = "";
      renderFolders();
    }
  });

  // Topbar Scan Actions
  $("btn-rescan").addEventListener("click", async () => {
    clearBanner();
    try {
      await api("/api/rescan", { method: "POST" });
      showBanner("Incremental rescan requested. Unchanged files will be served from cache.", "ok");
      refreshStatus();
    } catch (e) {
      showBanner(e.message, "err");
    }
  });

  $("btn-rescan-full").addEventListener("click", () => {
    openConfirm(
      "Run full library rescan?",
      "Every audio file in your watched folders will be re-parsed from disk, bypassing the tag cache.",
      async () => {
        await api("/api/rescan-full", { method: "POST" });
        showBanner("Full library rescan requested.", "ok");
        refreshStatus();
      }
    );
  });

  $("btn-clear-cp").addEventListener("click", () => {
    openConfirm(
      "Clear recent control points?",
      "This clears the recorded list of recent UPnP control points in memory.",
      async () => {
        await api("/api/control-points/clear", { method: "POST" });
        showBanner("Recent control points list cleared.", "ok");
        refreshStatus();
      }
    );
  });

  $("btn-wiim-preset").addEventListener("click", () => {
    const preset = [
      "=WiiM",
      "[Transcode:wma=flac]",
      "[Transcode:ape=flac]",
      "[Transcode:tak=flac]",
      "[Transcode:shn=flac]",
      "[Transcode:dsf=dop]",
      "[Transcode:dff=dop]",
      "[MaxFreq:192000]",
      "[MaxBits:24]",
    ].join("\n");
    const el = $("cfg-cp-overrides");
    if (!el.value.includes("=WiiM")) {
      el.value = (el.value.trim() ? el.value.trimEnd() + "\n\n" : "") + preset + "\n";
      showBanner("Added WiiM Ultra per-format transcode profile. Click Save rules to apply.", "ok");
    } else {
      showBanner("A =WiiM profile already exists in Control Point Overrides.", "ok");
    }
  });

  $("btn-reset-overrides").addEventListener("click", async () => {
    const data = await api("/api/overrides/defaults", { method: "POST" });
    $("cfg-cp-overrides").value = data.overrides || "";
    showBanner("Control point overrides reset to defaults.", "ok");
  });

  $("btn-refresh-radio").addEventListener("click", async () => {
    try {
      const data = await api("/api/radio/refresh", { method: "POST" });
      showBanner(`Loaded ${data.stations} RadioBrowser stations.`, "ok");
      refreshStatus();
    } catch (e) {
      showBanner(e.message, "err");
    }
  });

  // System: Errors, Images, Instances, Backup, PIN
  async function loadErrors() {
    try {
      const data = await api("/api/errors");
      $("errors-pre").textContent = (data.errors && data.errors.length)
        ? data.errors.join("\n")
        : "No indexing errors recorded.";
    } catch (_) {}
  }

  $("btn-clear-errors").addEventListener("click", async () => {
    await api("/api/errors", { method: "DELETE" });
    loadErrors();
    refreshStatus();
  });

  async function loadImages() {
    try {
      const data = await api("/api/images");
      const grid = $("user-images-grid");
      grid.innerHTML = "";
      for (const name of data.images || []) {
        const card = document.createElement("div");
        card.className = "img-card";
        const img = document.createElement("img");
        img.src = "/api/images/" + encodeURIComponent(name);
        img.alt = name;
        const cap = document.createElement("span");
        cap.className = "small mono";
        cap.textContent = name;
        const del = document.createElement("button");
        del.type = "button";
        del.className = "btn btn-quiet btn-sm";
        del.textContent = "Delete";
        del.addEventListener("click", async () => {
          await api("/api/images/" + encodeURIComponent(name), { method: "DELETE" });
          loadImages();
        });
        card.append(img, cap, del);
        grid.appendChild(card);
      }
    } catch (_) {}
  }

  $("image-upload-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const file = $("image-upload-input").files[0];
    if (!file) return;
    const fd = new FormData();
    fd.append("file", file);
    try {
      await api("/api/images", { method: "POST", body: fd });
      $("image-upload-input").value = "";
      loadImages();
      showBanner(`Uploaded ${file.name}.`, "ok");
    } catch (err) {
      showBanner(err.message, "err");
    }
  });

  let gEditingInstId = null;

  function openInstanceEditor(inst) {
    gEditingInstId = inst.id;
    $("inst-edit-name").value = inst.name || "";
    $("inst-edit-port").value = inst.upnp_port || 26127;
    $("inst-edit-enabled").checked = inst.enabled !== false;
    $("inst-edit-folders").value = (inst.media_folders || []).join("\n");
    $("inst-edit-exclusions").value = inst.exclusions || "";
    $("inst-edit-tree").value = inst.browse_tree || "";
    $("inst-dialog").showModal();
  }

  $("inst-close").addEventListener("click", () => $("inst-dialog").close());
  $("inst-cancel").addEventListener("click", () => $("inst-dialog").close());
  $("inst-save").addEventListener("click", async () => {
    if (gEditingInstId == null) return;
    const folders = $("inst-edit-folders").value.split("\n").map((s) => s.trim()).filter(Boolean);
    const res = await api("/api/instances/" + gEditingInstId, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        name: $("inst-edit-name").value.trim(),
        upnp_port: Number($("inst-edit-port").value) || 26127,
        enabled: $("inst-edit-enabled").checked,
        media_folders: folders,
        exclusions: $("inst-edit-exclusions").value,
        browse_tree: $("inst-edit-tree").value,
      }),
    });
    gConfig.sub_instances = res.instances || [];
    renderInstances();
    $("inst-dialog").close();
    showBanner("Instance updated. Restart Sonic UPnP to apply port/folder changes.", "ok");
  });

  function renderInstances() {
    const wrap = $("instances-list");
    wrap.innerHTML = "";
    const list = (gConfig && gConfig.sub_instances) || [];
    if (!list.length) {
      const p = document.createElement("p");
      p.className = "muted small";
      p.textContent = "Only the primary Sonic UPnP instance is configured.";
      wrap.appendChild(p);
      return;
    }
    for (const inst of list) {
      const div = document.createElement("div");
      div.className = "folder-item";
      const txt = document.createElement("span");
      txt.innerHTML = `<strong></strong> <code class="inline"></code>`;
      txt.querySelector("strong").textContent = inst.name + (inst.enabled === false ? " (disabled)" : "");
      txt.querySelector("code").textContent = `UPnP :${inst.upnp_port}`;
      const btns = document.createElement("span");
      btns.className = "btn-group";
      const edit = document.createElement("button");
      edit.type = "button";
      edit.className = "btn btn-secondary btn-sm";
      edit.textContent = "Edit";
      edit.addEventListener("click", () => openInstanceEditor(inst));
      const del = document.createElement("button");
      del.type = "button";
      del.className = "btn btn-quiet btn-sm";
      del.textContent = "Remove";
      del.addEventListener("click", async () => {
        const res = await api("/api/instances/" + inst.id, { method: "DELETE" });
        gConfig.sub_instances = res.instances || [];
        renderInstances();
      });
      btns.append(edit, del);
      div.append(txt, btns);
      wrap.appendChild(div);
    }
  }

  $("btn-add-instance").addEventListener("click", async () => {
    const name = $("new-inst-name").value.trim();
    const port = Number($("new-inst-port").value) || undefined;
    if (!name) return;
    const res = await api("/api/instances", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ name, upnp_port: port }),
    });
    gConfig.sub_instances = res.instances || [];
    $("new-inst-name").value = "";
    $("new-inst-port").value = "";
    renderInstances();
    showBanner(`Added instance "${name}". Restart Sonic UPnP to bind its UPnP port.`, "ok");
  });

  $("backup-import-input").addEventListener("change", async (e) => {
    const file = e.target.files[0];
    if (!file) return;
    try {
      const text = await file.text();
      await api("/api/backup/import", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: text,
      });
      await loadConfig();
      await loadBrowseTree();
      showBanner("Backup restored and incremental rescan started.", "ok");
    } catch (err) {
      showBanner("Restore failed: " + err.message, "err");
    } finally {
      e.target.value = "";
    }
  });

  $("pin-set-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    try {
      const res = await api("/api/auth/pin", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          current_pin: $("pin-cur").value,
          new_pin: $("pin-new").value,
        }),
      });
      $("pin-cur").value = "";
      $("pin-new").value = "";
      showBanner(res.pin_enabled ? "PIN code updated." : "PIN protection disabled.", "ok");
    } catch (err) {
      showBanner(err.message, "err");
    }
  });

  $("pin-login-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    $("pin-login-error").textContent = "";
    try {
      await api("/api/auth/login", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ pin: $("pin-login-input").value }),
      });
      $("pin-login-input").value = "";
      $("pin-gate").classList.add("hidden");
      await boot();
    } catch (err) {
      $("pin-login-error").textContent = err.message;
    }
  });

  // Confirmation dialog handlers
  $("confirm-cancel").addEventListener("click", () => {
    gConfirmAction = null;
    $("confirm-dialog").close();
  });
  $("confirm-ok").addEventListener("click", async () => {
    const fn = gConfirmAction;
    gConfirmAction = null;
    $("confirm-dialog").close();
    if (fn) {
      try { await fn(); } catch (e) { showBanner(e.message, "err"); }
    }
  });

  async function boot() {
    const auth = await fetch("/api/auth/status").then((r) => r.json());
    if (auth.pin_enabled && !auth.authenticated) {
      $("pin-gate").classList.remove("hidden");
      $("pin-login-input").focus();
      return;
    }
    await Promise.all([loadConfig(), loadBrowseTree(), refreshStatus(), refreshStreams()]);
    clearInterval(gPollTimer);
    gPollTimer = setInterval(() => { refreshStatus(); refreshStreams(); }, 4000);
  }

  boot();
})();

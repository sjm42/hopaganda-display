"use strict";

const el = (id) => document.getElementById(id);
const tokenKey = "hopaganda.displayToken";
const WIDTH = 800;
const HEIGHT = 480;
const FRAME_BYTES = (WIDTH * HEIGHT) / 2;
// Canonical six-colour indices: white, black, red, yellow, blue, green.
const PALETTE = [
  [255, 255, 255],
  [0, 0, 0],
  [200, 30, 30],
  [240, 208, 0],
  [30, 60, 180],
  [30, 140, 50],
];
const settingFields = [
  "hostname", "admin_token", "power_mode", "checkin_battery_s", "checkin_usb_s", "checkin_jitter_s",
  "min_redraw_s", "refresh_hour", "maintenance_idle_s", "status_line", "sounds", "stay_awake",
];

let token = loadToken();
/** The tabs and their addresses. */
const PATHS = { overview: "/", image: "/image", settings: "/settings", tools: "/maintenance" };
const tabAtAddress = () => Object.keys(PATHS).find((id) => PATHS[id] === location.pathname) ?? "overview";
let active = tabAtAddress();
let leaving = false;
let noticeTimer;
let settingsManaged;

function loadToken() {
  try {
    return sessionStorage.getItem(tokenKey) ?? "";
  } catch {
    return "";
  }
}

function setToken(value) {
  token = value;
  try {
    if (token) sessionStorage.setItem(tokenKey, token);
    else sessionStorage.removeItem(tokenKey);
  } catch {
    // The token still works for the open page if browser storage is unavailable.
  }
}

function notify(message) {
  el("notice").textContent = message;
  clearTimeout(noticeTimer);
  noticeTimer = setTimeout(() => { el("notice").textContent = ""; }, 7000);
}

function handle(action) {
  return async (event) => {
    event?.preventDefault();
    try {
      await action();
    } catch (error) {
      notify(error.message);
    }
  };
}

async function request(path, method = "GET", body, contentType = "application/json") {
  const headers = { "X-Hopaganda": "1", "Content-Type": contentType };
  if (token) headers.Authorization = "Bearer " + token;
  const response = await fetch("/api/v1/" + path, {
    method,
    headers,
    cache: "no-store",
    body: body === undefined || body instanceof ArrayBuffer || typeof body === "string" ? body : JSON.stringify(body),
  });
  if (!response.ok) {
    const detail = await response.json().catch(() => ({}));
    throw new Error(detail.error || `Request failed (${response.status})`);
  }
  return response;
}

const api = async (...args) => (await request(...args)).json();

// ---- Frames -------------------------------------------------------------------------------------------------

/** Inflate a zlib stream in the browser. The display verifies again; this is only a preview. */
async function inflate(bytes) {
  const stream = new Blob([bytes]).stream().pipeThrough(new DecompressionStream("deflate"));
  return new Uint8Array(await new Response(stream).arrayBuffer());
}

function draw(canvas, pixels) {
  if (pixels.length !== FRAME_BYTES) throw new Error(`Expected ${FRAME_BYTES} pixel bytes, got ${pixels.length}`);
  const context = canvas.getContext("2d");
  const image = context.createImageData(WIDTH, HEIGHT);
  for (let i = 0; i < FRAME_BYTES; i++) {
    for (const [offset, index] of [[0, pixels[i] >> 4], [1, pixels[i] & 15]]) {
      const colour = PALETTE[index];
      if (!colour) throw new Error("Pixel index outside the six-colour palette");
      const p = (i * 2 + offset) * 4;
      image.data.set([...colour, 255], p);
    }
  }
  context.putImageData(image, 0, 0);
  canvas.hidden = false;
}

async function loadImage() {
  const frame = await api("frame");
  const stored = frame.stored;
  el("stored").textContent = frame.corrupt
    ? "The stored image failed verification. Send a complete frame again."
    : stored
      ? `Revision ${stored.revision} · ${stored.bytes} bytes · ${stored.fingerprint}`
      : "No image stored.";
  el("loadCurrent").disabled = !stored || frame.corrupt;
}

async function previewCurrent() {
  const bytes = await (await request("frame/data")).arrayBuffer();
  draw(el("current"), await inflate(bytes));
}

async function previewCandidate() {
  const file = el("frameFile").files[0];
  el("candidate").hidden = true;
  if (!file) return;
  draw(el("candidate"), await inflate(await file.arrayBuffer()));
}

async function sendFrame() {
  const file = el("frameFile").files[0];
  if (!file) throw new Error("Select a frame file");
  const query = new URLSearchParams({ format: "3", width: String(WIDTH), height: String(HEIGHT) });
  const fingerprint = el("fingerprint").value.trim();
  if (fingerprint) query.set("fingerprint", fingerprint.toLowerCase());
  if (el("revision").value) query.set("revision", el("revision").value);
  const response = await request(`frame?${query}`, "PUT", await file.arrayBuffer(), "application/octet-stream");
  const result = await response.json();
  notify(result.refresh
    ? `Stored revision ${result.revision}. The panel is refreshing.`
    : `Identical pixels, revision ${result.revision} recorded. No refresh needed.`);
  await loadImage();
}

// ---- Settings ------------------------------------------------------------------------------------------------

function addNetworkProfile(index) {
  const profile = el("network-profile").content.cloneNode(true);
  profile.querySelector("h2").textContent = `Wi-Fi ${index + 1}`;
  for (const input of profile.querySelectorAll("[data-field]")) input.id = index + input.dataset.field;
  el("networks").append(profile);
}

const SOURCE_TEXT = { local: "local", relay: "from relay", default: "default" };

/** Mark where each setting comes from, with ↺ beside local ones. */
function showSources(config) {
  const sources = config.sources ?? {};
  for (const key of [...settingFields, "profiles"]) {
    let marker = document.querySelector(`.source[data-source="${key}"]`);
    if (!marker && key !== "profiles") {
      marker = document.createElement("span");
      marker.className = "source";
      marker.dataset.source = key;
      const field = el(key);
      const label = field.closest("label");
      if (field.type === "checkbox") label.append(marker);
      else label.insertBefore(marker, field);
    }
    if (!marker) continue;
    const source = sources[key] ?? "default";
    marker.dataset.state = source;
    marker.textContent = source === "default" && config.relay_settings ? "default" : SOURCE_TEXT[source] ?? source;
    if (source === "local" && !config.managed) {
      const reset = document.createElement("button");
      reset.type = "button";
      reset.textContent = "↺";
      reset.title = config.relay_settings ? "Follow the relay again" : "Use the default again";
      reset.onclick = handle(async () => {
        await api("settings/inherit", "POST", { fields: [key] });
        notify("Setting follows again");
        await loadConfig();
      });
      marker.append(reset);
    }
  }
  // The Wi-Fi list is one setting: mark it on the first network only.
  document.querySelectorAll('.source[data-source="profiles"]').forEach((m, i) => { m.hidden = i > 0; });
  el("inherit-all").textContent = config.relay_settings ? "Use relay" : "Use defaults";
}

function showSettingsMode(managed) {
  settingsManaged = managed;
  el("settings-fields").disabled = managed;
  el("settings-managed").hidden = !managed;
  for (const id of ["settings-edit-note", "settings-source", "settings-actions"]) el(id).hidden = managed;
}

async function loadConfig() {
  const config = await api("settings");
  el("config").reset();
  for (const key of settingFields) {
    const field = el(key);
    if (!(key in config) || key === "admin_token") continue;
    if (field.type === "checkbox") field.checked = config[key];
    else field.value = config[key];
  }
  config.profiles.forEach((profile, index) => { el(index + "ssid").value = profile.ssid; });
  if (config.managed) {
    el("admin_token_state").textContent = config.admin_token ? "A token is set." : "No token is set.";
  } else {
    el("admin_token_state").textContent = config.admin_token
      ? "A token is set. Type a new one to replace it. 16–128 printable ASCII characters."
      : "None set: anyone on the setup network can change this display. 16–128 printable ASCII characters.";
  }
  showSettingsMode(config.managed);
  showSources(config);
}

async function saveConfig() {
  // Every value is sent; the display keeps as local only those that differ from what they would follow.
  const config = {};
  for (const key of settingFields) {
    const field = el(key);
    if (key === "admin_token" && !field.value) continue;
    if (field.type === "checkbox") config[key] = field.checked;
    else if (field.type === "number") config[key] = Number(field.value);
    else config[key] = field.value;
  }
  config.profiles = [0, 1, 2]
    .map((index) => {
      const profile = { ssid: el(index + "ssid").value };
      if (el(index + "password").value) profile.password = el(index + "password").value;
      return profile;
    })
    .filter((profile) => profile.ssid);
  await api("settings", "PUT", config);
  if (config.admin_token) setToken(config.admin_token);
  notify("Settings saved");
  await loadConfig();
}

async function inheritAll() {
  const what = el("inherit-all").textContent === "Use relay" ? "the relay's settings" : "the defaults";
  if (!confirm(`Drop every local value and use ${what}? Wi-Fi and the admin token included.`)) return;
  await api("settings/inherit", "POST");
  notify(`Using ${what}`);
  await loadConfig();
}

// ---- Overview ------------------------------------------------------------------------------------------------

// ---- Session ------------------------------------------------------------------------------------------------

function duration(seconds) {
  return seconds >= 90 ? `${Math.round(seconds / 60)} min` : `${seconds} s`;
}

function badge(id, state, text) {
  const node = el(id);
  node.dataset.state = state;
  node.textContent = text;
}

/** Reflect maintenance and admin access in the masthead. `status` is undefined when the display stops answering. */
/** A device's UTC seconds in the browser's time zone, with the offset from this computer when it is notable. */
function clockText(utc) {
  const skew = Math.round(utc - Date.now() / 1000);
  const text = new Date(utc * 1000).toLocaleString(undefined, { dateStyle: "short", timeStyle: "medium" });
  return Math.abs(skew) >= 5 ? `${text} (${skew > 0 ? "+" : ""}${skew} s)` : text;
}

function showSession(status) {
  if (!status) {
    badge("modeBadge", "off", leaving ? "Left maintenance" : "Offline");
    return;
  }
  const system = status.system ?? {};
  if (leaving) badge("modeBadge", "warn", "Leaving maintenance");
  else if (system.ota === 1) badge("modeBadge", "busy", "Maintenance · updating");
  else if (system.pending) badge("modeBadge", "busy", "Maintenance · confirming update");
  else if (system.stay_awake) badge("modeBadge", "on", "Maintenance · stays awake");
  else badge("modeBadge", "on", `Maintenance · sleeps in ${duration(system.idle_left_s ?? 0)}`);

  if (token && !status.admin) {
    setToken("");
    notify("Admin token not accepted");
  }
  const open = status.admin && !status.admin_required;
  if (open) badge("accessBadge", "warn", "Admin · no token set");
  else if (status.admin) badge("accessBadge", "on", "Admin");
  else badge("accessBadge", "off", "Locked");
  // An open setup AP needs no login; otherwise offer Unlock or Lock to match the real access.
  el("login").hidden = open;
  el("token").hidden = status.admin;
  el("unlock").hidden = status.admin;
  el("lock").hidden = !status.admin;
  // Everything but the status needs administration: show only what this access can use.
  for (const node of document.querySelectorAll("[data-access]")) node.hidden = !status.admin;
  const tab = document.querySelector(`[data-tab="${active}"]`);
  if (tab?.hidden) show("overview", false).catch(() => {});
}

async function refresh() {
  let status;
  try {
    status = await api("status");
  } catch (error) {
    showSession();
    throw error;
  }
  showSession(status);
  if (active === "settings" && settingsManaged !== status.settings_managed) {
    if (status.settings_managed) el("settings-fields").disabled = true;
    await loadConfig();
  }
  if (active !== "overview") return;
  const system = status.system ?? {};
  // The build is the image's ELF SHA-256; the first eight digits match the boot log and the relay's console.
  const build = status.build ? ` build ${status.build.slice(0, 8)}` : "";
  // The relay's name for this display first, then its ID, which stays even when named.
  const identity = el("identity");
  identity.replaceChildren();
  if (status.name) {
    const name = document.createElement("strong");
    name.textContent = status.name;
    identity.append(name, " · ");
  }
  identity.append(status.device);
  document.title = `${status.name ?? status.device} · Hopaganda Display`;
  el("device").textContent = `FIRMWARE v${status.firmware}${build}`
    + (system.slot ? ` / ${system.slot}` : "");
  el("device").title = status.build ? `Build (ELF SHA-256) ${status.build}` : "";
  const shown = status.applied ? `Revision ${status.applied.revision} (${status.applied.reason})` : "Local screen";
  const offset = system.relay_clock_ms;
  const relayClock = offset != null
    && `Relay clock ${offset >= 0 ? "+" : "−"}${(Math.abs(offset) / 1000).toFixed(1)} s vs ${system.relay_clock_vs}`;
  const metrics = {
    Network: system.setup_ap ? "Setup AP" : system.wifi ? "Connected" : "Connecting",
    Address: system.ip ?? "—",
    "Stored image": status.corrupt ? "Invalid" : status.frame ? `Revision ${status.frame.revision}` : "None",
    Shown: shown,
    Panel: system.panel_busy ? "Refreshing" : system.refresh_error ? `Failed: ${system.refresh_error}` : "Idle",
    "Last refresh": system.refresh_ms ? `${(system.refresh_ms / 1000).toFixed(1)} s` : "—",
    Relay: status.relay ? `Paired · ${status.relay.id}` : "Not paired",
    "Last link": system.link_ago_s == null
      ? "None since power-up"
      : {
        value: `${capitalized(system.link ?? "?")} · ${duration(system.link_ago_s)} ago`,
        details: [
          system.link_rssi_dbm != null && `Relay signal ${String(system.link_rssi_dbm).replace("-", "−")} dBm`,
          relayClock,
        ],
      },
    Battery: {
      value: system.battery_mv == null ? "Not measured" : `${system.battery_pct} %`,
      details: [
        system.battery_mv == null ? "No plausible reading at this wake" : `${(system.battery_mv / 1000).toFixed(2)} V`,
        POWER[system.power] ?? "Power source unknown",
      ],
    },
    Time: system.utc ? clockText(system.utc) : { value: "Not set", details: ["NTP or a relay check-in sets it"] },
    Start: system.wake ?? "—",
    Update: system.ota < 0 ? "Failed" : system.ota ? "Downloading" : "Idle",
  };
  el("relayState").textContent = status.relay
    ? `Paired with relay ${status.relay.id} at ${status.relay.address}. A check-in also fetches new content.`
    : "Not paired. Press GREEN on the display to pair with a relay.";
  el("checkin").hidden = !status.relay;
  // A metric is its value, or a value with detail lines shown smaller below it.
  el("cards").replaceChildren(...Object.entries(metrics).map(([name, metric]) => {
    const card = document.createElement("article");
    const label = document.createElement("small");
    const value = document.createElement("strong");
    card.className = "panel";
    label.textContent = name;
    value.textContent = metric.value ?? metric;
    card.append(label, value);
    for (const line of (metric.details ?? []).filter(Boolean)) {
      const detail = document.createElement("small");
      detail.className = "detail";
      detail.textContent = line;
      card.append(detail);
    }
    return card;
  }));
  if (system.restricted) {
    notify("Storage error. The display is read-only. Use a physical reset.");
    return;
  }
  if (status.admin) {
    const events = await api("events");
    el("events").textContent = events.reverse().map(([uptime, text]) => `${uptime}s  ${text}`).join("\n");
  }
}

/** Link results arrive as lower-case phrases: start them in upper case, and write "ok" as "OK". */
/** The charger's report, as the status API names it. */
const POWER = {
  battery: "On battery",
  charging: "Charging",
  charged: "Charged, on external power",
  external: "External power, not charging",
};

function capitalized(text) {
  return /^ok\b/.test(text) ? `OK${text.slice(2)}` : text.charAt(0).toUpperCase() + text.slice(1);
}

/** Open a tab. Its address goes into the history unless it stays or is there already. */
async function show(id, address = true) {
  active = id;
  if (address && location.pathname !== PATHS[id]) history.pushState(null, "", PATHS[id]);
  for (const section of document.querySelectorAll("main > section")) section.hidden = section.id !== id;
  for (const button of document.querySelectorAll("[data-tab]")) {
    if (button.dataset.tab === id) button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
  }
  if (id === "settings") await loadConfig();
  if (id === "image") await loadImage();
  if (id === "overview") await refresh();
}

function bindControls() {
  for (const link of document.querySelectorAll("[data-tab]")) {
    link.onclick = (event) => {
      // A new browser tab is the browser's business.
      if (event.ctrlKey || event.metaKey || event.shiftKey) return;
      handle(() => show(link.dataset.tab))(event);
    };
  }
  for (const button of document.querySelectorAll("[data-job]")) {
    button.onclick = handle(async () => {
      if (button.dataset.job === "restart" && !confirm("Restart the display?")) return;
      await api(button.dataset.job, "POST");
      leaving = button.dataset.job === "leave";
      notify(leaving ? "Leaving maintenance. This page will stop responding."
        : button.dataset.job === "checkin" ? "Checking in with the relay" : "Request queued");
      await refresh().catch(() => {});
    });
  }
  for (const button of document.querySelectorAll("[data-screen]")) {
    button.onclick = handle(async () => {
      await api("refresh", "POST", { screen: button.dataset.screen });
      notify("Panel refresh queued");
    });
  }
  el("login").onsubmit = handle(async () => {
    setToken(el("token").value);
    el("token").value = "";
    await refresh();
    if (!token) return;
    notify("Unlocked");
    await show(tabAtAddress());
  });
  el("lock").onclick = () => {
    setToken("");
    location.reload();
  };
  el("config").onsubmit = handle(saveConfig);
  el("revert").onclick = handle(async () => {
    await loadConfig();
    notify("Unsaved changes discarded");
  });
  el("inherit-all").onclick = handle(inheritAll);
  el("frameFile").onchange = handle(previewCandidate);
  el("send").onclick = handle(sendFrame);
  el("loadCurrent").onclick = handle(previewCurrent);
  el("diagnostics").onclick = handle(async () => {
    el("details").textContent = JSON.stringify(await api("status"), null, 2);
  });
  el("ota").onclick = handle(async () => {
    if (!confirm("Install this development image?")) return;
    await api("ota", "POST", { url: el("url").value });
    notify("Update queued");
  });
}

for (let index = 0; index < 3; index++) addNetworkProfile(index);
bindControls();
addEventListener("popstate", handle(async () => {
  await show(tabAtAddress(), false);
  await refresh();
}));
handle(async () => {
  const wanted = active;
  for (const section of document.querySelectorAll("main > section")) section.hidden = section.id !== wanted;
  // What this visitor may see comes first; a locked tab turns into Overview there.
  if (wanted !== "overview") await refresh();
  if (active === wanted) await show(wanted, false);
})();
// Status polls keep the masthead current on every tab and do not count as maintenance activity.
setInterval(() => {
  if (!document.hidden) refresh().catch(() => {});
}, 5000);

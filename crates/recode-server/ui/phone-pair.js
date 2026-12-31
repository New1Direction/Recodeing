"use strict";
// Connect a phone: a sheet with a code to scan, and the phones that are connected. A phone gets a small page of its own
// (phone-remote.js); the tasks that it sends wait at the server, and this page puts them into the open chat.
(() => {
  const token = () => {
    try { return sessionStorage.getItem("recode-session-token") || ""; } catch { return ""; }
  };

  async function api(method, path, body) {
    const headers = {};
    const tok = token();
    if (tok) headers.Authorization = `Bearer ${tok}`;
    if (body !== undefined) headers["Content-Type"] = "application/json";
    const res = await fetch(path, {
      method,
      credentials: "same-origin",
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.message || data.error || `HTTP ${res.status}`);
    return data;
  }

  function make(tag, cls, text) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text !== undefined && text !== null) el.textContent = String(text);
    return el;
  }

  function btn(label, cls, onClick, title) {
    const b = make("button", cls, label);
    b.type = "button";
    if (title) b.title = title;
    b.addEventListener("click", () => onClick(b));
    return b;
  }

  const LOOK_EVERY_MS = 3000;
  const MOST_MISSES = 100;

  let badgeEl = null;
  let timer = null;
  let misses = 0;
  let known = null;
  // The sheet while it is open: what it is in, where it says what went wrong, and what it shows now.
  let sheet = null;
  let selectedUrl = "";

  function syncTopBadge(count) {
    const actions = document.querySelector(".topbar .top-actions");
    if (!actions) return;
    if (!badgeEl) {
      badgeEl = btn("", "button quiet theme-trigger", () => openModal(), "The phones that are connected");
      badgeEl.id = "rc-phone-pair-badge";
      badgeEl.dataset.labs = "";
      const anchor = document.getElementById("rc-studio-hub-wrap")?.nextSibling || actions.firstChild;
      actions.insertBefore(badgeEl, anchor);
    }
    badgeEl.hidden = count === 0;
    const name = `${count} phone${count === 1 ? "" : "s"}`;
    if (typeof globalThis.rcSetIconText === "function") globalThis.rcSetIconText(badgeEl, "phone", name, 13);
    else badgeEl.textContent = name;
  }

  /** Puts what a phone sent into the open chat. What is being written here stays in the box. */
  async function deliver({ prompt, auto_send: sends }) {
    if (!prompt) return;
    if (sends) await submitPromptText(prompt);
    else globalThis.putBack?.({ typed: prompt, images: [] });
  }

  const startLooking = () => { timer ??= setInterval(look, LOOK_EVERY_MS); };
  function stopLooking() {
    clearInterval(timer);
    timer = null;
  }

  function take(now) {
    known = now;
    syncTopBadge(phonesOf(now).length);
    draw(now);
    return now;
  }
  const phonesOf = (now) => (Array.isArray(now?.paired_devices) ? now.paired_devices : []);

  async function look() {
    // With a phone connected the person is away: its tasks come in also while nobody looks at this page.
    if (!token() || (document.hidden && !known?.active)) return;
    try {
      const now = take(await api("GET", "/api/phone-pair"));
      misses = 0;
      if (now.active || phonesOf(now).length > 0 || sheet) startLooking();
      else stopLooking();
      if (!now.active || !(Number(now.pending_prompts) > 0)) return;
      const { prompts } = await api("GET", "/api/phone-pair/inbox");
      for (const one of prompts || []) await deliver(one);
    } catch {
      // The next look may find the server again.
      misses += 1;
      if (misses >= MOST_MISSES) stopLooking();
    }
  }

  // ---- the sheet ----------------------------------------------------------------------------------------------------

  /** For a button of the sheet: what `work` answers is shown, and what went wrong stands under the code. */
  const act = (work) => async (b) => {
    const { wrong } = sheet;
    b.disabled = true;
    wrong.hidden = true;
    try {
      take(await work());
    } catch (error) {
      wrong.textContent = error.message;
      wrong.hidden = false;
    } finally {
      b.disabled = false;
    }
  };
  const makeCode = act(() => api("POST", "/api/phone-pair", {}));
  const without = (address) => act(async () => {
    await api("DELETE", address);
    return api("GET", "/api/phone-pair");
  });

  const PLACES = { lan: "Same Wi-Fi", loopback: "This computer", tailscale: "Tailscale" };
  const placeName = ({ kind, label }) => (/IPv4/.test(label) ? "Tailscale, by number" : PLACES[kind] ?? label);

  function qrImgSrc(pairUrl) {
    const tok = token();
    const qs = new URLSearchParams({ url: pairUrl });
    if (tok) qs.set("token", tok);
    return `/api/phone-pair/qr.svg?${qs.toString()}`;
  }

  function codeToScan(now, addresses) {
    const places = partOf("div", "rebot-mode-seg", ...addresses.map((one) => {
      const isChosen = one.pair_url === selectedUrl;
      const b = btn(placeName(one), isChosen ? "rebot-mode-opt is-active" : "rebot-mode-opt", () => {
        selectedUrl = one.pair_url;
        draw(now);
      }, one.host);
      b.setAttribute("aria-pressed", String(isChosen));
      return b;
    }));
    places.hidden = addresses.length < 2;
    const code = Object.assign(make("img", "rc-phone-code"), { width: 240, height: 240, alt: "The code to scan" });
    code.onerror = () => code.replaceWith(make("p", "sheet-wrong", "The code could not be drawn. Open the address below on your phone."));
    code.src = qrImgSrc(selectedUrl);
    return [
      make("p", null, "Point the camera of your phone at the code. It works once, within 5 minutes."), places, code, make("code", "sheet-address", selectedUrl),
      partOf("div", "sheet-actions", btn("New code", "button btn-xs", makeCode, "The one above stops working"), copyButton("Copy address", selectedUrl)),
    ];
  }

  function phoneCard(one) {
    return partOf("article", "rebot-card",
      partOf("div", "rebot-card-top", make("div", "rebot-card-title", one.label), btn("Disconnect", "button btn-xs", without(`/api/phone-pair/devices/${encodeURIComponent(one.id)}`))),
      make("div", "rebot-card-meta", `At ${one.remote_ip}`));
  }

  function draw(now) {
    if (!sheet) return;
    const addresses = Array.isArray(now.candidates) ? now.candidates : [];
    if (!addresses.some((one) => one.pair_url === selectedUrl)) selectedUrl = now.selected_url || addresses[0]?.pair_url || "";
    const phones = phonesOf(now);
    const hasCode = Boolean(now.active && now.ticket_active && selectedUrl);
    // Drawn again only when it changed: a button that has the focus keeps it.
    const shows = JSON.stringify([now.active, hasCode, selectedUrl, addresses, phones.map((one) => [one.id, one.label, one.remote_ip])]);
    if (shows === sheet.shows) return;
    sheet.shows = shows;
    const code = hasCode ? codeToScan(now, addresses) : [
      make("p", null, now.active ? "The code was used, or its time is up. Make a new one to connect one more phone." : "No phone can connect now."),
      partOf("div", "sheet-actions", btn("Make a code", "button primary", makeCode)),
    ];
    const list = phones.length === 0 ? make("p", null, "No phone is connected.") : partOf("div", "rebot-list", ...phones.map(phoneCard));
    const off = partOf("div", "sheet-actions", btn("Turn off", "button", without("/api/phone-pair"), "Disconnects every phone, and the code stops working"));
    off.hidden = !now.active;
    sheet.box.replaceChildren(
      make("p", null, "Your phone gets a small page of its own: try the app on it, and send tasks to this chat. It stays connected for up to an hour."),
      ...code, sheet.wrong, make("h3", null, "Connected phones"), list, off);
  }

  async function openModal() {
    const box = partOf("div", "sheet-form", make("p", null, "Loading…"));
    const wrong = make("p", "sheet-wrong");
    wrong.setAttribute("role", "alert");
    selectedUrl = "";
    openSheet("Connect a phone", box, { onClose: () => { sheet = null; } });
    sheet = { box, wrong, shows: "" };
    startLooking();
    try {
      take(await api("POST", "/api/phone-pair", {}));
      wrong.hidden = true;
    } catch (error) {
      wrong.textContent = error.message;
      draw({ active: false });
    }
  }

  function boot() {
    globalThis.RecodePhonePair = { openModal, refresh: look };
    setTimeout(look, 800);
  }

  // A labs feature: it starts when the labs switch is on (labs.js).
  const start = () => (globalThis.RecodeLabs ? globalThis.RecodeLabs.whenOn(boot) : boot());
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", start, { once: true });
  } else {
    start();
  }
})();

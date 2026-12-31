"use strict";
// The bar over the page in the Browser: the page as it is now, its size, and comments that the person writes on its parts
// and gives to the agent.
(() => {
  if (window.RecodeCoopBrowser) return;

  let streamWs = null;
  let annotateMode = false;
  /** The chats whose agent was paused here. */
  const paused = new Set();
  const chatNow = () => document.getElementById("state")?.dataset.chat ?? "";
  let viewport = { width: 1280, height: 800 };
  let size = "";
  let pins = []; // [{ num, x, y, element, comment }]
  let overlayEl = null;
  let barEl = null;
  let trayEl = null;

  function token() {
    try { return sessionStorage.getItem("recode-session-token") || ""; } catch { return ""; }
  }

  function authHeaders(isWrite) {
    const h = {};
    const t = token();
    if (t) h["Authorization"] = `Bearer ${t}`;
    if (isWrite) h["Content-Type"] = "application/json";
    return h;
  }

  async function api(path, method = "POST", body = null) {
    const opts = { method, credentials: "same-origin", headers: authHeaders(method !== "GET") };
    if (body !== null) opts.body = JSON.stringify(body);
    const res = await fetch(path, opts);
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.message || data.error || `HTTP ${res.status}`);
    return data;
  }

  function ensureStylesheet() {
    if (document.querySelector('link[href="/coop-browser.css"]')) return;
    const link = document.createElement("link");
    link.rel = "stylesheet";
    link.href = "/coop-browser.css";
    document.head.appendChild(link);
  }

  /** Says above the page what went wrong, or takes the last such sentence away. */
  const say = (text) => setBanner(document.getElementById("field-feedback"), text, "error");

  function toggleAgentPause() {
    const ctrl = window.RecodeSessionControl;
    const pause = !paused.delete(chatNow());
    if (pause) paused.add(chatNow());
    if (ctrl) {
      if (pause) ctrl.pause();
      else ctrl.resume();
    }
    // The browser may not have been started: then there is nothing in it to hold.
    void api("/api/field/action", "POST", { action: pause ? "pause" : "resume" }).catch(() => {});
  }

  /** Shows a picture of the page, with the size that it has. */
  function showPage(shot, size) {
    if (size?.width && size.height) viewport = { width: size.width, height: size.height };
    const img = document.getElementById("field-viewport");
    if (img && shot) {
      img.src = shot;
      img.hidden = false;
      const empty = document.getElementById("field-empty-stage");
      if (empty) empty.hidden = true;
    }
    renderPins();
  }

  function toggleStream() {
    say("");
    if (streamWs) {
      const old = streamWs;
      streamWs = null;
      old.close();
      return syncToolbar();
    }
    const tok = token();
    const proto = location.protocol === "https:" ? "wss:" : "ws:";
    const protocols = tok ? [`recode-v1r.${tok}`, `recode-v1.${tok}`] : ["recode-v1"];
    const ws = new WebSocket(`${proto}//${location.host}/api/field/stream`, protocols);
    streamWs = ws;
    let hasShown = false;
    ws.addEventListener("message", (ev) => {
      let msg = null;
      try { msg = JSON.parse(ev.data); } catch { return; }
      if (msg.type !== "frame") return;
      hasShown = true;
      showPage(msg.screenshot, msg.viewport);
    });
    ws.addEventListener("close", () => {
      // One that was ended by hand says nothing, and does not end the one after it.
      if (streamWs !== ws) return;
      streamWs = null;
      say(hasShown ? "The page is not shown live any more." : "The page is not shown live. Start the browser first.");
      syncToolbar();
    });
    syncToolbar();
  }

  async function setViewportPreset(preset) {
    say("");
    try {
      const snap = await api("/api/field/viewport", "POST", { preset });
      size = preset;
      showPage(snap.screenshot, snap.viewport);
      syncToolbar();
    } catch (error) {
      say(error.message);
    }
  }

  const share = (part, whole) => `${(part / whole) * 100}%`;

  function renderPins() {
    if (!overlayEl) return;
    overlayEl.replaceChildren();
    overlayEl.classList.toggle("is-active", annotateMode);
    for (const pin of pins) {
      const rect = pin.element?.rect;
      if (rect && rect.width > 0 && rect.height > 0) {
        const box = partOf("div", "rc-coop-rect");
        Object.assign(box.style, { left: share(rect.x, viewport.width), top: share(rect.y, viewport.height), width: share(rect.width, viewport.width), height: share(rect.height, viewport.height) });
        overlayEl.append(box);
      }
      const badge = partOf("div", "rc-coop-pin", String(pin.num));
      Object.assign(badge.style, { left: share(pin.x, viewport.width), top: share(pin.y, viewport.height) });
      badge.title = `${pin.element?.selector || "point"}: ${pin.comment}`;
      overlayEl.append(badge);
    }
    renderTray();
  }

  function renderTray() {
    if (!trayEl) return;
    trayEl.hidden = !annotateMode && pins.length === 0;
    if (pins.length === 0) return trayEl.replaceChildren(textIn("small", "Click a part of the page to write a comment on it."));
    const rows = pins.map((pin) => {
      const comment = textField({ value: pin.comment, placeholder: "Make it green" });
      comment.addEventListener("input", () => { pin.comment = comment.value; });
      const where = pin.element?.selector || `(${Math.round(pin.x)}, ${Math.round(pin.y)})`;
      return partOf("div", "field-with-button", sheetField(`${pin.num}. What should change here?`, comment, where), btn("Remove", "button", () => {
        pins = pins.filter((one) => one !== pin);
        pins.forEach((one, at) => { one.num = at + 1; });
        renderPins();
      }));
    });
    trayEl.replaceChildren(...rows, partOf("div", "sheet-actions",
      btn("Remove all", "button", () => { pins = []; renderPins(); }),
      btn("Add to the message", "button primary", addToMessage, "The message goes out when you send it")));
  }

  /** Puts the comments before what is written in the message box, and shows the box. */
  function addToMessage() {
    const first = pins[0].element || {};
    const lines = [
      `UI Annotations from Co-op Live Browser (${first.url || "active page"} · viewport ${viewport.width}x${viewport.height}):`,
      "",
    ];
    for (const pin of pins) {
      const el = pin.element || {};
      const st = el.styles || {};
      const rect = el.rect ? `${el.rect.width}x${el.rect.height} at (${el.rect.x},${el.rect.y})` : "";
      lines.push(
        `### Pin #${pin.num}: \`${el.selector || "point"}\``,
        `- **Comment:** ${pin.comment.trim() || "Inspect and refine this element"}`,
        el.text ? `- **Text:** "${el.text}"` : "",
        rect ? `- **Box:** ${rect}` : "",
        st.fontSize ? `- **Styles:** font ${st.fontSize} ${st.fontWeight || ""}, color ${st.color}, bg ${st.backgroundColor}, display ${st.display}` : "",
        "",
      );
    }
    const box = document.getElementById("prompt");
    if (!box) return;
    box.value = `${lines.filter((l) => l !== "").join("\n")}\n\n${box.value || ""}`;
    box.dispatchEvent(new Event("input", { bubbles: true }));
    pins = [];
    annotateMode = false;
    syncToolbar();
    renderPins();
    switchView("session");
    box.focus();
  }

  async function handleAnnotateClick(event) {
    if (!annotateMode) return;
    event.preventDefault();
    event.stopPropagation();
    const img = document.getElementById("field-viewport");
    const wrap = document.getElementById("field-viewport-wrap");
    const target = img && !img.hidden ? img : wrap;
    if (!target) return;
    const rect = target.getBoundingClientRect();
    if (!rect.width || !rect.height) return;
    const x = Math.max(0, Math.min(viewport.width, ((event.clientX - rect.left) / rect.width) * viewport.width));
    const y = Math.max(0, Math.min(viewport.height, ((event.clientY - rect.top) / rect.height) * viewport.height));
    let element = null;
    try {
      const res = await api("/api/field/inspect-point", "POST", { x, y });
      element = res.element || null;
    } catch {
      element = { selector: `point(${Math.round(x)}, ${Math.round(y)})`, rect: { x, y, width: 24, height: 24 } };
    }
    pins.push({ num: pins.length + 1, x, y, element, comment: "" });
    renderPins();
    [...(trayEl?.querySelectorAll("input") ?? [])].at(-1)?.focus();
  }

  function toggleAnnotate() {
    annotateMode = !annotateMode;
    syncToolbar();
    renderPins();
  }

  function btn(name, cls, onClick, title = "") {
    const b = partOf("button", cls, name);
    b.type = "button";
    if (title) b.title = title;
    b.addEventListener("click", () => onClick());
    return b;
  }

  const SIZES = [["desktop", "Desktop", "1280 by 800"], ["tablet", "Tablet", "768 by 1024"], ["mobile", "Phone", "390 by 844"]];

  function syncToolbar() {
    if (!barEl) return;
    const press = (at, isOn) => barEl.querySelector(at).setAttribute("aria-pressed", String(isOn));
    press('[data-coop="stream"]', streamWs !== null);
    press('[data-coop="annotate"]', annotateMode);
    for (const [preset] of SIZES) {
      press(`[data-vp="${preset}"]`, preset === size);
      barEl.querySelector(`[data-vp="${preset}"]`).classList.toggle("is-active", preset === size);
    }
  }

  function mountUi() {
    const wrap = document.getElementById("field-viewport-wrap");
    if (!wrap || document.getElementById("rc-coop-bar")) return;
    ensureStylesheet();

    const live = btn("Show it live", "button btn-xs", toggleStream, "The picture follows what happens in the page");
    live.dataset.coop = "stream";
    const comment = btn("Comment on the page", "button btn-xs", toggleAnnotate, "Click a part of it and write what should change");
    comment.dataset.coop = "annotate";
    const sizes = SIZES.map(([preset, name, about]) => {
      const b = btn(name, "rebot-mode-opt", () => void setViewportPreset(preset), about);
      b.dataset.vp = preset;
      return b;
    });
    barEl = partOf("div", "rc-coop-bar", live, comment, partOf("div", "rebot-mode-seg", ...sizes));
    barEl.id = "rc-coop-bar";

    wrap.classList.add("rc-coop-stage-host");
    overlayEl = partOf("div", "rc-coop-overlay");
    overlayEl.addEventListener("click", (ev) => void handleAnnotateClick(ev));
    wrap.append(overlayEl);

    trayEl = partOf("div", "rc-coop-tray");
    trayEl.hidden = true;

    wrap.insertAdjacentElement("beforebegin", barEl);
    wrap.insertAdjacentElement("afterend", trayEl);
    syncToolbar();
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", mountUi);
  } else {
    mountUi();
  }

  window.RecodeCoopBrowser = { toggleStream, toggleAnnotate, toggleAgentPause, setViewportPreset, getPins: () => pins.slice() };
})();

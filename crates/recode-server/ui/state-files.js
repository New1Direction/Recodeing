"use strict";
// The way out of a damaged state file, in one place for every feature that keeps one: a strip under
// the top bar names the file and offers to set it aside. Nothing is renamed before the person clicks.
//
// Limits: damage is looked for when the page opens, when the person comes back to it, and after a
// request that the server could not carry out. A feature shows its fresh start after a reload.
(() => {
  const plainFetch = window.fetch.bind(window);

  async function api(method, path, body) {
    const headers = {};
    let token = "";
    try { token = sessionStorage.getItem("recode-session-token") || ""; } catch { /* no storage */ }
    if (token) headers.Authorization = `Bearer ${token}`;
    if (body !== undefined) headers["Content-Type"] = "application/json";
    const res = await plainFetch(path, {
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
    if (text) el.textContent = String(text);
    return el;
  }

  function button(label, onClick) {
    const el = make("button", "button secondary btn-xs", label);
    el.type = "button";
    el.addEventListener("click", onClick);
    return el;
  }

  /** The strip, made when it is first needed. */
  let strip = null;
  function mount() {
    if (strip) return strip;
    strip = make("div", "models-banner error");
    strip.id = "state-files-strip";
    strip.setAttribute("role", "alert");
    document.querySelector(".topbar")?.after(strip);
    return strip;
  }

  /** What was set aside stays in view until the page is loaded again. */
  const done = new Map();

  function row({ file, what, message }) {
    const el = make("div", "state-file-row");
    const text = make("p", null, `${message} It holds ${what}.`);
    const hint = make("p", null, "Set aside, it stays beside the old place under a dated name, and Recodeing starts with an empty one.");
    const act = button("Set aside and start fresh", async () => {
      act.disabled = true;
      try {
        const { moved_to } = await api("POST", "/api/state-files/set-aside", { file });
        done.set(file, `Set aside as ${moved_to}. Reload the page to start fresh.`);
      } catch (error) {
        hint.textContent = `It was not set aside: ${error.message}`;
        act.disabled = false;
        return;
      }
      await check();
    });
    el.append(text, hint, act);
    return el;
  }

  function show(damaged) {
    if (!damaged.length && !done.size) {
      if (strip) strip.hidden = true;
      return;
    }
    const rows = [...done.values()].map((text) => make("p", null, text));
    if (done.size) rows.push(button("Reload", () => window.location.reload()));
    const box = mount();
    box.replaceChildren(...damaged.map(row), ...rows);
    box.hidden = false;
  }

  let running = null;
  function check() {
    running ??= api("GET", "/api/state-files")
      .then((data) => show(Array.isArray(data.damaged) ? data.damaged : []))
      // Without an answer nothing is known, so what is shown stays.
      .catch(() => {})
      .finally(() => { running = null; });
    return running;
  }

  window.fetch = async (...request) => {
    const response = await plainFetch(...request);
    if (response.status === 500) void check();
    return response;
  };
  window.addEventListener("focus", () => void check());
  globalThis.RecodeStateFiles = { check };
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", () => void check(), { once: true });
  else void check();
})();

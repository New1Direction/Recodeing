"use strict";
// The labs switch on the page. The server holds the choice and refuses the labs routes while it
// is off (src/labs.rs); this file shows the switch on the Labs page and keeps the labs features'
// buttons off the page until it is on.
//
// A labs feature's script starts through RecodeLabs.whenOn(start). An element with a `data-labs`
// attribute is shown only while <html data-labs="on"> (dashboard.css).
//
// Limits: with no server to ask (the browser preview), the switch stays off and says why. A
// feature that has started keeps its scripts running after the switch goes off; its buttons are
// hidden and its routes refuse.
(() => {
  const TOKEN_KEY = "recode-session-token";
  const waiting = [];
  let enabled = false;

  const token = () => {
    try { return sessionStorage.getItem(TOKEN_KEY) || ""; } catch { return ""; }
  };

  async function call(method, body) {
    const headers = {};
    const held = token();
    if (held) headers.Authorization = `Bearer ${held}`;
    if (body) headers["Content-Type"] = "application/json";
    const response = await fetch("/api/labs", {
      method,
      credentials: "same-origin",
      headers,
      body: body ? JSON.stringify(body) : undefined,
    });
    const data = await response.json().catch(() => ({}));
    if (!response.ok || typeof data.enabled !== "boolean") {
      throw new Error(data.message || "The labs switch needs the recode server, and it did not answer.");
    }
    return data;
  }

  function listFeatures(features) {
    const list = document.getElementById("labs-switch-list");
    if (!list || list.childElementCount) return;
    for (const feature of features || []) {
      const item = document.createElement("li");
      const name = document.createElement("strong");
      name.textContent = feature.name;
      item.append(name, ` ${feature.limit}`);
      list.append(item);
    }
  }

  function say(message) {
    const note = document.getElementById("labs-switch-note");
    if (!note) return;
    note.textContent = message || "";
    note.hidden = !message;
  }

  function show(state) {
    enabled = Boolean(state.enabled);
    document.documentElement.dataset.labs = enabled ? "on" : "off";
    const box = document.getElementById("labs-switch");
    if (box) {
      box.checked = enabled;
      box.disabled = Boolean(state.set_for_this_run || state.not_built);
    }
    const badge = document.getElementById("labs-switch-state");
    if (badge) badge.textContent = enabled ? "On" : "Off";
    listFeatures(state.features);
    const fixed = state.set_for_this_run ? "RECODE_LABS is set for this run, so the switch cannot change it here." : "";
    say(state.not_built || fixed);
    while (enabled && waiting.length) waiting.shift()();
  }

  /** Runs `start` once labs is on: now, or when the switch is turned on. */
  function whenOn(start) {
    if (enabled) start();
    else waiting.push(start);
  }

  async function choose(next) {
    try {
      show(await call("POST", { enabled: next }));
    } catch (error) {
      const box = document.getElementById("labs-switch");
      if (box) box.checked = enabled;
      say(error.message);
    }
  }

  async function boot() {
    document.getElementById("labs-switch")?.addEventListener("change", (event) => {
      void choose(event.target.checked);
    });
    try {
      show(await call("GET"));
    } catch (error) {
      document.documentElement.dataset.labs = "off";
      say(error.message);
    }
  }

  globalThis.RecodeLabs = { whenOn, isOn: () => enabled };
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else void boot();
})();

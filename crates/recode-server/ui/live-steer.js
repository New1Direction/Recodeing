"use strict";
// Compact Live Command Stream Strip & Programmatic Mid-Turn Steering API (`live-steer.js`).
// Zero idle HTTP polling: watches `#state` / `#cut` via MutationObserver and polls
// `/api/tools/stream` ONLY while an active turn is running. Appears above `#composer` ONLY when a
// foreground shell command is actively executing (no duplicate text box, no layout jump on normal
// turns; mid-turn steering lives directly in `#composer`).
(() => {
  const SESSION_TOKEN_KEY = "recode-session-token";
  let dockEl = null;
  let termBodyEl = null;
  let cmdLabelEl = null;
  let statusBadgeEl = null;
  let toggleBtnEl = null;
  let expanded = false;
  let currentRunSeq = 0;
  let lastLineSeq = 0;
  let pollTimer = null;
  let pollBusy = false;
  let polledChat = "";

  function token() {
    try {
      return sessionStorage.getItem(SESSION_TOKEN_KEY) || "";
    } catch {
      return "";
    }
  }

  function el(tag, cls, text) {
    const node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  /** The chat on the screen, whose agent runs the command. */
  const chatOnScreen = () => document.getElementById("state")?.dataset?.chat || "";

  async function apiGet(path) {
    const headers = {};
    const tok = token();
    if (tok) headers.Authorization = `Bearer ${tok}`;
    if (polledChat) headers["x-recode-chat"] = polledChat;
    const res = await fetch(path, { headers, credentials: "same-origin" });
    if (!res.ok) return null;
    return res.json();
  }

  function isTurnWorking() {
    const stateEl = document.getElementById("state");
    if (stateEl && !stateEl.classList.contains("is-idle")) {
      const txt = (stateEl.textContent || "").toLowerCase();
      if (/working|running|thinking|streaming/.test(txt)) return true;
    }
    const statusEl = document.getElementById("status-label");
    if (statusEl && /working|running|thinking/i.test(statusEl.textContent || "")) {
      return true;
    }
    const stopBtn = document.getElementById("cut");
    if (stopBtn && !stopBtn.hidden && !stopBtn.disabled) {
      return true;
    }
    return false;
  }

  function dispatchSteer(rawText, deliveryMode) {
    const text = String(rawText || "").trim();
    if (!text) return false;
    const promptEl = document.getElementById("prompt");
    const deliveryEl = document.getElementById("delivery");
    const composerEl = document.getElementById("composer");
    if (!promptEl || !composerEl) return false;
    if (deliveryEl) {
      deliveryEl.value = deliveryMode === "line_up" ? "line_up" : "punch_in";
    }
    promptEl.value = text;
    promptEl.dispatchEvent(new Event("input", { bubbles: true }));
    if (typeof composerEl.requestSubmit === "function") {
      composerEl.requestSubmit();
    } else {
      composerEl.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    }
    return true;
  }

  function ensureDock() {
    if (dockEl && dockEl.isConnected) return dockEl;
    const composer = document.getElementById("composer");
    if (!composer || !composer.parentElement) return null;

    dockEl = el("section", "rc-live-steer-dock");
    dockEl.id = "rc-live-steer-dock";
    dockEl.hidden = true;

    const topBar = el("div", "rc-live-steer-head");
    const leftGroup = el("div", "rc-live-steer-title");
    statusBadgeEl = el("span", "rc-live-pill is-running", "Running");
    cmdLabelEl = el("code", "rc-live-cmd", "");
    leftGroup.append(statusBadgeEl, cmdLabelEl);

    const rightGroup = el("div", "rc-live-steer-actions");
    toggleBtnEl = el("button", "rc-mini-btn", "Output");
    toggleBtnEl.type = "button";
    toggleBtnEl.addEventListener("click", () => {
      expanded = !expanded;
      if (termBodyEl) termBodyEl.hidden = !expanded || termBodyEl.childElementCount === 0;
      toggleBtnEl.textContent = expanded ? "Hide output" : "Output";
    });
    rightGroup.append(toggleBtnEl);
    topBar.append(leftGroup, rightGroup);

    termBodyEl = el("div", "rc-live-term-body");
    termBodyEl.hidden = true;

    dockEl.append(topBar, termBodyEl);
    composer.parentElement.insertBefore(dockEl, composer);
    return dockEl;
  }

  function appendLines(lines) {
    if (!termBodyEl || !Array.isArray(lines) || lines.length === 0) return;
    for (const item of lines) {
      if (!item || typeof item.text !== "string") continue;
      if (typeof item.seq === "number" && item.seq <= lastLineSeq) continue;
      if (typeof item.seq === "number") lastLineSeq = item.seq;
      const row = el(
        "div",
        `rc-live-term-line ${item.stream === "stderr" ? "is-stderr" : "is-stdout"}`,
        item.text,
      );
      termBodyEl.append(row);
      while (termBodyEl.childElementCount > 80) {
        termBodyEl.firstElementChild?.remove();
      }
    }
    if (expanded && termBodyEl.childElementCount > 0) {
      termBodyEl.hidden = false;
      termBodyEl.scrollTop = termBodyEl.scrollHeight;
    }
  }

  function stopPolling() {
    if (pollTimer) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
    if (dockEl) dockEl.hidden = true;
  }

  async function pollStream() {
    if (pollBusy || document.hidden) return;
    if (!isTurnWorking()) {
      stopPolling();
      return;
    }
    const dock = ensureDock();
    if (!dock) return;

    pollBusy = true;
    const chat = polledChat;
    try {
      const snap = await apiGet(`/api/tools/stream?after_seq=${currentRunSeq ? lastLineSeq : 0}`).catch(
        () => null,
      );
      if (chat !== polledChat) return;
      const cmdRunning = Boolean(snap && snap.active && snap.running && snap.command);
      if (!cmdRunning) {
        dock.hidden = true;
        return;
      }

      if (snap.run_seq !== currentRunSeq) {
        currentRunSeq = snap.run_seq;
        lastLineSeq = 0;
        if (termBodyEl) {
          termBodyEl.replaceChildren();
          termBodyEl.hidden = true;
        }
        const full = await apiGet("/api/tools/stream?after_seq=0").catch(() => null);
        if (chat !== polledChat) return;
        if (full && Array.isArray(full.lines)) appendLines(full.lines);
      } else if (Array.isArray(snap.lines) && snap.lines.length > 0) {
        appendLines(snap.lines);
      }

      const secs = ((snap.elapsed_ms || 0) / 1000).toFixed(1);
      const shortCmd = String(snap.command || "").slice(0, 78);
      if (cmdLabelEl) cmdLabelEl.textContent = `$ ${shortCmd} · ${secs}s`;
      if (statusBadgeEl) {
        statusBadgeEl.textContent = "Running";
        statusBadgeEl.className = "rc-live-pill is-running";
      }
      if (toggleBtnEl) {
        toggleBtnEl.hidden = !termBodyEl || termBodyEl.childElementCount === 0;
      }
      dock.hidden = false;
    } finally {
      pollBusy = false;
      if (chat !== polledChat) void pollStream();
    }
  }

  function syncPollingState() {
    if (polledChat !== chatOnScreen()) {
      polledChat = chatOnScreen();
      currentRunSeq = lastLineSeq = 0;
      termBodyEl?.replaceChildren();
      if (dockEl) dockEl.hidden = true;
    }
    if (document.hidden || !isTurnWorking()) {
      stopPolling();
      return;
    }
    if (!pollTimer) {
      void pollStream();
      pollTimer = setInterval(() => {
        void pollStream();
      }, 400);
    }
  }

  function boot() {
    if (typeof MutationObserver !== "undefined") {
      const obs = new MutationObserver(() => syncPollingState());
      for (const id of ["state", "cut", "status-label"]) {
        const node = document.getElementById(id);
        if (node) {
          obs.observe(node, {
            attributes: true,
            childList: true,
            characterData: true,
            subtree: true,
          });
        }
      }
    }
    document.addEventListener("visibilitychange", syncPollingState);
    syncPollingState();
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", boot, { once: true });
  } else {
    boot();
  }

  window.RecodeLiveSteer = {
    steerNow: (text) => dispatchSteer(text, "punch_in"),
    queueNext: (text) => dispatchSteer(text, "line_up"),
    refresh: pollStream,
  };
})();

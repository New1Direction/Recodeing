"use strict";
// Live Tool Output Streaming Terminal & Mid-Turn Steering HUD (`live-steer.js`).
// Displays real-time redacted stdout/stderr lines from `/api/tools/stream` while foreground
// commands run, and provides 1-click mid-turn steering (`punch_in` vs `line_up`) without
// hard-killing the running turn.
(() => {
  const SESSION_TOKEN_KEY = "recode-session-token";
  let dockEl = null;
  let termBodyEl = null;
  let cmdLabelEl = null;
  let statusBadgeEl = null;
  let steerInputEl = null;
  let modeSelect = "punch_in";
  let collapsed = false;
  let currentRunSeq = 0;
  let lastLineSeq = 0;
  let pollTimer = null;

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

  async function apiGet(path) {
    const headers = {};
    const tok = token();
    if (tok) headers.Authorization = `Bearer ${tok}`;
    const res = await fetch(path, { headers, credentials: "same-origin" });
    if (!res.ok) return null;
    return res.json();
  }

  function isTurnWorking() {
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
    statusBadgeEl = el("span", "rc-live-pill is-running", "● Live");
    cmdLabelEl = el("code", "rc-live-cmd", "Agent working…");
    leftGroup.append(statusBadgeEl, cmdLabelEl);

    const rightGroup = el("div", "rc-live-steer-actions");
    const toggleBtn = el("button", "rc-mini-btn", "▾ Output");
    toggleBtn.type = "button";
    toggleBtn.addEventListener("click", () => {
      collapsed = !collapsed;
      if (termBodyEl) termBodyEl.hidden = collapsed || termBodyEl.childElementCount === 0;
      toggleBtn.textContent = collapsed ? "▸ Output" : "▾ Output";
    });

    const bakeBtn = el("button", "rc-mini-btn", "2x Compare");
    if (typeof globalThis.rcSetIconText === "function") {
      globalThis.rcSetIconText(bakeBtn, "split", "2x Compare", 12);
    }
    bakeBtn.type = "button";
    bakeBtn.title = "Fork a 2x side-by-side parallel model bake-off";
    bakeBtn.addEventListener("click", () => {
      window.RecodeBakeoff?.openModal("");
    });

    rightGroup.append(bakeBtn, toggleBtn);
    topBar.append(leftGroup, rightGroup);

    termBodyEl = el("div", "rc-live-term-body");
    termBodyEl.hidden = true;

    // Mid-turn steer bar
    const steerRow = el("div", "rc-live-steer-bar");
    const modeBtn = el("button", "rc-steer-mode-btn", "Steer Now");
    if (typeof globalThis.rcSetIconText === "function") {
      globalThis.rcSetIconText(modeBtn, "bolt", "Steer Now", 12);
    }
    modeBtn.type = "button";
    modeBtn.title = "Toggle between injecting before the next step (punch_in) or queueing after turn (line_up)";
    modeBtn.addEventListener("click", () => {
      modeSelect = modeSelect === "punch_in" ? "line_up" : "punch_in";
      const nextText = modeSelect === "punch_in" ? "Steer Now" : "Queue Next";
      const nextIco = modeSelect === "punch_in" ? "bolt" : "clock";
      if (typeof globalThis.rcSetIconText === "function") {
        globalThis.rcSetIconText(modeBtn, nextIco, nextText, 12);
      } else {
        modeBtn.textContent = nextText;
      }
      modeBtn.classList.toggle("is-queue", modeSelect === "line_up");
    });

    steerInputEl = el("input", "rc-steer-input");
    steerInputEl.type = "text";
    steerInputEl.placeholder = "Nudge the running turn without stopping (e.g. 'skip slow integration tests')…";

    const sendSteerBtn = el("button", "rc-steer-send-btn", "↳ Send");
    sendSteerBtn.type = "button";
    const submitSteer = () => {
      if (!steerInputEl) return;
      const val = steerInputEl.value.trim();
      if (!val) return;
      if (dispatchSteer(val, modeSelect)) {
        steerInputEl.value = "";
      }
    };
    sendSteerBtn.addEventListener("click", submitSteer);
    steerInputEl.addEventListener("keydown", (e) => {
      if (e.key === "Enter") {
        e.preventDefault();
        submitSteer();
      }
    });

    steerRow.append(modeBtn, steerInputEl, sendSteerBtn);

    const chipsRow = el("div", "rc-steer-chips");
    for (const [label, prompt] of [
      ["↳ Skip slow tests", "Skip slow integration tests for now and focus on fast unit checks."],
      ["↳ Minimal surgical diff", "Keep the diff minimal and surgical—avoid unrelated refactors."],
      ["↳ Verify & wrap up", "Run the verification check now and summarize what changed."],
    ]) {
      const chip = el("button", "rc-steer-chip", label);
      chip.type = "button";
      chip.addEventListener("click", () => {
        dispatchSteer(prompt, "punch_in");
      });
      chipsRow.append(chip);
    }

    dockEl.append(topBar, termBodyEl, steerRow, chipsRow);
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
    if (!collapsed && termBodyEl.childElementCount > 0) {
      termBodyEl.hidden = false;
      termBodyEl.scrollTop = termBodyEl.scrollHeight;
    }
  }

  async function pollStream() {
    const working = isTurnWorking();
    const dock = ensureDock();
    if (!dock) return;

    const snap = await apiGet(`/api/tools/stream?after_seq=${currentRunSeq ? lastLineSeq : 0}`).catch(
      () => null,
    );
    const cmdRunning = Boolean(snap && snap.active && snap.running);

    if (!working && !cmdRunning) {
      dock.hidden = true;
      return;
    }

    dock.hidden = false;
    if (snap && snap.active && snap.run_seq) {
      if (snap.run_seq !== currentRunSeq) {
        currentRunSeq = snap.run_seq;
        lastLineSeq = 0;
        if (termBodyEl) termBodyEl.replaceChildren();
        // Reload all lines for the fresh run_seq if after_seq filtered them
        const full = await apiGet("/api/tools/stream?after_seq=0").catch(() => null);
        if (full && Array.isArray(full.lines)) appendLines(full.lines);
      } else if (Array.isArray(snap.lines) && snap.lines.length > 0) {
        appendLines(snap.lines);
      }
      const secs = ((snap.elapsed_ms || 0) / 1000).toFixed(1);
      const shortCmd = String(snap.command || "").slice(0, 76);
      if (cmdLabelEl) {
        cmdLabelEl.textContent = snap.running
          ? `$ ${shortCmd} · ${secs}s`
          : `$ ${shortCmd} · exit ${snap.exit_code ?? 0} (${secs}s)`;
      }
      if (statusBadgeEl) {
        statusBadgeEl.textContent = snap.running ? "● Running tool" : "✓ Tool finished";
        statusBadgeEl.className = `rc-live-pill ${snap.running ? "is-running" : "is-done"}`;
      }
    } else {
      if (cmdLabelEl) cmdLabelEl.textContent = "Agent thinking & planning…";
      if (statusBadgeEl) {
        statusBadgeEl.textContent = "● Active turn";
        statusBadgeEl.className = "rc-live-pill is-running";
      }
    }
  }

  function startLoop() {
    if (pollTimer) clearInterval(pollTimer);
    pollTimer = setInterval(() => {
      void pollStream();
    }, 320);
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", startLoop);
  } else {
    startLoop();
  }

  window.RecodeLiveSteer = {
    steerNow: (text) => dispatchSteer(text, "punch_in"),
    queueNext: (text) => dispatchSteer(text, "line_up"),
    refresh: pollStream,
  };
})();

"use strict";
// Recodeing Pocket Remote (`/mobile` on the paired Phone Bridge).
// Pure DOM construction, thumb-first live controls, mobile `/app-preview/` launcher,
// 1-tap Behavioral Pins verification, and prompt dispatch to Mac Chat or a remote agent.
(() => {
  function make(tag, cls, text) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text !== undefined && text !== null) el.textContent = String(text);
    return el;
  }

  async function api(method, path, body) {
    const headers = {};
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

  let statusEl = null;
  let pulseMetaEl = null;
  let previewLinkEl = null;
  let sharedLinkEl = null;
  let feedbackEl = null;

  /** The status line. What the Mac could not read is "unknown", never zero. */
  function pulseLine(p) {
    const counted = (n, what) => (n == null ? `${what} unknown` : `${n} ${what}`);
    return [
      p.project_name || "project unknown",
      p.branch || "branch unknown",
      p.changed_files == null ? "changed files unknown" : `${p.changed_files} changed`,
      counted(p.orbs_count, "remote agents"),
      counted(p.pins_count, "pins"),
      counted(p.runtime_errors, "runtime errors"),
    ].join(" · ");
  }

  /** What to say about a check of the pins, as `/api/pins/verify` answered it. */
  function pinsLine({ ok, total, passed }) {
    const text = total === 0
      ? "No Behavioral Pins configured yet."
      : `Pins verified: ${passed}/${total} passed.`;
    return { good: ok === true, text };
  }

  async function refreshPulse() {
    try {
      const p = await api("GET", "/remote-api/pulse");
      if (statusEl) statusEl.textContent = `● ${p.device_label || "Paired"}`;
      if (pulseMetaEl) {
        pulseMetaEl.textContent = pulseLine(p);
      }
      if (previewLinkEl) {
        previewLinkEl.hidden = false;
        previewLinkEl.textContent = p.has_web_app
          ? "Open Live App on Phone"
          : "Preview Workspace HTML";
      }
      if (sharedLinkEl) {
        if (p.shared_room && p.shared_room.token) {
          sharedLinkEl.hidden = false;
          sharedLinkEl.href = `/shared/${encodeURIComponent(p.shared_room.token)}`;
        } else {
          sharedLinkEl.hidden = true;
        }
      }
    } catch (err) {
      if (statusEl) statusEl.textContent = "Disconnected";
      if (feedbackEl) feedbackEl.textContent = err.message;
    }
  }

  function mount() {
    const root = document.getElementById("remote-root");
    if (!root) return;
    root.replaceChildren();

    const top = make("header", "top");
    const title = make("strong", null, "Recodeing Pocket Remote");
    statusEl = make("span", "pill", "● Connecting…");
    top.append(title, statusEl);

    const pulseCard = make("section", "card");
    pulseCard.append(make("h2", null, "Live Mac Workspace"));
    pulseMetaEl = make("p", "stat", "Loading workspace status…");
    const actionsRow = make("div", "row");
    previewLinkEl = make("a", "btn primary", "Open Live App on Phone");
    previewLinkEl.href = "/app-preview/";
    sharedLinkEl = make("a", "btn", "Open Shared Room");
    sharedLinkEl.hidden = true;
    const pinsBtn = make("button", "btn", "Run Pins");
    pinsBtn.type = "button";
    actionsRow.append(previewLinkEl, pinsBtn, sharedLinkEl);
    pulseCard.append(pulseMetaEl, actionsRow);

    const promptCard = make("section", "card");
    promptCard.append(make("h2", null, "Send a task or start a remote agent"));
    const input = make("textarea");
    input.placeholder = "Describe a change, dictate with iOS/Android mic, or start a remote agent…";
    const sendRow = make("div", "row");
    sendRow.style.marginTop = "10px";
    const sendMacBtn = make("button", "btn primary", "Send to Mac Chat →");
    sendMacBtn.type = "button";
    const sendOrbBtn = make("button", "btn", "Start remote agent");
    sendOrbBtn.type = "button";
    sendRow.append(sendMacBtn, sendOrbBtn);
    feedbackEl = make("p", "stat", "");
    promptCard.append(input, sendRow, feedbackEl);

    async function dispatch(mode) {
      const text = input.value.trim();
      if (!text) return;
      sendMacBtn.disabled = true;
      sendOrbBtn.disabled = true;
      try {
        await api("POST", "/remote-api/prompt", {
          prompt: text,
          mode,
          auto_send: true,
        });
        input.value = "";
        feedbackEl.className = "stat ok";
        feedbackEl.textContent = mode === "orb"
          ? "✓ Your Mac is starting the remote agent. The dashboard shows how it goes."
          : "✓ Delivered to your Mac conversation.";
        await refreshPulse();
      } catch (err) {
        feedbackEl.className = "stat err";
        feedbackEl.textContent = `Failed: ${err.message}`;
      } finally {
        sendMacBtn.disabled = false;
        sendOrbBtn.disabled = false;
      }
    }

    sendMacBtn.addEventListener("click", () => dispatch("mac_chat"));
    sendOrbBtn.addEventListener("click", () => dispatch("orb"));

    pinsBtn.addEventListener("click", async () => {
      pinsBtn.disabled = true;
      feedbackEl.className = "stat";
      feedbackEl.textContent = "Verifying Behavioral Pins…";
      try {
        const res = await api("POST", "/remote-api/pins-verify", {});
        if (res.error) throw new Error(res.message || res.error);
        const { good, text } = pinsLine(res);
        feedbackEl.className = good ? "stat ok" : "stat err";
        feedbackEl.textContent = text;
      } catch (err) {
        feedbackEl.className = "stat err";
        feedbackEl.textContent = `Pin check failed: ${err.message}`;
      } finally {
        pinsBtn.disabled = false;
      }
    });

    root.append(top, pulseCard, promptCard);
    refreshPulse();
    setInterval(refreshPulse, 4000);
  }

  globalThis.RecodePhoneRemote = { pulseLine, pinsLine };

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", mount, { once: true });
  } else {
    mount();
  }
})();

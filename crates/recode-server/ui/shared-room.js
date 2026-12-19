"use strict";
// Standalone capability-scoped Multiplayer Guest & Teammate view (`/shared/{token}`).
// Streams live SSE thread updates, renders the 5-chapter Commit-Range File Tour, and lets
// teammates post anchored line comments and co-steering prompts. Pure DOM construction only.
(() => {
  const parts = location.pathname.split("/").filter(Boolean);
  const roomToken = parts[parts.length - 1] || "";
  const NAME_KEY = "recode.mp.guest_name";

  function getGuestName() {
    try { return localStorage.getItem(NAME_KEY) || "Teammate"; } catch { return "Teammate"; }
  }
  function setGuestName(v) {
    try { localStorage.setItem(NAME_KEY, v); } catch {}
  }

  function make(tag, cls, text) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text !== undefined && text !== null) el.textContent = String(text);
    return el;
  }

  function btn(label, cls, onClick) {
    const b = make("button", cls || "button quiet btn-xs", label);
    b.type = "button";
    if (onClick) b.addEventListener("click", () => onClick(b));
    return b;
  }

  async function pubApi(method, suffix, body) {
    const res = await fetch(`/api/multiplayer/public/${encodeURIComponent(roomToken)}${suffix}`, {
      method,
      headers: body !== undefined ? { "Content-Type": "application/json" } : {},
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.message || `HTTP ${res.status}`);
    return data;
  }

  let roomState = null;
  let activeStep = 0;

  async function refreshRoom() {
    const root = document.getElementById("mp-shared-root");
    if (!root) return;
    try {
      roomState = await pubApi("GET", "");
      renderRoom(root);
    } catch (e) {
      root.replaceChildren(make("div", "rebot-empty", `Room unavailable: ${e.message}`));
    }
  }

  function renderRoom(root) {
    root.replaceChildren();
    if (!roomState) return;

    const head = make("header", "mp-room-header");
    const titleWrap = make("div");
    titleWrap.append(
      make("h1", "mp-room-title", roomState.title || "Shared Thread"),
      make("div", "rebot-card-meta", `Project: ${roomState.project_name} · Tour range: ${roomState.range} · Role: ${roomState.permission}`),
    );

    const peerWrap = make("div", "mp-peer-bar");
    for (const p of roomState.peers || []) {
      peerWrap.append(make("span", "orb-driver-pill is-ready", `● ${p.name}`));
    }
    const nameBtn = btn(`You: ${getGuestName()} · Edit`, "button secondary btn-xs", async () => {
      const next = window.prompt("Your display name for teammates:", getGuestName());
      if (next && next.trim()) {
        setGuestName(next.trim().slice(0, 32));
        await pubApi("POST", "/presence", { name: getGuestName() }).catch(() => {});
        await refreshRoom();
      }
    });
    peerWrap.append(nameBtn);
    head.append(titleWrap, peerWrap);
    root.append(head);

    const grid = make("div", "mp-room-grid");

    // Left Column: Live Thread + Co-Steer Composer
    const left = make("section", "rebot-panel");
    left.append(make("h2", null, "Live Thread"));
    const feed = make("div", "mp-thread-feed");
    const msgs = Array.isArray(roomState.messages) ? roomState.messages : [];
    if (msgs.length === 0) {
      feed.append(make("div", "rebot-empty", "No messages synced yet."));
    } else {
      for (const m of msgs) {
        const item = make("div", `mp-msg is-${m.role}`);
        item.append(
          make("strong", "mp-msg-author", `${m.author}${m.pending_steer ? " · queued co-steer" : ""}`),
          make("div", "mp-msg-text", m.text),
        );
        feed.append(item);
      }
    }
    left.append(feed);

    if (roomState.permission === "co_steer") {
      const steerForm = make("form", "rebot-form");
      const input = make("textarea", "rebot-input");
      input.rows = 2;
      input.placeholder = "Send a co-steering prompt to the host thread…";
      const sendB = btn("Co-Steer Thread →", "button primary", null);
      sendB.type = "submit";
      steerForm.append(input, sendB);
      steerForm.addEventListener("submit", async (ev) => {
        ev.preventDefault();
        if (!input.value.trim()) return;
        sendB.disabled = true;
        try {
          await pubApi("POST", "/messages", { author: getGuestName(), text: input.value.trim() });
          input.value = "";
          await refreshRoom();
        } finally { sendB.disabled = false; }
      });
      left.append(steerForm);
    }

    // Right Column: Ordered File Tour + Team Line Comments
    const right = make("section", "rebot-panel");
    right.append(make("h2", null, "Commit-Range File Tour & Team Comments"));
    const tour = roomState.tour;
    const steps = Array.isArray(tour?.steps) ? tour.steps : [];
    if (!tour || steps.length === 0) {
      right.append(make("div", "rebot-empty", tour?.overview || "No diff stops in this range."));
    } else {
      right.append(make("p", "ft-overview", tour.overview));
      activeStep = Math.min(activeStep, steps.length - 1);
      const cur = steps[activeStep];

      const pills = make("div", "ft-step-pills");
      steps.forEach((s, idx) => {
        pills.append(btn(
          `${s.step}. ${s.path.split("/").pop()}`,
          `ft-step-pill${idx === activeStep ? " is-active" : ""}`,
          () => { activeStep = idx; renderRoom(root); },
        ));
      });
      right.append(pills);

      const stop = make("div", "ft-stop-card");
      stop.append(
        make("span", "ft-chapter-pill", `Stop ${cur.step}/${steps.length} · ${cur.chapter}`),
        make("strong", "ft-stop-title", cur.headline),
        make("p", "ft-stop-narrative", cur.narrative),
        make("pre", "ft-lib-snippet mp-diff-pre", cur.diff || ""),
      );

      const commentForm = make("form", "orb-form-row");
      const lineIn = make("input", "rebot-input");
      lineIn.type = "number";
      lineIn.value = String(cur.anchor_line || 1);
      lineIn.style.maxWidth = "88px";
      const bodyIn = make("input", "rebot-input");
      bodyIn.placeholder = `Comment on ${cur.path}…`;
      const postB = btn("Comment", "button primary btn-xs", null);
      postB.type = "submit";
      commentForm.append(lineIn, bodyIn, postB);
      commentForm.addEventListener("submit", async (ev) => {
        ev.preventDefault();
        if (!bodyIn.value.trim()) return;
        postB.disabled = true;
        try {
          await pubApi("POST", "/comments", {
            author: getGuestName(),
            path: cur.path,
            line: Number(lineIn.value || 1),
            chapter: cur.chapter,
            body: bodyIn.value.trim(),
          });
          bodyIn.value = "";
          await refreshRoom();
        } finally { postB.disabled = false; }
      });
      stop.append(commentForm);
      right.append(stop);
    }

    const comments = Array.isArray(roomState.comments) ? roomState.comments : [];
    if (comments.length > 0) {
      const cList = make("div", "rebot-list");
      for (const c of comments) {
        cList.append(make("div", "rebot-card", `${c.author} · ${c.path}:${c.line} — ${c.body}`));
      }
      right.append(cList);
    }

    grid.append(left, right);
    root.append(grid);
  }

  async function boot() {
    await pubApi("POST", "/presence", { name: getGuestName() }).catch(() => {});
    await refreshRoom();
    if (typeof EventSource !== "undefined") {
      const es = new EventSource(`/api/multiplayer/public/${encodeURIComponent(roomToken)}/events`);
      es.onmessage = () => { void refreshRoom(); };
    }
    setInterval(() => {
      void pubApi("POST", "/presence", { name: getGuestName() }).catch(() => {});
    }, 25000);
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else void boot();
})();

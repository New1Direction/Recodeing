"use strict";
// Host Multiplayer controller: mints scoped `/shared/{token}` links, syncs active thread entries,
// shows live teammate presence + File Tour comments, and bridges co-steering prompts into Chat.
// Pure DOM construction only.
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
    const b = make("button", cls || "button quiet btn-xs", label);
    b.type = "button";
    if (title) b.title = title;
    if (onClick) b.addEventListener("click", () => onClick(b));
    return b;
  }

  let modalEl = null;
  let activeRoom = null;
  let roomEventSource = null;

  function closeModal() {
    if (modalEl) { modalEl.remove(); modalEl = null; }
  }

  function collectTimelineMessages() {
    const rows = document.querySelectorAll("#timeline .entry");
    const out = [];
    rows.forEach((row) => {
      const isUser = row.classList.contains("user");
      const main = row.querySelector(".entry-main") || row;
      const txt = (globalThis.recodeWrittenText?.(row) ?? main.textContent ?? "").trim();
      if (txt) out.push({ role: isUser ? "user" : "assistant", text: txt.slice(0, 1800) });
    });
    return out.slice(-30);
  }

  function subscribeHostRoom(room) {
    activeRoom = room;
    updateTopbarIndicator();
    if (roomEventSource) {
      roomEventSource.close();
      roomEventSource = null;
    }
    if (!room?.token || typeof EventSource === "undefined") return;
    const es = new EventSource(`/api/multiplayer/public/${encodeURIComponent(room.token)}/events`);
    es.onmessage = async () => {
      try {
        const res = await api("GET", "/api/multiplayer/rooms");
        const found = (res.rooms || []).find((r) => r.id === room.id);
        if (found) {
          activeRoom = found;
          updateTopbarIndicator();
        }
      } catch {}
    };
    roomEventSource = es;
  }

  function updateTopbarIndicator() {
    const badge = document.getElementById("mp-topbar-badge");
    const trigger = document.getElementById("mp-share-trigger");
    if (!badge || !trigger) return;
    if (!activeRoom) {
      badge.hidden = true;
      trigger.classList.remove("is-live");
      return;
    }
    const peers = Number(activeRoom.peer_count || 0);
    const comments = Array.isArray(activeRoom.comments) ? activeRoom.comments.length : 0;
    const steers = Array.isArray(activeRoom.pending_steers) ? activeRoom.pending_steers.length : 0;
    const count = peers + comments + steers;
    trigger.classList.add("is-live");
    badge.hidden = false;
    badge.textContent = count > 0 ? String(count) : "Live";
  }

  function sendTextToChat(text) {
    const promptBox = document.getElementById("prompt");
    const composer = document.getElementById("composer");
    document.getElementById("nav-session")?.click();
    if (!promptBox || !composer) return;
    promptBox.value = text;
    promptBox.dispatchEvent(new Event("input", { bubbles: true }));
    promptBox.focus();
  }

  function setIco(el, iconName, label, size = 13) {
    if (typeof globalThis.rcSetIconText === "function") {
      return globalThis.rcSetIconText(el, iconName, label, size);
    }
    el.textContent = label;
    return el;
  }

  async function openShareModal(opts = {}) {
    closeModal();
    const wrap = make("div", "rebot-sheet");
    const card = make("div", "rebot-sheet-card orb-modal-card");
    const head = make("div", "rebot-sheet-head");
    const hTitle = make("h3", null);
    setIco(hTitle, "users", "Multiplayer Thread & Team File Tour", 16);
    head.append(
      hTitle,
      btn("Close", "button quiet btn-xs", closeModal, "Close"),
    );
    const body = make("div", "orb-modal-body");
    card.append(head, body);
    wrap.append(card);
    wrap.addEventListener("click", (ev) => { if (ev.target === wrap) closeModal(); });
    document.body.append(wrap);
    modalEl = wrap;
    await drawModalBody(body, opts.range || "working");
  }

  async function drawModalBody(body, defaultRange) {
    body.replaceChildren(make("div", "rebot-empty", "Loading Multiplayer rooms…"));
    try {
      const res = await api("GET", "/api/multiplayer/rooms");
      const rooms = Array.isArray(res.rooms) ? res.rooms : [];
      if (rooms[0]) subscribeHostRoom(rooms[0]);
      body.replaceChildren();

      const createForm = make("form", "rebot-form orb-launch-form");
      createForm.append(make(
        "p",
        "rebot-card-meta",
        "Share a capability-scoped link so teammates can watch this thread live over SSE, step through the Commit-Range File Tour, leave line comments, or co-steer.",
      ));
      const row = make("div", "orb-form-row");
      const permSel = make("select", "rebot-input");
      for (const [v, t] of [
        ["co_steer", "Co-Steer + File-Tour Comments"],
        ["comment", "Observer + File-Tour Comments only"],
      ]) {
        const o = make("option", null, t);
        o.value = v;
        permSel.append(o);
      }
      const rangeIn = make("input", "rebot-input");
      rangeIn.value = defaultRange;
      rangeIn.placeholder = "Tour range (working or main..HEAD)";
      const createB = btn("+ Create Live Share Link", "button primary", null);
      createB.type = "submit";
      row.append(permSel, rangeIn, createB);
      createForm.append(row);

      createForm.addEventListener("submit", async (ev) => {
        ev.preventDefault();
        createB.disabled = true;
        try {
          const created = await api("POST", "/api/multiplayer/rooms", {
            permission: permSel.value,
            range: rangeIn.value.trim() || "working",
            messages: collectTimelineMessages(),
          });
          if (created.room) subscribeHostRoom(created.room);
          await drawModalBody(body, defaultRange);
        } finally { createB.disabled = false; }
      });
      body.append(createForm);

      if (rooms.length === 0) {
        body.append(make("div", "rebot-empty", "No active shared rooms yet."));
        return;
      }

      const list = make("div", "rebot-list");
      for (const r of rooms) {
        const card = make("article", "rebot-card");
        const shareUrl = `${location.origin}${r.share_path}`;
        const top = make("div", "rebot-card-top");
        top.append(
          make("div", "rebot-card-title", `${r.title} (${r.range})`),
          make("span", "ft-chapter-pill", `${r.peer_count || 0} online · ${r.permission}`),
        );

        const acts = make("div", "rebot-card-actions");
        acts.append(
          btn("Copy Share Link", "button primary btn-xs", async (b) => {
            try {
              await navigator.clipboard.writeText(shareUrl);
              b.textContent = "Copied!";
              setTimeout(() => { b.textContent = "Copy Share Link"; }, 1400);
            } catch {}
          }),
          btn("Open Room ↗", "button secondary btn-xs", () => {
            window.open(shareUrl, "_blank", "noopener");
          }),
          btn("Sync Latest Chat & Diff", "button quiet btn-xs", async (b) => {
            b.disabled = true;
            try {
              await api("POST", `/api/multiplayer/rooms/${encodeURIComponent(r.id)}/sync`, {
                messages: collectTimelineMessages(),
                refresh_tour: true,
              });
              await drawModalBody(body, defaultRange);
            } finally { b.disabled = false; }
          }),
          btn("Close Room", "button quiet btn-xs", async () => {
            await api("DELETE", `/api/multiplayer/rooms/${encodeURIComponent(r.id)}`);
            if (activeRoom?.id === r.id) activeRoom = null;
            updateTopbarIndicator();
            await drawModalBody(body, defaultRange);
          }),
        );
        card.append(top, make("code", "ft-sym", shareUrl), acts);

        const steers = Array.isArray(r.pending_steers) ? r.pending_steers : [];
        if (steers.length > 0) {
          const steerBox = make("div", "mp-team-box");
          const stHead = make("strong", null);
          setIco(stHead, "bolt", `${steers.length} Teammate Co-Steer Prompt(s)`, 13);
          steerBox.append(stHead);
          for (const s of steers) {
            steerBox.append(make("div", "rebot-card-meta", `${s.author}: “${s.text}”`));
          }
          steerBox.append(btn("Send Co-Steer to Active Chat →", "button primary btn-xs", async () => {
            const combined = steers.map((s) => `[Teammate ${s.author}]: ${s.text}`).join("\n");
            await api("POST", `/api/multiplayer/rooms/${encodeURIComponent(r.id)}/ack-steer`, {});
            closeModal();
            sendTextToChat(combined);
          }));
          card.append(steerBox);
        }

        const comments = Array.isArray(r.comments) ? r.comments : [];
        if (comments.length > 0) {
          const cBox = make("div", "mp-team-box");
          const cHead = make("strong", null);
          setIco(cHead, "chat", `${comments.length} Team File-Tour Comment(s)`, 13);
          cBox.append(cHead);
          for (const c of comments.slice(-6)) {
            cBox.append(make("div", "rebot-card-meta", `${c.author} on ${c.path}:${c.line} — ${c.body}`));
          }
          cBox.append(btn("Address All Team Comments in Chat →", "button secondary btn-xs", () => {
            const promptLines = comments.map((c) => `- @${c.path}:${c.line} (${c.author}): ${c.body}`);
            closeModal();
            sendTextToChat(`Please address these team File Tour review comments:\n${promptLines.join("\n")}`);
          }));
          card.append(cBox);
        }
        list.append(card);
      }
      body.append(list);
    } catch (e) {
      body.replaceChildren(make("div", "rebot-empty", e.message));
    }
  }

  async function openCommentSheet(target) {
    let res = await api("GET", "/api/multiplayer/rooms").catch(() => ({ rooms: [] }));
    let room = (res.rooms || [])[0];
    if (!room) {
      const created = await api("POST", "/api/multiplayer/rooms", {
        permission: "co_steer",
        range: target.range || "working",
        messages: collectTimelineMessages(),
      });
      room = created.room;
    }
    if (!room) return;
    subscribeHostRoom(room);
    const note = window.prompt(`Team comment on ${target.path}:${target.line}:`, "");
    if (!note || !note.trim()) return;
    await fetch(`/api/multiplayer/public/${encodeURIComponent(room.token)}/comments`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        author: "Host",
        path: target.path,
        line: target.line,
        chapter: target.chapter || "",
        body: note.trim(),
      }),
    });
    await openShareModal({ range: target.range });
  }

  function mountTopbarShareButton() {
    const actions = document.querySelector(".topbar .top-actions");
    if (!actions || document.getElementById("mp-share-trigger")) return;
    const b = make("button", "button quiet theme-trigger");
    b.type = "button";
    b.id = "mp-share-trigger";
    b.dataset.labs = "";
    b.title = "Share live Multiplayer thread & Team File Tour";
    const badge = make("span", "changes-badge");
    badge.id = "mp-topbar-badge";
    badge.hidden = true;
    badge.textContent = "Live";
    const shareLabel = make("span", null);
    setIco(shareLabel, "users", "Share", 13);
    b.append(shareLabel, badge);
    b.addEventListener("click", () => void openShareModal());
    const orbBtn = document.getElementById("orb-fleet-trigger");
    if (orbBtn && orbBtn.nextSibling) actions.insertBefore(b, orbBtn.nextSibling);
    else actions.insertBefore(b, actions.firstChild);
  }

  function boot() {
    mountTopbarShareButton();
    globalThis.RecodeMultiplayer = {
      openShareModal,
      openCommentSheet,
    };
  }

  // A labs feature: it starts when the labs switch is on (labs.js).
  const start = () => (globalThis.RecodeLabs ? globalThis.RecodeLabs.whenOn(boot) : boot());
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start, { once: true });
  else start();
})();

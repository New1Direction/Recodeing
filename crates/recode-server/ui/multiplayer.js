"use strict";
// Sharing a chat: a link with which others read it and its changes, comment on lines and, when allowed, suggest messages.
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

  let activeRoom = null;
  let roomEventSource = null;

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
    const waiting = peers + comments + steers;
    trigger.classList.add("is-live");
    badge.hidden = false;
    badge.textContent = waiting > 0 ? String(waiting) : "On";
  }

  /** Puts `text` into the message box, below what is written there already. */
  function sendTextToChat(text) {
    const promptBox = document.getElementById("prompt");
    document.getElementById("nav-session")?.click();
    if (!promptBox) return;
    promptBox.value = [promptBox.value.trim(), text].filter(Boolean).join("\n\n");
    promptBox.dispatchEvent(new Event("input", { bubbles: true }));
    promptBox.focus();
  }

  const count = (n, one, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;
  const isHereOnly = () => ["127.0.0.1", "localhost", "[::1]"].includes(location.hostname);
  const at = (room, more = "") => `/api/multiplayer/rooms/${encodeURIComponent(room.id)}${more}`;

  async function openShareModal({ range = "working" } = {}) {
    const body = make("div", "sheet-form");
    openSheet("Share this chat", body);
    body.append(make("p", null, "Loading…"));
    await drawShared(body, range);
  }

  async function drawShared(body, range) {
    try {
      const { rooms } = await api("GET", "/api/multiplayer/rooms");
      const shared = Array.isArray(rooms) ? rooms : [];
      if (shared[0]) subscribeHostRoom(shared[0]);
      body.replaceChildren(shareForm(body, range), ...shared.map((room) => roomCard(room, body, range)));
      startInSheet();
    } catch (error) {
      body.replaceChildren(make("p", "sheet-wrong", error.message));
    }
  }

  function shareForm(body, range) {
    const may = choiceField([["co_steer", "Comment and suggest messages"], ["comment", "Comment"]]);
    const changes = textField({ value: range === "working" ? "" : range, placeholder: "main..HEAD" });
    const about = "Whoever has the link reads this chat and its changes as they are now. What comes later they see when you press Update.";
    return sheetForm([
      make("p", null, isHereOnly() ? `${about} The link opens on this computer only, until you open Recodeing at an address that others can reach.` : about),
      sheetField("They can", may),
      sheetField("Commits to show (optional)", changes, "Empty shows what is not committed yet. main..HEAD shows what this branch adds to main."),
    ], "Make a link", async () => {
      const made = await api("POST", "/api/multiplayer/rooms", {
        permission: may.value,
        range: changes.value.trim() || "working",
        messages: collectTimelineMessages(),
      });
      if (made.room) subscribeHostRoom(made.room);
      await drawShared(body, range);
    });
  }

  /** One chat that is shared, with what the others wrote. */
  function roomCard(room, body, range) {
    const link = `${location.origin}${room.share_path}`;
    const wrong = make("p", "sheet-wrong");
    wrong.hidden = true;
    const act = (work) => async (b) => {
      b.disabled = true;
      wrong.hidden = true;
      try {
        await work();
        await drawShared(body, range);
      } catch (error) {
        wrong.textContent = error.message;
        wrong.hidden = false;
      } finally { b.disabled = false; }
    };
    const toBox = (text) => { closeSheet(); sendTextToChat(text); };
    const open = Object.assign(make("a", "button btn-xs", "Open"), { href: link, target: "_blank", rel: "noopener noreferrer" });
    const card = partOf("article", "rebot-card",
      partOf("div", "rebot-card-top", make("div", "rebot-card-title", room.title), make("span", "bots-pill", room.peer_count > 0 ? `${count(room.peer_count, "person", "people")} here` : "Nobody here")),
      make("div", "rebot-card-meta", `They can ${room.permission === "co_steer" ? "comment and suggest messages" : "comment"}. They see ${room.range === "working" ? "what is not committed yet" : `the changes in ${room.range}`}.`),
      make("code", "mp-link", link),
      partOf("div", "rebot-card-actions",
        copyButton("Copy link", link), open,
        btn("Update", "button btn-xs", act(() => api("POST", at(room, "/sync"), { messages: collectTimelineMessages(), refresh_tour: true })), "Shows them the chat on your screen, and its changes, as they are now"),
        btn("Stop sharing", "button btn-xs", act(async () => {
          await api("DELETE", at(room));
          if (activeRoom?.id === room.id) activeRoom = null;
          updateTopbarIndicator();
        }))),
      wrong);
    const said = Array.isArray(room.pending_steers) ? room.pending_steers : [];
    if (said.length > 0) {
      card.append(teamBox(count(said.length, "suggestion"), said.map((one) => `${one.author}: ${one.text}`), act(async () => {
        await api("POST", at(room, "/ack-steer"), {});
        toBox(said.map((one) => `[Teammate ${one.author}]: ${one.text}`).join("\n"));
      })));
    }
    const comments = Array.isArray(room.comments) ? room.comments : [];
    if (comments.length > 0) {
      card.append(teamBox(count(comments.length, "comment"), comments.slice(-6).map((one) => `${one.author} on ${one.path}:${one.line}: ${one.body}`), () =>
        toBox(`Please go through these comments on the changes:\n${comments.map((one) => `- @${one.path}:${one.line} (${one.author}): ${one.body}`).join("\n")}`)));
    }
    return card;
  }

  function teamBox(title, lines, use) {
    return partOf("div", "mp-team-box", make("strong", null, title), ...lines.map((line) => make("div", "rebot-card-meta", line)),
      btn(lines.length === 1 ? "Put it in the message box" : "Put them in the message box", "button btn-xs", use));
  }

  /** A comment on one line of the changes, for everyone who has the link. */
  async function openCommentSheet({ path, line, chapter = "", range = "working" }) {
    const note = textField({ rows: 3, required: true });
    const rooms = await api("GET", "/api/multiplayer/rooms").then((found) => found.rooms || [], () => []);
    const about = rooms.length > 0 ? "Everyone with the link to this chat sees it." : "This also makes a link to this chat. Nobody has it until you send it.";
    openSheet("Comment on a change", sheetForm([sheetField(`${path}, line ${line}`, note, about)], "Comment", async () => {
      const room = rooms[0] || (await api("POST", "/api/multiplayer/rooms", { permission: "co_steer", range, messages: collectTimelineMessages() })).room;
      subscribeHostRoom(room);
      await api("POST", `/api/multiplayer/public/${encodeURIComponent(room.token)}/comments`, { author: "Host", path, line, chapter, body: note.value.trim() });
      await openShareModal({ range });
    }));
  }

  function mountTopbarShareButton() {
    const actions = document.querySelector(".topbar .top-actions");
    if (!actions || document.getElementById("mp-share-trigger")) return;
    const b = make("button", "button quiet theme-trigger");
    b.type = "button";
    b.id = "mp-share-trigger";
    b.dataset.labs = "";
    b.title = "Make a link to this chat for others";
    const badge = make("span", "changes-badge");
    badge.id = "mp-topbar-badge";
    badge.hidden = true;
    badge.textContent = "Live";
    const shareLabel = make("span", null, "Share");
    globalThis.rcSetIconText?.(shareLabel, "users", "Share", 13);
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

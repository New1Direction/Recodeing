"use strict";
// A shared chat as its guest sees it (/shared/{token}): the messages, the changes step by step, a comment on a line and,
// when the host allows it, a suggestion. What the guest is writing stays while the rest is drawn again.
(() => {
  const roomToken = location.pathname.split("/").filter(Boolean).at(-1) || "";
  const NAME_KEY = "recode.mp.guest_name";

  function guestName() {
    try { return localStorage.getItem(NAME_KEY) || "Guest"; } catch { return "Guest"; }
  }

  function make(tag, cls, ...content) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    el.append(...content.map((one) => one ?? ""));
    return el;
  }

  function btn(label, cls, onClick) {
    const b = make("button", cls, label);
    b.type = "button";
    if (onClick) b.addEventListener("click", onClick);
    return b;
  }

  async function ask(method, suffix = "", body = undefined) {
    const res = await fetch(`/api/multiplayer/public/${encodeURIComponent(roomToken)}${suffix}`, {
      method,
      headers: body !== undefined ? { "Content-Type": "application/json" } : {},
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.message || `The answer was ${res.status}.`);
    return data;
  }

  let room = null;
  let step = 0;

  /** A field under its name, and a button. What was written stays in the field until it has arrived. */
  function writing(name, action, send) {
    const field = make("textarea", "field-input");
    field.rows = 2;
    const wrong = make("p", "sheet-wrong");
    wrong.setAttribute("role", "alert");
    wrong.hidden = true;
    const button = btn(action, "button primary");
    button.type = "submit";
    const label = make("span", null, name);
    const form = make("form", "sheet-form", make("label", "orch-field", label, field), wrong, make("div", "sheet-actions", button));
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      const text = field.value.trim();
      if (!text || button.disabled) return;
      button.disabled = true;
      wrong.hidden = true;
      try {
        await send(text);
        field.value = "";
        await refresh();
      } catch (error) {
        wrong.textContent = error.message;
        wrong.hidden = false;
      } finally { button.disabled = false; }
    });
    return { form, label };
  }

  const head = make("header", "mp-room-header");
  const chat = make("div", "mp-thread-feed");
  const changes = make("div", "sheet-form");
  const comments = make("div", "rebot-list");
  const suggestion = writing("Suggest a message", "Send", (text) => ask("POST", "/messages", { author: guestName(), text }));
  const comment = writing("Comment", "Comment", (body) => {
    const { path, anchor_line: line, chapter } = room.tour.steps[step];
    return ask("POST", "/comments", { author: guestName(), path, line: line || 1, chapter, body });
  });

  function drawHead() {
    const name = btn("Change your name", "button btn-xs", async () => {
      const next = window.prompt("What should the others call you?", guestName())?.trim();
      if (!next) return;
      try { localStorage.setItem(NAME_KEY, next.slice(0, 32)); } catch {}
      await ask("POST", "/presence", { name: guestName() }).catch(() => {});
      await refresh();
    });
    const may = room.permission === "co_steer" ? "comment on the changes and suggest messages" : "comment on the changes";
    head.replaceChildren(
      make("div", null, make("h1", "mp-room-title", room.title || "A shared chat"), make("p", "rebot-card-meta", `You are ${guestName()}, and can ${may}.`)),
      make("div", "mp-peer-bar", ...(room.peers || []).map((one) => make("span", "bots-pill", one.name)), name),
    );
  }

  function drawChat() {
    const said = Array.isArray(room.messages) ? room.messages : [];
    chat.replaceChildren(...(said.length === 0 ? [make("p", "rebot-empty", "Nothing was said yet.")] : said.map((one) =>
      make("div", `mp-msg is-${one.role}`, make("strong", "mp-msg-author", one.pending_steer ? `${one.author}, not sent on yet` : one.author), make("div", "mp-msg-text", one.text)))));
  }

  function drawChanges() {
    const steps = Array.isArray(room.tour?.steps) ? room.tour.steps : [];
    comment.form.hidden = steps.length === 0;
    if (steps.length === 0) {
      changes.replaceChildren(make("p", "rebot-empty", room.tour?.overview || "Nothing has changed."));
      return;
    }
    step = Math.min(step, steps.length - 1);
    const now = steps[step];
    comment.label.textContent = `Comment on ${now.path}, line ${now.anchor_line || 1}`;
    changes.replaceChildren(
      make("p", "ft-overview", room.tour.overview),
      make("div", "ft-step-pills", ...steps.map((one, at) =>
        btn(`${one.step}. ${one.path.split("/").pop()}`, `ft-step-pill${at === step ? " is-active" : ""}`, () => { step = at; drawChanges(); }))),
      make("div", "ft-stop-card",
        make("strong", "ft-stop-title", now.headline),
        make("p", "ft-stop-narrative", now.narrative),
        make("pre", "ft-lib-snippet mp-diff-pre", now.diff || "")),
    );
  }

  function drawComments() {
    const said = Array.isArray(room.comments) ? room.comments : [];
    comments.replaceChildren(...said.map((one) => make("div", "rebot-card", `${one.author} on ${one.path}:${one.line}: ${one.body}`)));
  }

  async function refresh() {
    const root = document.getElementById("mp-shared-root");
    if (!root) return;
    try {
      room = await ask("GET");
    } catch (error) {
      // What is on the screen stays, with the reason above it.
      const gone = make("p", "sheet-wrong", `This chat cannot be read now: ${error.message}`);
      if (room) head.replaceChildren(gone); else root.replaceChildren(gone);
      return;
    }
    drawHead();
    drawChat();
    drawChanges();
    drawComments();
    suggestion.form.hidden = room.permission !== "co_steer";
    if (head.parentNode === root) return;
    root.replaceChildren(head, make("div", "mp-room-grid",
      make("section", "rebot-panel", make("h2", null, "Chat"), chat, suggestion.form),
      make("section", "rebot-panel", make("h2", null, "Changes"), changes, comment.form, comments)));
  }

  async function boot() {
    const here = () => ask("POST", "/presence", { name: guestName() }).catch(() => {});
    await here();
    await refresh();
    if (typeof EventSource !== "undefined") {
      new EventSource(`/api/multiplayer/public/${encodeURIComponent(roomToken)}/events`).onmessage = () => void refresh();
    }
    setInterval(here, 25000);
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else void boot();
})();

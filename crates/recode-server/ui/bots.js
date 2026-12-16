"use strict";
// Bots view: the bot list, the persistent chat and the host for the side panels
// (bots-panels.js). Active in live sessions unless disabled with RECODE_BOTS=0.
(() => {
  const TICK_MS = 1500;
  const SIDE_EVERY_TICKS = 3;
  const STATUS_EVERY_TICKS = 7;
  const MAX_FEED_ITEMS = 600;
  const NEAR_BOTTOM_PX = 140;
  const NARROW_PX = 720;
  const COMPOSER_MAX_PX = 180;
  const SELECTED_KEY = "recode.bots.selected";
  const TABS = [
    ["chat", "Chat"],
    ["cloud", "Cloud"],
    ["work", "Work"],
    ["inbox", "Needs you"],
    ["memory", "Memory"],
    ["settings", "Settings"],
  ];
  // How each event kind reads in the conversation.
  const TONES = {
    task_failed: "bad",
    lead_failed: "bad",
    conflict: "bad",
    stale: "bad",
    refused: "bad",
    controller_error: "bad",
    task_rejected: "bad",
    task_retry: "wait",
    lead_retry: "wait",
    budget: "wait",
    asked: "wait",
    publish_retry: "wait",
    uncertain: "wait",
    schedule_skipped: "wait",
    task_started: "run",
    worker_result: "run",
    repo_event: "run",
    schedule_fired: "run",
    task_created: "run",
    approved: "ok",
    publish_result: "ok",
    pr_merged: "ok",
    task_accepted: "ok",
    memory_recorded: "ok",
    bot_created: "ok",
  };

  const s = {
    headers: () => ({}),
    nav: null,
    badge: null,
    panel: null,
    built: false,
    status: null,
    bots: [],
    listKey: "",
    selectedId: null,
    feed: { botId: null, cursor: 0, thinking: false, queued: false, state: null },
    tab: "work",
    pane: "chat",
    sideKey: "",
    sideDirty: false,
    busy: { feed: false, side: false, list: false },
    els: {},
    sheet: null,
    lastFocus: null,
    tick: 0,
  };

  const enc = encodeURIComponent;

  function make(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined && text !== null) node.textContent = String(text);
    return node;
  }

  function button(label, kind, onClick) {
    const node = make("button", `button ${kind || "quiet"}`, label);
    node.type = "button";
    if (onClick) node.addEventListener("click", onClick);
    return node;
  }

  function pill(text, tone) {
    return make("span", `bots-pill${tone ? ` tone-${tone}` : ""}`, text);
  }

  async function api(method, path, body) {
    const init = { method, credentials: "same-origin", headers: s.headers(body !== undefined) };
    if (body !== undefined) init.body = JSON.stringify(body);
    const res = await fetch(path, init);
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      const fallback =
        res.status === 403
          ? "This page lost its access to Recodeing. Open the dashboard link again."
          : `Request failed (${res.status}).`;
      const error = new Error(data.error || fallback);
      error.status = res.status;
      error.code = data.code;
      throw error;
    }
    return data;
  }

  // Run `work` with `control` disabled; show a failure in `errorEl` (or the status line).
  async function act(control, work, errorEl) {
    if (control) control.disabled = true;
    if (errorEl) errorEl.textContent = "";
    try {
      return await work();
    } catch (error) {
      if (errorEl) errorEl.textContent = error.message;
      else showStatus(error.message, true);
      return undefined;
    } finally {
      if (control) control.disabled = false;
    }
  }

  const clock = (ms) => new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });

  function when(ms) {
    if (!ms) return "never";
    const date = new Date(ms);
    if (date.toDateString() === new Date().toDateString()) return clock(ms);
    return date.toLocaleString([], { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
  }

  function duration(ms) {
    if (!Number.isFinite(ms) || ms < 0) return "unknown";
    const secs = Math.round(ms / 1000);
    if (secs < 60) return `${secs}s`;
    const mins = Math.floor(secs / 60);
    if (mins < 60) return `${mins}m ${secs % 60}s`;
    return `${Math.floor(mins / 60)}h ${mins % 60}m`;
  }

  const initial = (name) => (String(name || "?").trim()[0] || "?").toUpperCase();
  const selectedBot = () => s.bots.find((bot) => bot.id === s.selectedId) || null;
  const isVisible = () => Boolean(s.status?.enabled) && s.panel && !s.panel.hidden && !document.hidden;
  const isNarrow = () => (s.panel?.getBoundingClientRect().width || 0) < NARROW_PX;

  function remember(id) {
    try {
      localStorage.setItem(SELECTED_KEY, id);
    } catch {
      // Storage can be off (private mode). Selection then lasts for this page only.
    }
  }

  function remembered() {
    try {
      return localStorage.getItem(SELECTED_KEY);
    } catch {
      return null;
    }
  }

  // ---- Skeleton ----------------------------------------------------------------------------

  function build() {
    s.built = true;
    const head = make("header", "bots-head");
    const titles = make("div");
    const title = make("h1", null, "Bots");
    title.id = "bots-title";
    titles.append(
      title,
      make(
        "p",
        null,
        "A bot keeps working on one project. It plans in one long conversation, hands bounded tasks to sandboxed workers, and asks you before anything leaves this machine.",
      ),
    );
    const actions = make("div", "bots-head-actions");
    s.els.pills = make("div", "bots-head-actions bots-pills");
    actions.append(s.els.pills, button("+ New bot", "primary", openCreate));
    head.append(titles, actions);

    s.els.strip = make("nav", "bots-strip");
    s.els.strip.setAttribute("aria-label", "Your bots");

    const grid = make("div", "bots-grid");
    s.els.grid = grid;
    const list = make("aside", "bots-col bots-list");
    list.setAttribute("aria-label", "Your bots");
    s.els.list = make("div", "bots-list-body");
    list.append(make("div", "bots-col-title", "Your bots"), s.els.list);

    const chat = make("section", "bots-col bots-chat");
    chat.setAttribute("aria-label", "Conversation");
    s.els.chatHead = make("header", "bots-chat-head");
    s.els.feed = make("ol", "bots-feed");
    s.els.feed.setAttribute("aria-live", "polite");
    s.els.feed.setAttribute("aria-relevant", "additions");
    s.els.statusLine = make("div", "bots-status-line");
    s.els.statusLine.setAttribute("aria-live", "polite");
    chat.append(s.els.chatHead, s.els.feed, s.els.statusLine, buildComposer());

    const side = make("aside", "bots-col bots-side");
    side.setAttribute("aria-label", "Bot details");
    side.append(buildTabs(), buildSideBody());
    grid.append(list, chat, side);
    s.panel.replaceChildren(head, s.els.strip, grid);
    syncTabs();
    // The list, chat and details columns are appearance areas; paint them now they exist.
    globalThis.RecodeMaterial?.refresh?.();
  }

  function buildTabs() {
    const tabs = make("div", "bots-tabs");
    tabs.setAttribute("role", "tablist");
    tabs.setAttribute("aria-label", "Bot details");
    s.els.tabs = new Map();
    for (const [key, label] of TABS) {
      const tab = make("button", `bots-tab${key === "chat" ? " bots-tab-chat" : ""}`);
      tab.type = "button";
      tab.setAttribute("role", "tab");
      tab.dataset.tab = key;
      tab.append(make("span", null, label));
      if (key === "inbox") {
        s.els.inboxCount = make("span", "bots-count", "0");
        s.els.inboxCount.hidden = true;
        tab.append(s.els.inboxCount);
      }
      tab.addEventListener("click", () => selectTab(key));
      s.els.tabs.set(key, tab);
      tabs.append(tab);
    }
    tabs.addEventListener("keydown", (event) => {
      if (event.key !== "ArrowRight" && event.key !== "ArrowLeft") return;
      const keys = TABS.map(([key]) => key).filter((key) => key !== "chat" || isNarrow());
      const current = keys.indexOf(document.activeElement?.dataset?.tab);
      const step = event.key === "ArrowRight" ? 1 : -1;
      const next = keys[(current + step + keys.length) % keys.length];
      s.els.tabs.get(next)?.focus();
      selectTab(next);
      event.preventDefault();
    });
    return tabs;
  }

  function buildSideBody() {
    const body = make("div", "bots-side-body");
    body.setAttribute("role", "tabpanel");
    body.addEventListener("input", () => {
      s.sideDirty = true;
    });
    s.els.side = body;
    return body;
  }

  // A bot made from a first message: named from its opening words, looking after this project.
  const NEW_BOT_RESPONSIBILITY = "Work on this project as asked in this conversation.";
  const NAME_WORDS = 6;
  const NAME_MAX_BYTES = 72; // the server allows 80
  // Words a name should not end on: "Keep the links working and" reads as cut off.
  const TRAILING_WORDS = new Set(["a", "an", "and", "at", "but", "by", "for", "from", "in", "into", "of", "on", "or", "the", "to", "with"]);

  function nameFrom(text) {
    const words = text.replace(/\s+/g, " ").trim().split(" ").slice(0, NAME_WORDS);
    while (words.length > 1 && TRAILING_WORDS.has(words[words.length - 1].toLowerCase())) words.pop();
    let name = words.join(" ").replace(/[.!?,;:]+$/, "") || "New bot";
    const bytes = new TextEncoder();
    while (bytes.encode(name).length > NAME_MAX_BYTES) name = Array.from(name).slice(0, -1).join("");
    return name;
  }

  /** With no bot selected, the first message starts one, as a new conversation does in Chat. */
  async function botFor(text) {
    if (s.selectedId) return s.selectedId;
    const bot = await api("POST", "/api/bots", { name: nameFrom(text), responsibility: NEW_BOT_RESPONSIBILITY });
    await refreshList(true);
    select(bot.id);
    return bot.id;
  }

  /** Chat's send arrow. */
  function sendArrow() {
    const ns = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(ns, "svg");
    for (const [name, value] of Object.entries({
      width: "15",
      height: "15",
      viewBox: "0 0 20 20",
      fill: "none",
      stroke: "currentColor",
      "stroke-width": "2.1",
      "stroke-linecap": "round",
      "stroke-linejoin": "round",
      "aria-hidden": "true",
    })) {
      svg.setAttribute(name, value);
    }
    const path = document.createElementNS(ns, "path");
    path.setAttribute("d", "M10 15.5V4.5M5.2 9.3L10 4.5l4.8 4.8");
    svg.append(path);
    return svg;
  }

  // The same composer as Chat: a rounded box with the text on top and a round send button.
  function buildComposer() {
    const form = make("form", "bots-composer composer");
    const input = make("textarea");
    input.rows = 1;
    input.maxLength = 20000;
    input.placeholder = "Message this bot";
    input.setAttribute("aria-label", "Message this bot");
    const send = make("button", "button primary composer-send-btn");
    send.type = "submit";
    send.setAttribute("aria-label", "Send");
    send.title = "Send (Enter)";
    send.append(sendArrow());
    const hint = make("span", "bots-compose-hint");
    const bottom = make("div", "compose-bottom");
    const actions = make("div", "compose-actions");
    actions.append(send);
    bottom.append(hint, actions);
    const grow = () => {
      input.style.height = "auto";
      const borders = input.offsetHeight - input.clientHeight;
      const wanted = input.scrollHeight + borders;
      input.style.height = `${Math.min(wanted, COMPOSER_MAX_PX)}px`;
      input.style.overflowY = wanted > COMPOSER_MAX_PX ? "auto" : "hidden";
    };
    const syncSend = () => {
      send.disabled = input.disabled || !input.value.trim();
    };
    globalThis.RecodeBotsPanels?.enhanceComposer?.(actions, input, form, syncSend);
    input.addEventListener("input", () => {
      grow();
      syncSend();
    });
    input.addEventListener("keydown", (event) => {
      if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
        event.preventDefault();
        form.requestSubmit();
      }
    });
    // Clicking anywhere in the box puts the cursor in the text, as in Chat.
    form.addEventListener("pointerdown", (event) => {
      if (event.target === form || event.target === bottom || event.target === hint) {
        event.preventDefault();
        input.focus();
      }
    });
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      const text = input.value.trim();
      if (!text || input.disabled) return;
      const sent = await act(send, async () => {
        const id = await botFor(text);
        return api("POST", `/api/bots/${enc(id)}/events`, { text });
      });
      if (sent) {
        input.value = "";
        grow();
        await pollFeed();
        scrollToEnd(true);
      }
      syncSend();
      input.focus();
    });
    s.els.input = input;
    s.els.send = send;
    s.els.composeHint = hint;
    s.els.syncSend = syncSend;
    form.append(input, bottom);
    return form;
  }

  // ---- Status and list ---------------------------------------------------------------------

  async function refreshStatus() {
    try {
      s.status = await api("GET", "/api/bots/status");
    } catch {
      // A failed status poll keeps the last known state; the next poll tries again.
      return;
    }
    // With no project (the demo) the button stays, greyed out, so Bots can be found; it is hidden
    // only when someone turned bots off.
    const noProject = !s.status.enabled && s.status.reason === "no_project";
    if (s.nav) {
      s.nav.hidden = !s.status.enabled && !noProject;
      s.nav.classList.toggle("is-unavailable", noProject);
      if (noProject) s.nav.title = "Bots: open a project to use them";
    }
    if (!s.status.enabled) return;
    const count = Number(s.status.needs_you) || 0;
    if (s.badge) {
      s.badge.textContent = String(count);
      s.badge.hidden = count === 0;
    }
    if (s.built) renderPills();
  }

  function renderPills() {
    const jail = s.status?.jail || {};
    s.els.pills.replaceChildren(
      jail.available
        ? pill("Workers sandboxed", "ok")
        : pill("Sandbox unavailable", "bad"),
      s.status?.gh ? pill("GitHub CLI ready", "ok") : pill("GitHub CLI not found", "wait"),
    );
    if (!jail.available && jail.detail) s.els.pills.firstChild.title = jail.detail;
  }

  async function refreshList(force) {
    if (s.busy.list) return;
    s.busy.list = true;
    try {
      const bots = await api("GET", "/api/bots");
      const key = JSON.stringify(bots);
      if (!force && key === s.listKey) return;
      s.listKey = key;
      s.bots = bots;
      if (s.selectedId && !selectedBot()) s.selectedId = null;
      renderList();
      renderChatHead();
    } catch (error) {
      showStatus(error.message, true);
    } finally {
      s.busy.list = false;
    }
  }

  function cardLine(bot) {
    if (bot.state === "archived") return "Archived";
    if (bot.state === "paused") return "Paused";
    if (bot.thinking) return "Thinking…";
    if (bot.running_workers > 0) {
      return `${bot.running_workers} worker${bot.running_workers === 1 ? "" : "s"} running`;
    }
    if (bot.open_tasks > 0) return `${bot.open_tasks} open task${bot.open_tasks === 1 ? "" : "s"}`;
    return bot.last_event?.text || bot.responsibility || "Idle";
  }

  function renderList() {
    const cards = s.bots.map((bot) => {
      const card = make("button", `bots-card${bot.id === s.selectedId ? " is-active" : ""}`);
      card.type = "button";
      card.setAttribute("aria-current", bot.id === s.selectedId ? "true" : "false");
      const avatar = make("span", "bots-avatar", initial(bot.name));
      avatar.classList.toggle("is-paused", bot.state !== "active");
      avatar.classList.toggle("is-thinking", Boolean(bot.thinking));
      avatar.setAttribute("aria-hidden", "true");
      const end = make("span");
      if (bot.needs_you > 0) {
        end.className = "bots-count";
        end.textContent = String(bot.needs_you);
        end.setAttribute("aria-label", `${bot.needs_you} need you`);
      }
      card.append(avatar, make("span", "bots-card-name", bot.name), end, make("span", "bots-card-line", cardLine(bot)));
      card.addEventListener("click", () => select(bot.id));
      return card;
    });
    const chips = s.bots.map((bot) => {
      const chip = make("button", `bots-chip${bot.id === s.selectedId ? " is-active" : ""}`, bot.name);
      chip.type = "button";
      if (bot.needs_you > 0) chip.append(make("span", "bots-count", bot.needs_you));
      chip.addEventListener("click", () => select(bot.id));
      return chip;
    });
    if (!s.bots.length) cards.push(make("div", "bots-item-meta", "No bots yet."));
    s.els.list.replaceChildren(...cards);
    s.els.strip.replaceChildren(...chips);
    const count = selectedBot()?.needs_you || 0;
    s.els.inboxCount.textContent = String(count);
    s.els.inboxCount.hidden = count === 0;
  }

  function select(id) {
    if (!id || id === s.selectedId) return;
    s.selectedId = id;
    remember(id);
    s.pane = "chat";
    s.sideKey = "";
    renderList();
    renderChatHead();
    syncTabs();
    void loadFeed();
    void refreshSide(true);
  }

  function renderChatHead() {
    const bot = selectedBot();
    // Only an archived bot cannot be written to; with none selected, a message starts one.
    s.els.input.disabled = Boolean(bot && bot.state === "archived");
    s.els.syncSend();
    if (!bot) {
      s.els.chatHead.replaceChildren(make("div", "bots-chat-title", ""));
      s.els.input.placeholder = "Tell a new bot what to work on…";
      s.els.composeHint.textContent = "Your first message starts a bot for this project";
      renderEmptyFeed();
      return;
    }
    s.els.composeHint.textContent = bot.state === "archived" ? "This bot is archived" : "";
    const title = make("div", "bots-chat-title");
    const name = make("h2", null, bot.name);
    const tone = bot.state === "active" ? "ok" : bot.state === "paused" ? "wait" : null;
    name.append(pill(bot.state === "active" ? "Active" : bot.state === "paused" ? "Paused" : "Archived", tone));
    // Scripted mocks stand in for the model: say so, so a fixture is never mistaken for real work.
    if (bot.model?.lead_mock || bot.model?.worker_mock) name.append(pill("Fixture", "wait"));
    title.append(name, make("p", null, bot.responsibility));
    const actions = make("div", "bots-actions");
    if (bot.state !== "archived") {
      const next = bot.state === "active" ? "paused" : "active";
      const toggle = button(next === "paused" ? "Pause" : "Resume", "quiet");
      toggle.addEventListener("click", () =>
        act(toggle, async () => {
          await api("POST", `/api/bots/${enc(bot.id)}`, { state: next });
          await refreshList(true);
          await pollFeed();
        }),
      );
      actions.append(toggle);
    }
    s.els.chatHead.replaceChildren(title, actions);
    s.els.input.placeholder = `Message ${bot.name}`;
  }

  function renderEmptyFeed() {
    const empty = make("li", "bots-empty");
    empty.append(make("h3", null, s.bots.length ? "Pick a bot" : "No bots yet"));
    empty.append(
      make(
        "div",
        null,
        s.bots.length
          ? "Choose a bot on the left, or type below to start a new one."
          : "Type below to start one, or set one up in detail: keep CI green, triage labelled issues, or work through a backlog.",
      ),
    );
    if (!s.bots.length) empty.append(button("+ New bot", "primary", openCreate));
    s.els.feed.replaceChildren(empty);
    s.els.statusLine.replaceChildren();
  }

  // ---- Conversation ------------------------------------------------------------------------

  async function loadFeed() {
    const id = s.selectedId;
    if (!id) return;
    s.feed = { botId: id, cursor: 0, thinking: false, queued: false, state: null };
    s.els.feed.replaceChildren();
    try {
      const data = await api("GET", `/api/bots/${enc(id)}/events?limit=300`);
      if (s.selectedId !== id) return;
      appendEvents(data.events);
      applyFeedMeta(data);
      scrollToEnd(true);
    } catch (error) {
      showStatus(error.message, true);
    }
  }

  async function pollFeed() {
    const id = s.selectedId;
    if (!id || s.busy.feed || s.feed.botId !== id) return;
    s.busy.feed = true;
    try {
      const data = await api("GET", `/api/bots/${enc(id)}/events?after=${s.feed.cursor}`);
      if (s.selectedId !== id) return;
      const near = nearBottom();
      const added = appendEvents(data.events);
      applyFeedMeta(data);
      if (added && near) scrollToEnd(false);
    } catch (error) {
      showStatus(error.message, true);
    } finally {
      s.busy.feed = false;
    }
  }

  function appendEvents(events) {
    const fresh = (events || []).filter((event) => event.seq > s.feed.cursor);
    if (!fresh.length) return 0;
    const empty = s.els.feed.querySelector(".bots-empty");
    if (empty) empty.remove();
    s.els.feed.append(...fresh.map(eventNode));
    s.feed.cursor = fresh[fresh.length - 1].seq;
    while (s.els.feed.childElementCount > MAX_FEED_ITEMS) s.els.feed.firstElementChild.remove();
    return fresh.length;
  }

  function applyFeedMeta(data) {
    s.feed.cursor = Math.max(s.feed.cursor, Number(data.cursor) || 0);
    s.feed.thinking = Boolean(data.thinking);
    s.feed.queued = Boolean(data.queued_for_bot);
    s.feed.state = data.state;
    renderStatusLine();
  }

  function timeNode(ms) {
    const node = make("time", "bots-time", clock(ms));
    node.dateTime = new Date(ms).toISOString();
    node.title = new Date(ms).toLocaleString();
    return node;
  }

  function eventNode(event) {
    if (event.kind === "user_message" || event.kind === "bot_message") {
      const li = make("li", `bots-msg ${event.kind === "user_message" ? "is-user" : "is-bot"}`);
      li.append(make("div", "bots-bubble", event.text), timeNode(event.created_at_ms));
      return li;
    }
    const li = make("li", `bots-note tone-${TONES[event.kind] || "info"}`);
    const dot = make("span", "bots-note-dot");
    dot.setAttribute("aria-hidden", "true");
    const body = make("div", "bots-note-text");
    const [first, ...rest] = String(event.text || event.kind).split("\n");
    const more = rest.join("\n").trim();
    if (more) {
      const details = make("details");
      details.append(make("summary", null, first), make("pre", null, more));
      body.append(details);
    } else {
      body.textContent = first;
    }
    li.append(dot, body, timeNode(event.created_at_ms));
    return li;
  }

  function renderStatusLine() {
    const bot = selectedBot();
    const line = s.els.statusLine;
    if (!bot) return line.replaceChildren();
    if (s.feed.thinking) {
      const typing = make("div", "bots-typing");
      const dots = make("span", "bots-typing-dots");
      dots.setAttribute("aria-hidden", "true");
      dots.append(make("span"), make("span"), make("span"));
      typing.append(dots, make("span", null, `${bot.name} is thinking`));
      return line.replaceChildren(typing);
    }
    const text =
      s.feed.state === "archived"
        ? "Archived. This bot no longer runs."
        : s.feed.state === "paused"
          ? "Paused. Messages wait here until you resume it."
          : s.feed.queued
            ? `${bot.name} will read this next.`
            : "";
    line.replaceChildren(make("span", "bots-waiting", text));
  }

  function showStatus(message, isError) {
    if (!s.built) return;
    const node = make("span", isError ? "bots-error" : "bots-waiting", message);
    s.els.statusLine.replaceChildren(node);
  }

  function nearBottom() {
    const feed = s.els.feed;
    return feed.scrollHeight - feed.scrollTop - feed.clientHeight < NEAR_BOTTOM_PX;
  }

  function scrollToEnd(instant) {
    const feed = s.els.feed;
    feed.scrollTo({ top: feed.scrollHeight, behavior: instant ? "auto" : "smooth" });
  }

  // ---- Side panels -------------------------------------------------------------------------

  function selectTab(key) {
    if (key === "chat") {
      s.pane = "chat";
    } else {
      const changed = key !== s.tab;
      s.tab = key;
      s.pane = "side";
      if (changed) s.sideKey = "";
    }
    syncTabs();
    s.els.tabs.get(key)?.scrollIntoView({ block: "nearest", inline: "nearest" });
    if (key !== "chat") void refreshSide(true);
  }

  function syncTabs() {
    s.els.grid.dataset.pane = s.pane;
    for (const [key, tab] of s.els.tabs) {
      const active = key === "chat" ? s.pane === "chat" : key === s.tab;
      tab.classList.toggle("is-active", active);
      tab.setAttribute("aria-selected", String(active));
      tab.tabIndex = active ? 0 : -1;
    }
  }

  function context() {
    return {
      botId: s.selectedId,
      bot: selectedBot(),
      selectBot: select,
      getToken: () => (s.headers(false)?.Authorization || "").replace(/^Bearer\s+/i, ""),
      api, make, button, pill, act, enc, clock, when, duration, openSheet, closeSheet, showArtifact,
      refresh: () => refreshSide(true),
      refreshOthers: async () => {
        await refreshList(true);
        await pollFeed();
        void refreshStatus();
      },
      refreshAll: async () => {
        await refreshList(true);
        await pollFeed();
        await refreshSide(true);
        void refreshStatus();
      },
    };
  }

  async function refreshSide(force) {
    const panel = globalThis.RecodeBotsPanels?.[s.tab];
    const id = s.selectedId;
    if (!panel || (!id && !panel.global)) {
      s.els.side.replaceChildren(make("div", "bots-empty", id ? "" : "Pick a bot to see its work."));
      return;
    }
    if (!force && (!panel.live || s.sideDirty || s.busy.side)) return;
    s.busy.side = true;
    const tab = s.tab;
    try {
      const ctx = context();
      const data = await panel.load(ctx);
      if (s.selectedId !== id || s.tab !== tab) return;
      const key = JSON.stringify(data);
      if (!force && key === s.sideKey) return;
      s.sideKey = key;
      s.sideDirty = false;
      const scroll = s.els.side.scrollTop;
      s.els.side.replaceChildren(panel.render(ctx, data));
      if (!force) s.els.side.scrollTop = scroll;
    } catch (error) {
      s.els.side.replaceChildren(make("div", "bots-error", error.message));
    } finally {
      s.busy.side = false;
    }
  }

  // ---- Sheets: new bot and artifacts -------------------------------------------------------

  function onSheetKey(event) {
    if (event.key === "Escape") closeSheet();
  }

  function openSheet(title, body, wide) {
    closeSheet();
    s.lastFocus = document.activeElement;
    const sheet = make("div", "bots-sheet");
    sheet.setAttribute("role", "dialog");
    sheet.setAttribute("aria-modal", "true");
    sheet.setAttribute("aria-label", title);
    const card = make("div", `bots-sheet-card${wide ? " is-wide" : ""}`);
    const head = make("div", "bots-sheet-head");
    const close = button("Close", "quiet", closeSheet);
    head.append(make("h3", null, title), close);
    const content = make("div", "bots-sheet-body");
    content.append(body);
    card.append(head, content);
    sheet.append(card);
    sheet.addEventListener("click", (event) => {
      if (event.target === sheet) closeSheet();
    });
    document.addEventListener("keydown", onSheetKey);
    document.body.append(sheet);
    s.sheet = sheet;
    (card.querySelector("input, textarea, select") || close).focus();
  }

  function closeSheet() {
    if (!s.sheet) return;
    s.sheet.remove();
    s.sheet = null;
    document.removeEventListener("keydown", onSheetKey);
    s.lastFocus?.focus?.();
  }

  async function showArtifact(artifact) {
    const id = s.selectedId;
    try {
      const data = await api("GET", `/api/bots/${enc(id)}/artifacts/${enc(artifact.id)}`);
      const body = make("div");
      body.append(
        make("div", "bots-item-meta", `${data.artifact.kind} · ${data.artifact.bytes} bytes · ${when(data.artifact.created_at_ms)}`),
        globalThis.RecodeBotsPanels.codeBlock(make, data.text, data.artifact.kind === "patch"),
      );
      openSheet(artifact.label || artifact.kind, body, true);
    } catch (error) {
      showStatus(error.message, true);
    }
  }

  function openCreate() {
    const form = globalThis.RecodeBotsPanels?.createForm?.(context(), async (bot) => {
      closeSheet();
      await refreshList(true);
      select(bot.id);
    });
    if (form) openSheet("New bot", form, false);
  }

  // ---- Lifecycle ---------------------------------------------------------------------------

  // Size the view to the screen below it. Above it the dashboard may wrap or scroll, so the
  // offset is measured rather than assumed.
  function fitHeight() {
    if (!s.panel || s.panel.hidden) return;
    const top = s.panel.getBoundingClientRect().top + window.scrollY;
    s.panel.style.setProperty("--bots-top", `${Math.max(0, Math.round(top))}px`);
  }

  function loop() {
    s.tick += 1;
    if (isVisible()) {
      void pollFeed();
      if (s.tick % SIDE_EVERY_TICKS === 0) {
        void refreshList(false);
        void refreshSide(false);
      }
    }
    if (s.tick % STATUS_EVERY_TICKS === 0) void refreshStatus();
    setTimeout(loop, TICK_MS);
  }

  async function open() {
    if (!s.panel) return;
    if (!s.status) await refreshStatus();
    if (!s.status?.enabled) {
      const off = make("div", "bots-empty");
      if (s.status?.reason === "no_project") {
        off.append(make("h3", null, "Bots need a project"), make("div", null, s.status.message));
        const macApp = window.webkit?.messageHandlers?.recodeWindow;
        if (macApp) {
          off.append(button("Open a project…", "primary", () => macApp.postMessage({ action: "chooseProject" })));
        } else {
          off.append(make("code", null, "recode dashboard --project /path/to/project"));
        }
      } else {
        off.append(make("h3", null, "Bots are off"), make("div", null, s.status?.message || "Start a live session without RECODE_BOTS=0 to use them."));
      }
      s.panel.replaceChildren(off);
      s.built = false;
      return;
    }
    if (!s.built) build();
    fitHeight();
    renderPills();
    await refreshList(true);
    if (!s.selectedId) {
      const saved = remembered();
      const pick = s.bots.find((bot) => bot.id === saved) || s.bots[0];
      if (pick) select(pick.id);
      else renderChatHead();
    } else {
      await pollFeed();
      await refreshSide(true);
    }
  }

  function init(options) {
    s.headers = options.apiHeaders;
    s.nav = options.nav;
    s.badge = options.badge;
    s.panel = options.panel;
    void refreshStatus();
    window.addEventListener("resize", fitHeight);
    setTimeout(loop, TICK_MS);
  }

  globalThis.RecodeBots = { init, open };
})();

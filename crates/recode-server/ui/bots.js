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
  const KINDS_BY_TONE = {
    bad: ["task_failed", "lead_failed", "conflict", "stale", "refused", "controller_error", "task_rejected"],
    wait: ["task_retry", "lead_retry", "budget", "asked", "publish_retry", "uncertain", "schedule_skipped"],
    run: ["task_started", "worker_result", "repo_event", "schedule_fired", "task_created"],
    ok: ["approved", "publish_result", "pr_merged", "task_accepted", "memory_recorded", "bot_created"],
  };
  const TONES = Object.fromEntries(Object.entries(KINDS_BY_TONE).flatMap(([tone, kinds]) => kinds.map((kind) => [kind, tone])));

  const s = {
    headers: () => ({}),
    nav: null,
    badge: null,
    panel: null,
    built: false,
    status: null,
    statusError: "",
    bots: [],
    listKey: "",
    selectedId: null,
    feed: { botId: null, cursor: 0, thinking: false, queued: false, state: null },
    tab: "work",
    pane: "chat",
    sideKey: "",
    sideDirty: false,
    busy: { feed: false, side: false, list: null, send: false },
    acting: 0,
    els: {},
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
    if (onClick) node.addEventListener("click", () => onClick(node));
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

  /** Runs `work`. Until it is done the panel does not change on its own. */
  async function busy(work) {
    s.acting += 1;
    try {
      return await work();
    } finally {
      s.acting -= 1;
    }
  }

  // Run `work` with `control` disabled. What went wrong stands in `errorEl` until the next press.
  async function act(control, work, errorEl = s.els.wrong) {
    control.disabled = true;
    errorEl.textContent = "";
    try {
      return await busy(work);
    } catch (error) {
      errorEl.textContent = error.message;
      return undefined;
    } finally {
      control.disabled = false;
    }
  }

  function wrongLine() {
    const node = make("p", "bots-error");
    node.setAttribute("role", "alert");
    return node;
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

  const botsHead = (...actions) =>
    screenHead("Bots", "A bot keeps working on this project while you do something else, and asks you before anything leaves this computer.", ...actions);

  function build() {
    s.built = true;
    s.els.pills = make("div", "bots-pills");
    const head = botsHead(s.els.pills, button("New bot", "", openCreate));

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
    s.els.headWrong = wrongLine();
    s.els.wrong = wrongLine();
    s.els.feed = make("ol", "bots-feed");
    s.els.feed.setAttribute("aria-live", "polite");
    s.els.feed.setAttribute("aria-relevant", "additions");
    s.els.statusLine = make("div", "bots-status-line");
    s.els.statusLine.setAttribute("aria-live", "polite");
    chat.append(s.els.chatHead, s.els.headWrong, s.els.feed, s.els.statusLine, s.els.wrong, buildComposer());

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
    // The Chat send button's arrow, so both composers look the same.
    const arrow = document.querySelector("#send svg")?.cloneNode(true);
    if (arrow) send.append(arrow);
    else send.textContent = "Send";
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
      if (!text || input.disabled || s.busy.send) return;
      s.busy.send = true;
      const sent = await act(send, async () => {
        const id = await botFor(text);
        return api("POST", `/api/bots/${enc(id)}/events`, { text });
      }, s.els.wrong);
      s.busy.send = false;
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

  async function refreshStatus() {
    try {
      s.status = await api("GET", "/api/bots/status");
    } catch (error) {
      // A failed status poll keeps the last known state; the next poll tries again.
      s.statusError = error.message;
      return;
    }
    // With no project (the demo) the button stays, greyed out, so Bots can be found; it is hidden
    // only when someone turned bots off.
    const noProject = !s.status.enabled && s.status.reason === "no_project";
    if (s.nav) {
      s.nav.hidden = !s.status.enabled && !noProject;
      s.nav.classList.toggle("is-unavailable", noProject);
      if (noProject) s.nav.title = "Bots: open a folder to use them";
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
    // Only what is in the way is said.
    const inTheWay = [];
    if (!jail.available) {
      const sandbox = pill("No sandbox for its commands", "bad");
      if (jail.detail) sandbox.title = jail.detail;
      inTheWay.push(sandbox);
    }
    if (!s.status?.gh) inTheWay.push(pill("GitHub CLI is not installed", "wait"));
    s.els.pills.replaceChildren(...inTheWay);
  }

  // After a change it is read again at once, and what an older look still brings does not count.
  async function refreshList(force) {
    if (s.busy.list && !force) return;
    const look = (s.busy.list = {});
    try {
      const bots = await api("GET", "/api/bots");
      if (s.busy.list !== look) return;
      const key = JSON.stringify(bots);
      if (!force && key === s.listKey) return;
      s.listKey = key;
      s.bots = bots;
      if (s.selectedId && !selectedBot()) s.selectedId = null;
      renderList();
      renderChatHead();
    } catch (error) {
      if (s.busy.list === look) showStatus(error.message, true);
    } finally {
      if (s.busy.list === look) s.busy.list = null;
    }
  }

  function cardLine(bot) {
    if (bot.state === "archived") return "Archived";
    if (bot.state === "paused") return "Paused";
    if (bot.thinking) return "Thinking…";
    if (bot.running_workers > 0) return `Working on ${bot.running_workers} task${bot.running_workers === 1 ? "" : "s"}`;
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
    s.els.grid.classList.toggle("has-no-bots", s.bots.length === 0);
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
    s.els.headWrong.textContent = s.els.wrong.textContent = "";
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
    if (bot.model?.lead_mock || bot.model?.worker_mock) name.append(pill("Scripted, not a model", "wait"));
    title.append(name, make("p", null, bot.responsibility));
    const actions = make("div", "bots-actions");
    if (bot.state !== "archived") {
      const next = bot.state === "active" ? "paused" : "active";
      const change = async () => {
        await api("POST", `/api/bots/${enc(bot.id)}`, { state: next });
        await refreshList(true);
        await pollFeed();
      };
      actions.append(button(next === "paused" ? "Pause" : "Resume", "quiet", (toggle) => act(toggle, change, s.els.headWrong)));
    }
    s.els.chatHead.replaceChildren(title, actions);
    s.els.input.placeholder = `Message ${bot.name}`;
  }

  function renderEmptyFeed() {
    const empty = make("li", "bots-empty");
    empty.append(
      s.bots.length
        ? emptyScreen("No bot chosen", "Choose one on the left, or write below to start another.")
        : emptyScreen(
            "No bots yet",
            "It can keep the tests passing, look through new issues, or work through a list. Write below what it should do, or set one up in detail.",
            button("Make a bot", "primary", openCreate),
          ),
    );
    s.els.feed.replaceChildren(empty);
    s.els.statusLine.replaceChildren();
  }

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
    s.els.statusLine.replaceChildren(make("span", isError ? "bots-error" : "bots-waiting", message));
  }

  function nearBottom() {
    const feed = s.els.feed;
    return feed.scrollHeight - feed.scrollTop - feed.clientHeight < NEAR_BOTTOM_PX;
  }

  function scrollToEnd(instant) {
    const feed = s.els.feed;
    feed.scrollTo({ top: feed.scrollHeight, behavior: instant ? "auto" : "smooth" });
  }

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
      openBot,
      getToken: () => (s.headers(false)?.Authorization || "").replace(/^Bearer\s+/i, ""),
      api, make, button, pill, act, busy, wrongLine, enc, clock, when, duration, showArtifact,
      // For the sheets of the Cloud panel that Home has as well.
      openSheet: (title, body, wide) => openSheet(title, body, { wide: Boolean(wide) }),
      closeSheet,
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

  /** Goes to `tab` of a bot, also when it is the open one. */
  function openBot(id, tab) {
    select(id);
    selectTab(tab);
  }

  /** Whether the panel may change on its own: nothing is being written, pressed or asked in it. */
  const isSideFree = () => !s.sideDirty && s.acting === 0 && !s.els.side.querySelector("[data-holds]");

  /** Draws the panel anew. What has a `data-keep` stays as the person left it: open, written in, or read. */
  function redrawSide(content) {
    const marked = () => s.els.side.querySelectorAll("[data-keep]");
    const kept = new Map([...marked()].map((node) => [node.dataset.keep, node]));
    const at = document.activeElement?.dataset?.keep;
    s.els.side.replaceChildren(content);
    for (const node of marked()) {
      const was = kept.get(node.dataset.keep);
      if (!was) continue;
      if (node.tagName === "DETAILS") node.open = was.open;
      else if ("value" in was) node.value = was.value;
      else Object.assign(node, { textContent: was.textContent, hidden: was.hidden });
      if (at === node.dataset.keep) node.focus();
    }
  }

  async function refreshSide(force) {
    const panel = globalThis.RecodeBotsPanels?.[s.tab];
    const id = s.selectedId;
    if (!panel || (!id && !panel.global)) {
      s.els.side.replaceChildren(make("div", "bots-empty", id ? "" : "Here is what a bot has done, once there is one."));
      return;
    }
    if (!force && (!panel.live || s.busy.side || !isSideFree())) return;
    s.busy.side = true;
    const tab = s.tab;
    try {
      const ctx = context();
      const data = await panel.load(ctx);
      if (s.selectedId !== id || s.tab !== tab) return;
      const key = JSON.stringify(data);
      if (!force && (key === s.sideKey || !isSideFree())) return;
      s.sideKey = key;
      s.sideDirty = false;
      const scroll = s.els.side.scrollTop;
      redrawSide(panel.render(ctx, data));
      if (!force) s.els.side.scrollTop = scroll;
    } catch (error) {
      s.sideKey = "";
      s.els.side.replaceChildren(make("div", "bots-error", error.message));
    } finally {
      s.busy.side = false;
    }
  }

  /** Opens a file that a bot left. Whoever asks for it says what went wrong. */
  async function showArtifact({ id }) {
    const { artifact, text } = await api("GET", `/api/bots/${enc(s.selectedId)}/artifacts/${enc(id)}`);
    const { fileName, codeBlock } = globalThis.RecodeBotsPanels;
    const body = document.createDocumentFragment();
    body.append(
      make("p", null, `${Number(artifact.bytes).toLocaleString()} bytes, from ${when(artifact.created_at_ms)}`),
      codeBlock(make, text, artifact.kind === "patch"),
    );
    openSheet(fileName(artifact), body, { wide: true });
  }

  function openCreate() {
    const form = globalThis.RecodeBotsPanels?.createForm?.(context(), async (bot) => {
      closeSheet();
      await refreshList(true);
      select(bot.id);
    });
    if (form) openSheet("New bot", form);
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

  let requestedTab;
  async function open() {
    if (!s.panel) return;
    if (!s.status) await refreshStatus();
    if (!s.status?.enabled) {
      let off;
      if (!s.status) {
        off = emptyScreen("Bots cannot be shown now", s.statusError, button("Try again", "primary", open));
      } else if (s.status.reason === "no_project") {
        const macApp = window.webkit?.messageHandlers?.recodeWindow;
        const how = macApp
          ? button("Open a folder…", "primary", () => macApp.postMessage({ action: "chooseProject" }))
          : make("code", null, "recode dashboard --project /path/to/folder");
        off = emptyScreen("Bots need a folder", s.status.message, how);
      } else {
        off = emptyScreen("Bots are off", s.status.message || "They are turned off in the settings of Recodeing.");
      }
      s.panel.replaceChildren(botsHead(), off);
      s.built = false;
      return;
    }
    if (!s.built) build();
    const tab = requestedTab;
    requestedTab = null;
    renderPills();
    await refreshList(true);
    if (!s.selectedId) {
      const saved = remembered();
      const pick = s.bots.find((bot) => bot.id === saved) || s.bots[0];
      if (pick) select(pick.id);
      else {
        renderChatHead();
        await refreshSide(true);
      }
    } else {
      await pollFeed();
      await refreshSide(true);
    }
    if (tab) selectTab(tab);
  }

  function init(options) {
    s.headers = options.apiHeaders;
    s.nav = options.nav;
    s.badge = options.badge;
    s.panel = options.panel;
    void refreshStatus();
    setTimeout(loop, TICK_MS);
  }

  globalThis.RecodeBots = { init, open, requestTab(tab) { requestedTab = tab; } };
})();

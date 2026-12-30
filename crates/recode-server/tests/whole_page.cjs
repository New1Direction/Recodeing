"use strict";
// The dashboard page without a browser: the markup of ui/index.html and the page's own scripts, against a dashboard
// that the test plays. Time stands still until the test lets it pass. What needs layout is tested in Chrome, by
// bench/two-chats.

const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { dashboardScript } = require("./page_script.cjs");
const assert = require("node:assert/strict");
const { Element, Event, Node, markup, smallDocument } = require("./small_dom.cjs");

const ui = (name) => fs.readFileSync(path.join(__dirname, "../ui", name), "utf8");
const BEFORE = [
  "dollars.js", "receipt.js", "commands.js", "change-review.js", "chat-activity.js", "chat-images.js", "chat-media.js", "changes-panel.js", "run-choices.js",
];
const TOKEN = "a".repeat(64);
const nothing = () => {};

const READY = {
  type: "dashboard", subtype: "ready", format: "recode-dashboard@v2", project: "/work/shop", provider: "anthropic",
  model: "claude-opus-5-5", orchestrator: "smart", available_models: [
    { provider: "anthropic", model: "claude-opus-5-5" }, { provider: "anthropic", model: "claude-sonnet-5-6" },
  ],
  mode: "live", gate: "workspace", booth: "required", provider_verified: false, editor_context: null, resumed: false,
  start_missing: false, take_id: null, role: "owner", subscribers: 1,
};

/** Text that a model writes, as it comes. */
const piece = (text) => ({ type: "stream_event", event: { type: "content_block_delta", index: 0, delta: { type: "text_delta", text } } });
const system = (subtype, more = {}) => ({ type: "system", subtype, ...more });
const dashboard = (subtype, more = {}) => ({ type: "dashboard", subtype, ...more });
/** What the agent says when it takes a message, and when a reply is complete. */
const user = (text, delivery = "line_up") => ({ type: "user", delivery, message: { content: [{ type: "text", text }] } });
const reply = (text, id = "msg_1") => ({ type: "assistant", message: { id, content: [{ type: "text", text }] } });
Object.assign(exports, { READY, dashboard, piece, reply, system, user });

/** A socket of the page, seen from the dashboard. */
class Line {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSING = 2;
  static CLOSED = 3;
  constructor(url, protocols) {
    const { pathname, searchParams } = new URL(url);
    const { rejoins, ...asks } = Object.fromEntries(searchParams);
    Object.assign(this, { pathname, protocols, asks, rejoins, readyState: 0, got: [], listeners: {}, number: 0 });
  }
  addEventListener(name, run) {
    (this.listeners[name] ??= []).push(run);
  }
  tell(name, event = {}) {
    for (const run of this.listeners[name] ?? []) run(event);
  }
  /** The page sends. */
  send(text) {
    if (this.readyState !== 1) throw new Error("the line is not open");
    this.got.push(JSON.parse(text));
  }
  close() {
    this.drop();
  }
  /** The dashboard lets the page in, and tells it what it needs first. */
  open(more = {}, ...then) {
    this.readyState = 1;
    this.tell("open");
    this.say({ ...READY, ...more }, ...then);
    return this;
  }
  say(...events) {
    for (const event of events) this.tell("message", { data: JSON.stringify(event) });
  }
  /** Lines that the dashboard keeps have a number. */
  keep(...events) {
    this.say(...events.map((event) => ({ n: ++this.number, ...event })));
  }
  drop() {
    if (this.readyState === 3) return;
    this.readyState = 3;
    this.tell("close");
  }
}

/** `kept` is what this tab remembers over a reload: pass the one of the page before. `before` are scripts that run before
 *  the page's own. */
exports.openPage = ({ kept = new Map([["recode-session-token", TOKEN]]), answers = {}, token = TOKEN, before = [] } = {}) => {
  const document = smallDocument(ui("index.html"));
  const timers = new Map();
  const asked = [];
  const lines = [];
  let now = 1_000;
  let ids = 0;
  let chats = 0;

  const later = (run, ms = 0) => (timers.set(++ids, { run, at: now + Number(ms) }), ids);
  const storage = (map) => ({
    getItem: (name) => map.get(name) ?? null,
    setItem: (name, value) => void map.set(name, String(value)),
    removeItem: (name) => void map.delete(name),
  });
  const known = {
    "GET /api/auth": () => ({ authenticated: true, live_ui: false }),
    "GET /api/takes": () => ({ takes: [] }),
    "POST /api/takes/new": () => ({ status: "ready", mode: "live", chat: `chat-${++chats}` }),
    ...answers,
  };
  const fetch = async (where, { method = "GET", headers = {}, body } = {}) => {
    asked.push({ what: `${method} ${where}`, headers, body: typeof body === "string" ? JSON.parse(body) : body });
    const answer = await known[`${method} ${where}`]?.(asked.at(-1));
    const is = answer ? (answer.code ?? 200) : 404;
    return { ok: is < 400, status: is, headers: { get: () => "application/json" }, body: answer?.stream, json: async () => answer ?? {} };
  };

  const listeners = new Node("#window");
  const observers = [];
  const measured = [];
  const page = vm.createContext({
    document, Node, Element, HTMLElement: Element, HTMLSelectElement: Element, Event, CustomEvent: Event, URL, URLSearchParams, TextEncoder, TextDecoder,
    console, structuredClone, queueMicrotask, fetch, crypto, AbortController, CSS: { escape: String },
    WebSocket: class extends Line {
      constructor(...asks) {
        super(...asks);
        lines.push(this);
      }
    },
    MutationObserver: class {
      constructor(run) { this.run = run; }
      observe(node) { observers.push({ node, run: this.run }); }
      disconnect() {}
    },
    ResizeObserver: class {
      constructor(run) { measured.push(run); }
      observe() {}
      unobserve() {}
      disconnect() {}
    },
    location: { protocol: "http:", host: "127.0.0.1:4100", hash: "", pathname: "/", search: "" },
    history: { replaceState: nothing },
    navigator: { clipboard: { writeText: async () => {} }, language: "en" },
    sessionStorage: storage(kept), localStorage: storage(new Map()),
    matchMedia: () => ({ matches: false, addEventListener: nothing }),
    getComputedStyle: () => ({}), getSelection: () => null, confirm: () => true,
    performance: { now: () => now }, innerWidth: 1280, innerHeight: 800,
    setTimeout: later, requestAnimationFrame: (run) => later(run, 16), requestIdleCallback: nothing,
    clearTimeout: (id) => timers.delete(id), cancelAnimationFrame: (id) => timers.delete(id),
    setInterval: nothing, clearInterval: nothing,
    addEventListener: (...how) => listeners.addEventListener(...how),
    removeEventListener: (...how) => listeners.removeEventListener(...how),
    dispatchEvent: (event) => listeners.dispatchEvent(event),
  });
  page.window = page.self = page;
  if (token !== TOKEN) kept.set("recode-session-token", token);
  for (const name of [...BEFORE, ...before]) vm.runInContext(ui(name), page, { filename: name });
  vm.runInContext(dashboardScript(), page, { filename: "dashboard.js" });
  document.readyState = "complete";
  vm.runInContext(ui("composer-context.js"), page, { filename: "composer-context.js" });

  const $ = (id) => document.getElementById(id);
  const settle = async () => {
    for (let turn = 0; turn < 12; turn += 1) await new Promise(setImmediate);
  };
  return {
    $, asked, document, kept, lines, page, settle,
    /** The value of a name that the page's scripts share. */
    of: (name) => vm.runInContext(name, page),
    /** The last socket that the page opened. */
    line: () => lines.at(-1),
    /** Lets time pass, and what waited for it happen, in its order. */
    async pass(ms) {
      const until = now + ms;
      for (;;) {
        await settle();
        const [id, next] = [...timers].filter(([, one]) => one.at <= until).sort(([, a], [, b]) => a.at - b.at)[0] ?? [];
        if (!next) break;
        timers.delete(id);
        now = Math.max(now, next.at);
        next.run(now);
      }
      now = until;
      await settle();
    },
    /** As a person does it: letter by letter there is only what is in the box in the end. */
    type(text) {
      const box = $("prompt");
      box.focus();
      box.value = text;
      box.setSelectionRange(text.length, text.length);
      box.dispatchEvent(new Event("input", { bubbles: true }));
    },
    async enter(more = {}) {
      $("prompt").dispatchEvent(new Event("keydown", { key: "Enter", bubbles: true, ...more }));
      await settle();
    },
    window: (name, more) => listeners.dispatchEvent(new Event(name, more)),
    /** Tells the scripts that watch `node` that it changed. The page itself has nobody that notices. */
    changed: (node) => { for (const one of observers) if (one.node === node) one.run([]); },
    /** Tells the scripts that watch sizes that the browser laid `target` out, or no longer does. */
    sized: (target, height) => { for (const run of measured) run([{ target, contentRect: { height } }]); },
    /** Runs another script of the page, as index.html does after the ones above. */
    load: (name) => vm.runInContext(ui(name), page, { filename: name }),
    /** Loads these files as a browser does: each when the page asks for it, and once. */
    loadsParts(...names) {
      const waiting = new Set(names);
      page.loadPart = async (name) => {
        if (waiting.delete(name)) vm.runInContext(ui(`${name}.js`), page, { filename: `${name}.js` });
      };
    },
    /** All that the reader sees: the page without the list on the left and without what is hidden. */
    screen() {
      const seen = document.body.cloneNode(true);
      for (const one of seen.all()) if (one.hidden || one.id === "rail-convs-list") one.remove();
      return markup(seen);
    },
    thread: () => $("timeline").textContent,
    rows: (selector = ".entry") => $("timeline").querySelectorAll(selector),
    list: () => $("rail-convs-list").children,
  };
};

// What the tests of several chats do again and again.

const messages = (line) => line.got.filter((one) => one.type === "user").map((one) => one.message.content);

/** The dashboard passes the page's last message on, and the agent takes it. */
function takes(line, { waits = false } = {}) {
  const { id, delivery, message } = line.got.filter((one) => one.type === "user").at(-1);
  if (id) line.keep(dashboard("sent", { id, delivery, text: message.content, input_line: line.got.length }));
  if (!waits) line.keep(user(message.content, delivery));
}

async function say(page, text, how) {
  page.type(text);
  await page.enter(how);
}

/** A page with a chat whose agent works on `task`. */
async function atWork(task = "Fix the limiter", more = {}) {
  const page = exports.openPage(more);
  await page.settle();
  const a = page.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  await say(page, task);
  takes(a);
  a.say(piece("I look at the limiter"));
  await page.pass(50);
  return { page, a };
}

/** The same, and then a second chat, which is on the screen. */
async function withSecond(more) {
  const { page, a } = await atWork(undefined, more);
  page.$("rail-new-chat-btn").click();
  await page.settle();
  const b = page.line();
  if (b !== a) b.open({ chat: "chat-1" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  return { page, a, b };
}

const entryOf = (page, words) => {
  const found = page.list().find((one) => one.textContent.includes(words));
  assert.ok(found, `the list on the left names "${words}"`);
  return found;
};
const show = (page, words) => entryOf(page, words).click();

Object.assign(exports, { atWork, entryOf, messages, say, show, takes, withSecond });

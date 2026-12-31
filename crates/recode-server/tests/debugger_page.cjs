"use strict";
// The page with a chat whose agent has worked, and a server that tells the debugger what was recorded of it. What is drawn,
// and how fast, is tested in Chrome (bench/thread-debugger).
const assert = require("node:assert/strict");
const { dashboard, openPage, system } = require("./whole_page.cjs");
const { words } = require("./at_the_page.cjs");
const { Event } = require("./small_dom.cjs");
const { KINDS, LANES, STATES } = require("../ui/debugger-time.js");

const T = 1_798_000_000_000_000;
const at = (ms) => T + ms * 1000;
const PARTS = [
  "debugger", "debugger-time", "debugger-words", "debugger-data", "debugger-dock", "debugger-lanes", "debugger-list", "debugger-step",
  "diff-view",
];

/** A step as the server tells it in full. The times are milliseconds after the chat began. */
const step = (id, kind, lane, [from, until], more = {}) => ({
  id, kind, lane, row: 0, by: 0, turn: 2, parent: 2, start: at(from), end: until === null ? null : at(until), mid: null, state: "done", name: "", label: "", of: null, ...more,
});
const MODEL = "anthropic/claude-sonnet-5-6";
/** A question, two requests with a call each, of which the second fails, and an answer. */
const STEPS = [
  step(1, "message", "you", [0, 0], { name: "normal", label: "The total is wrong", parent: null, of: "msg_1" }),
  step(2, "turn", "agent", [0, 900], { label: "The total is wrong", parent: 1, of: "run_1" }),
  step(3, "request", "models", [10, 200], { name: MODEL, label: "I look at the cart.", mid: at(60), of: "msg_2" }),
  step(4, "tool", "tools", [210, 230], { name: "read_file", label: "src/cart.mjs", parent: 3, of: "call_1" }),
  step(5, "request", "models", [240, 400], { name: MODEL, label: "Now the tests.", mid: at(300), of: "msg_3" }),
  step(6, "tool", "tools", [410, 600], { name: "execute_command", label: "node --test", parent: 5, state: "failed", of: "call_2" }),
  step(7, "command", "commands", [420, 590], { name: "sandbox", parent: 6, state: "failed" }),
  step(8, "request", "models", [610, 900], { name: MODEL, label: "It is rounded twice.", mid: at(700), of: "msg_4" }),
];

const slim = (event) => [
  event.id, KINDS.indexOf(event.kind), LANES.indexOf(event.lane), event.row, event.by, STATES.indexOf(event.state), event.start, event.end, event.mid,
  event.name, event.label, event.parent, event.turn, event.of,
];

/** What the server knows of a chat. `more` answers what comes after the chat's own address, by the beginning of that. */
function recorded(events = STEPS, more = {}) {
  const it = { events: [...events], isOpen: false, streams: [], refuses: null };
  const last = () => Math.max(T, ...it.events.map((event) => event.end ?? event.start));
  const state = () => ({
    now: last() + 1000, is_behind: false, events: it.events.length, failures: it.events.filter((event) => event.state === "failed").length,
    lanes: [...new Set(it.events.map((event) => event.lane))].map((lane) => [lane, 1]), is_open: it.isOpen, last: last(),
  });
  const named = () => Object.values(Object.groupBy(it.events, ({ kind, name }) => `${kind} ${name}`))
    .map((all) => ({ kind: all[0].kind, name: all[0].name, count: all.length, failed: all.filter((event) => event.state === "failed").length }));
  const fits = (event) => ({ kinds, states, names, text }) =>
    (!kinds || kinds.includes(event.kind)) && (!states || states.includes(event.state)) && (!names || names.includes(event.name)) && (!text || event.label.includes(text));
  const wanted = (query) => JSON.parse(query.filter ?? "{}");
  const byId = (id) => it.events.find((event) => event.id === Number(id));
  it.answers = {
    "": () => ({ ...state(), title: "The total is wrong", root: "/work/shop", disk: { recording: 4000, texts: 2000, contents: 0, index: 9000 }, summary: { ...state(), turns: 1, recorded: it.events.length, names: named(), agents: [], busy: [[T, last()]], lost: 0, damaged: 0, unknown: 0, is_full: false } }),
    "/window": () => ({ ...state(), shown: it.events.map(slim), crowds: [] }),
    "/events": (query) => ({ events: it.events.filter((event) => event.id > Number(query.after ?? 0) && fits(event)(wanted(query))), next: null }),
    "/jump": (query) => {
      const from = Number(query.from ?? it.events.length + 1);
      const all = it.events.filter((event) => fits(event)(wanted(query)));
      return (query.to === "next" ? all.find((event) => event.id > from) : all.findLast((event) => event.id < from)) ?? null;
    },
    "/find": (query) => it.events.find((event) => event.of === query.of) ?? null,
    "/events/": (query, id) => {
      const event = byId(id);
      const led = [];
      for (let above = byId(event.parent); above; above = byId(above.parent)) led.push(above);
      return { event, led, parts: it.events.filter((one) => one.parent === event.id), has_more_parts: false, files: [], files_count: 0, reason: event.state === "failed" ? "exit_1" : null };
    },
    "/trail/": () => ({ led: [], inside: [], first: null, later: [], later_count: 0, again: [], suspects: null }),
    ...more,
  };
  it.answer = async (rest, { method = "GET", signal, body } = {}) => {
    const { pathname, searchParams } = new URL(rest, "http://localhost/");
    if (it.refuses) return { ok: false, status: it.refuses.status, json: async () => it.refuses.said };
    if (rest === "/live") {
      let put;
      const stream = new ReadableStream({ start: (controller) => { put = controller; } });
      const line = { isClosed: false, say: (said) => put.enqueue(new TextEncoder().encode(`data: ${JSON.stringify(said)}\n\n`)) };
      signal.addEventListener("abort", () => { line.isClosed = true; put.error(new Error("aborted")); });
      it.streams.push(line);
      return { ok: true, status: 200, body: stream };
    }
    const [, part, id = ""] = pathname.match(/^\/?((?:[a-z]+\/)?)(.*)$/);
    const name = part ? `/${part}` : `/${id}`.replace(/^\/$/, "");
    const how = Object.keys(it.answers).filter((one) => pathname === (one || "/") || (one.endsWith("/") && pathname.startsWith(one))).sort((a, b) => b.length - a.length)[0] ?? name;
    const said = await it.answers[how]?.(Object.fromEntries(searchParams), decodeURIComponent(pathname.slice(how.length)), { method, body: body ? JSON.parse(body) : undefined });
    const code = said?.code_ ?? 200;
    return { ok: code < 400, status: code, json: async () => structuredClone(said?.said_ ?? said) };
  };
  /** Something happens in the chat, and the server tells it. */
  it.goesOn = (...news) => {
    for (const event of news) {
      const place = it.events.findIndex((one) => one.id === event.id);
      if (place < 0) it.events.push(event);
      else it.events[place] = event;
    }
    it.streams.at(-1).say({ ...state(), changed: news.map(slim) });
  };
  return it;
}

/** What the agent said and did, as the chat shows it. */
const SAID = [
  { type: "user", message: { id: "msg_1", content: [{ type: "text", text: "The total is wrong" }] } },
  { type: "assistant", message: { id: "msg_2", content: [{ type: "text", text: "I look at the cart." }, { type: "tool_use", id: "call_1", name: "read_file", input: { path: "src/cart.mjs" } }] } },
  system("tool_started", { tool_use_id: "call_1", name: "read_file", input: { path: "src/cart.mjs" } }),
  { type: "user", tool: { name: "read_file" }, message: { content: [{ type: "tool_result", tool_use_id: "call_1", content: "1 line" }] } },
  { type: "assistant", message: { id: "msg_3", content: [{ type: "text", text: "Now the tests." }, { type: "tool_use", id: "call_2", name: "execute_command", input: { command: "node --test" } }] } },
  system("tool_started", { tool_use_id: "call_2", name: "execute_command", input: { command: "node --test" } }),
  { type: "user", tool: { name: "execute_command" }, message: { content: [{ type: "tool_result", tool_use_id: "call_2", content: "1 failed", is_error: true }] } },
  { type: "assistant", message: { id: "msg_4", content: [{ type: "text", text: "It is rounded twice." }] } },
  system("turn_finished", { stop_reason: "end_turn" }), system("idle"),
];

/** The page with that chat. `threads` is what is recorded, by the saved id of the chat: `tk_a` is on the screen. */
async function withChat({ threads = { tk_a: recorded() }, said = SAID, take = "tk_a", answers } = {}) {
  const page = openPage({ answers });
  const asked = [];
  const loaded = [];
  const { fetch } = page.page;
  page.page.fetch = async (where, more = {}) => {
    const [, id, rest] = String(where).match(/^\/api\/debugger\/threads\/([^/?]+)(.*)$/) ?? [];
    if (!id) return fetch(where, more);
    asked.push(`${more.method ?? "GET"} ${rest}`);
    const thread = threads[id];
    return thread ? thread.answer(rest, more) : { ok: false, status: 404, json: async () => ({ error: "take_not_found", message: "The open project has no saved chat with this name." }) };
  };
  await page.settle();
  const line = page.line().open({ chat: "chat-a", take_id: take }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  line.keep(...said);
  await page.pass(50);
  page.loadsParts(...PARTS);
  const { loadPart } = page.page;
  page.page.loadPart = async (name) => {
    if (name.startsWith("debugger") && !loaded.includes(name)) loaded.push(name);
    return loadPart(name);
  };

  const dock = () => page.$("debugger");
  const find = (selector) => dock()?.querySelector(selector) ?? null;
  /** The details wait a moment for the next step, so there is time for them after each key. */
  const key = async (target, name, { wait = 200, ...more } = {}) => {
    const event = new Event("keydown", { key: name, bubbles: true, cancelable: true, ...more });
    target.dispatchEvent(event);
    await page.pass(wait);
    return event;
  };
  const toggle = async () => {
    await key(page.document.activeElement ?? page.document.body, "j", { metaKey: true });
    await page.pass(200);
  };
  return {
    ...page, line, threads, asked: page.asked, asks: asked, loaded, dock, find, key, toggle,
    press: async (name) => {
      const button = dock().querySelectorAll("button").find((one) => (one.getAttribute("aria-label") ?? one.textContent) === name);
      assert.ok(button, `there is a button "${name}"`);
      assert.ok(!button.disabled, `"${name}" can be pressed`);
      button.click();
      await page.pass(200);
    },
    /** The steps in the list, in words. */
    steps: () => dock().querySelectorAll(".dbg-step").filter((row) => !row.hidden).map((row) => row.childNodes.map(words).filter(Boolean).join(" ")),
    /** The step that is looked at, and the row of the chat that is marked for it. */
    step: () => words(find(".dbg-head h3")),
    marked: () => page.rows(".is-at-step").map(words),
  };
}

module.exports = { MODEL, SAID, STEPS, T, at, recorded, step, withChat };

"use strict";
// The page with a chat whose agent has worked, and a server that tells the debugger what was recorded of it. What is drawn,
// and how fast, is tested in Chrome (bench/thread-debugger).
const assert = require("node:assert/strict");
const { after } = require("node:test");
const { dashboard, openPage, system } = require("./whole_page.cjs");
const { words } = require("./at_the_page.cjs");
const { Event } = require("./small_dom.cjs");
const { KINDS, LANES, STATES } = require("../ui/debugger-time.js");
/** What each answer of the real server is made of. Two tests of the server write it (shapes.rs and branches/shapes.rs in
 *  src/debugger_api/tests). */
const ANSWERS = { ...require("./debugger-answers.json"), ...require("./debugger-branches-answers.json") };
/** What is the same in every answer that has it, and stands there once. */
const KEPT = ["event", "group"];

const T = 1_798_000_000_000_000;
const at = (ms) => T + ms * 1000;
const PARTS = [
  "debugger", "debugger-time", "debugger-words", "debugger-data", "debugger-dock", "debugger-lanes", "debugger-list", "debugger-parts", "debugger-step",
  "debugger-context", "debugger-profile", "debugger-problems", "debugger-moment", "debugger-fork", "debugger-branches", "debugger-branch", "debugger-compare", "debugger-bring", "diff-view",
];

/** A step as the server tells it in full. The times are milliseconds after the chat began. */
const step = (id, kind, lane, [from, until], more = {}) => ({
  id, kind, lane, row: 0, by: 0, turn: kind === "turn" ? id : 2, parent: 2, start: at(from), end: until === null ? null : at(until), mid: null, state: "done", name: "", label: "", of: null, ...more,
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

/** What a model was given with a request, as the server tells it: the question, the rules, and a result. */
const request = (event, more = {}) => ({
  event, is_recorded: true, messages: 3, bytes: 1220,
  numbers: { step: 2, first: event.mid, usage: { input: 1200, output: 40, cache_read: 8000 }, cost: 900, hash: "aa", stop: "tool_use", code: null, context: 200_000 },
  groups: [{ sort: "guidance", count: 1, bytes: 800 }, { sort: "you", count: 1, bytes: 20 }, { sort: "results", count: 1, bytes: 400 }],
  instructions: [{ name: "core", text: "You are Recodeing." }], tools: [{ name: "read_file", about: "Reads a file.", bytes: 300, is_hidden: false }],
  settings: { model: MODEL, effort: "high", max_output_tokens: 32_000, tempo: null, show_thinking: true, server_tools: [], system_is_whole: false },
  against: null, difference: null, ...more,
});
/** What is new against an earlier request. */
const difference = (more = {}) => ({ same: 2, added: [2], gone: [], changed: [], alike: [], is_summarized: false, instructions: [], tools: [], settings: [], ...more });
/** A message as a request carried it. */
const message = (place, sort, pieces, more = {}) => ({ place, message: `msg_${place}`, sort, bytes: 400, source: "sent", pieces, ...more });
const saying = (text, bytes = text.length) => ({ piece: "text", text, bytes });

/** What a model, a tool or an agent had of the time and the tokens. */
const share = (name, more = {}) => ({
  name, by: null, count: 1, failed: 0, time: 20_000, input: null, output: null, cache_read: null, cache_write: null, reasoning: null, cost: null, without_cost: 0, without_tokens: 0, ...more,
});
/** The sums of the chat of [`STEPS`], as the server tells them. `more` replaces parts of them. */
const profile = (more = {}) => ({
  now: at(1000), is_behind: false, disk: { recording: 4000, texts: 2000, contents: 0, index: 9000 }, steps: STEPS.map(slim),
  profile: {
    from: 0, until: at(1000), busy: 900_000,
    totals: { requests: 3, input: 3000, output: 250, cache_read: 24_000, cache_write: null, reasoning: null, cost: 29_600, without_cost: 0, without_tokens: 0, cpu: 110_000, peak: 64_000_000 },
    first_word: { count: 3, median: 60_000, p95: 90_000, sum: 210_000 }, writing: { count: 3, median: 120_000, p95: 200_000, sum: 430_000 },
    models: [share(MODEL, { count: 3, time: 640_000, input: 3000, output: 250, cache_read: 24_000, cost: 29_600 })],
    tools: [share("execute_command", { failed: 1, time: 190_000 }), share("read_file")],
    agents: [share("", { by: 0, count: 3, time: 640_000, input: 3000, output: 250, cache_read: 24_000, cost: 29_600 })], more_agents: null,
    waits: { questions: 0, question_time: 0, queued: 0, queue_time: 0 },
    path: {
      steps: [
        { event: 3, what: "first_word", from: at(10), until: at(60) }, { event: 3, what: "writing", from: at(60), until: at(200) }, { event: 4, what: "tool", from: at(210), until: at(230) },
        { event: 6, what: "tool", from: at(410), until: at(600) }, { event: 8, what: "writing", from: at(700), until: at(900) },
      ],
      sums: [["first_word", 210_000], ["writing", 430_000], ["tool", 210_000], ["own", 50_000]],
    },
    together: { groups: 0, calls: 0, work: 0, wall: 0, room: 0 }, repeated: [], ...more,
  },
});

const slim = (event) => [
  event.id, KINDS.indexOf(event.kind), LANES.indexOf(event.lane), event.row, event.by, STATES.indexOf(event.state), event.start, event.end, event.mid,
  event.name, event.label, event.parent, event.turn, event.of,
];

/** Where an answer that a test made up differs from what the real server says. No test passes with one. */
const madeUp = new Set();
after(() => assert.deepEqual([...madeUp], [], "the made-up server says what the real one never says"));

function check(route, said, place = "") {
  const known = ANSWERS[route]?.[place]?.split("|") ?? [];
  if (known.includes("any") || said === null) return;
  const word = Array.isArray(said) ? "array" : typeof said;
  const own = word === "object" && KEPT.find((name) => known.includes(name));
  if (!own && !known.includes(word)) madeUp.add(`${route} ${place || "itself"}: ${word}, and not ${known.join(" or ") || "known at all"}`);
  else if (word === "array") for (const one of said) check(route, one, `${place}[]`);
  else if (word === "object") for (const [name, one] of Object.entries(said)) if (one !== undefined) check(own || route, one, `${own ? "" : place}.${name}`);
}

/** A line that stays open, on which the server says something now and then, as it does at `route`. It is kept in `lines`. */
function openLine(route, lines, signal) {
  let put;
  const stream = new ReadableStream({ start: (controller) => { put = controller; } });
  const say = (said) => {
    if (!said.error) check(route, said);
    put.enqueue(new TextEncoder().encode(`data: ${JSON.stringify(said)}\n\n`));
  };
  const line = { isClosed: false, say };
  signal.addEventListener("abort", () => { line.isClosed = true; put.error(new Error("aborted")); });
  lines.push(line);
  return { ok: true, status: 200, body: stream };
}

/** An answer as `fetch` gives it. `said` is what a test made up, and `{ code_, said_ }` one that is not a plain 200. */
function answered(method, route, said) {
  const code = said?.code_ ?? 200;
  const kept = method === "GET" || !ANSWERS[`${method} ${route}`] ? route : `${method} ${route}`;
  if (code < 300) check(kept, said?.said_ ?? said);
  else if (ANSWERS[`${kept} ${code}`]) check(`${kept} ${code}`, said.said_);
  return { ok: code < 400, status: code, json: async () => structuredClone(said?.said_ ?? said) };
}

/** What the server knows of a chat. `more` answers what comes after the chat's own address, by the beginning of that. */
function recorded(events = STEPS, more = {}) {
  const it = { events: [...events], isOpen: false, isBranch: false, streams: [], refuses: null, helpers: [] };
  const last = () => Math.max(T, ...it.events.map((event) => event.end ?? event.start));
  const state = () => ({
    now: last() + 1000, is_behind: false, events: it.events.length, failures: it.events.filter((event) => event.state === "failed").length,
    lanes: [...new Set(it.events.map((event) => event.lane))].map((lane) => [lane, 1]), is_open: it.isOpen, last: last(),
  });
  const named = () => Object.values(Object.groupBy(it.events, ({ kind, name }) => `${kind} ${name}`))
    .map((all) => ({ kind: all[0].kind, name: all[0].name, count: all.length, failed: all.filter((event) => event.state === "failed").length }));
  const fits = (event) => ({ kinds, states, by, names, text }) =>
    (!kinds || kinds.includes(event.kind)) && (!states || states.includes(event.state)) && (!by || by.includes(event.by)) && (!names || names.includes(event.name)) &&
    (!text || event.label.includes(text));
  const wanted = (query) => JSON.parse(query.filter ?? "{}");
  const byId = (id) => it.events.find((event) => event.id === Number(id));
  it.answers = {
    "": () => {
      const { now, is_behind, last: latest, ...sums } = state();
      return {
        now, is_behind, is_branch: it.isBranch, title: "The total is wrong", root: "/work/shop", disk: { recording: 4000, texts: 2000, contents: 0, index: 9000 },
        summary: { ...sums, turns: 1, recorded: it.events.length, names: named(), agents: it.helpers, busy: [[T, latest]], lost: 0, damaged: 0, unknown: 0, is_full: false },
      };
    },
    "/window": () => ({ ...state(), shown: it.events.map(slim), crowds: [] }),
    "/events": (query) => ({
      events: it.events.filter((event) => event.id > Number(query.after ?? 0) && event.id < Number(query.before ?? Infinity) && fits(event)(wanted(query))), next: null,
    }),
    "/jump": (query) => {
      if (query.to === "here") return it.events.findLast((event) => event.start <= Number(query.time)) ?? null;
      const from = Number(query.from ?? it.events.length + 1);
      const isBad = (event) => ["failed", "unknown"].includes(event?.state);
      const isOfItself = (event) => isBad(event) && !(event.kind === "command" && isBad(byId(event.parent)))
        && !(event.kind === "turn" && it.events.find((one) => one.id > event.id && isBad(one))?.turn === event.id);
      const all = it.events.filter(query.to.endsWith("_failure") ? isOfItself : (event) => fits(event)(wanted(query)));
      return (query.to.startsWith("next") ? all.find((event) => event.id > from) : all.findLast((event) => event.id < from)) ?? null;
    },
    "/find": (query) => it.events.find((event) => event.of === query.of) ?? null,
    "/events/": (query, id) => {
      const event = byId(id);
      const led = [];
      const seen = new Set([event.id]);
      for (let above = byId(event.parent); above; above = byId(above.parent)) {
        if (seen.has(above.id)) {
          // The page handles failed requests. Fail the test too, even if it catches this one.
          const problem = `parent cycle at debugger step ${above.id}`;
          madeUp.add(problem);
          assert.fail(problem);
        }
        seen.add(above.id);
        led.push(above);
      }
      return { event, led, parts: it.events.filter((one) => one.parent === event.id), has_more_parts: false, files: [], files_count: 0, reason: event.state === "failed" ? "exit_1" : null };
    },
    "/trail/": () => ({ led: [], inside: [], first: null, later: [], later_count: 0, again: [], suspects: null }),
    ...more,
  };
  it.answer = async (rest, { method = "GET", signal, body } = {}) => {
    const { pathname, searchParams } = new URL(rest, "http://localhost/");
    if (it.refuses) return { ok: false, status: it.refuses.status, json: async () => it.refuses.said };
    if (rest === "/live") return openLine("/live", it.streams, signal);
    const [, part, id = ""] = pathname.match(/^\/?((?:[a-z]+\/)?)(.*)$/);
    const name = part ? `/${part}` : `/${id}`.replace(/^\/$/, "");
    const how = Object.keys(it.answers).filter((one) => pathname === (one || "/") || (one.endsWith("/") && pathname.startsWith(one))).sort((a, b) => b.length - a.length)[0] ?? name;
    const said = await it.answers[how]?.(Object.fromEntries(searchParams), decodeURIComponent(pathname.slice(how.length)), { method, signal, body: body ? JSON.parse(body) : undefined });
    if (said?.body instanceof ReadableStream) return said;
    return answered(method, pathname.replace(/^\/$/, "").replace(/\/\d+/, "/*"), said);
  };
  /** Something happens in the chat, and the server tells it. */
  it.goesOn = (...news) => {
    for (const event of news) {
      const place = it.events.findIndex((one) => one.id === event.id);
      if (place < 0) it.events.push(event);
      else it.events[place] = event;
    }
    const said = { ...state(), changed: news.map(slim) };
    it.streams.at(-1).say(said);
  };
  return it;
}

/** What stands beside each other in a row, in words. */
const line = (row) => row.childNodes.map(words).filter(Boolean).join(" ");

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
async function withChat({ threads = { tk_a: recorded() }, said = SAID, take = "tk_a", answers, branches = null } = {}) {
  const page = openPage({ answers });
  const asked = [];
  const loaded = [];
  const { fetch } = page.page;
  page.page.fetch = async (where, more = {}) => {
    const [, id, rest] = String(where).match(/^\/api\/debugger\/threads\/([^/?]+)(.*)$/) ?? [];
    const [, ofBranches] = String(where).match(/^\/api\/debugger(\/branches\/.*)$/) ?? [];
    if (ofBranches) {
      asked.push(`${more.method ?? "GET"} ${ofBranches}`);
      return branches.answer(ofBranches, more);
    }
    if (!id) return fetch(where, more);
    asked.push(`${more.method ?? "GET"} ${rest}`);
    const thread = threads[id];
    return thread ? thread.answer(rest, more) : { ok: false, status: 404, json: async () => ({ error: "take_not_found", message: "The open project has no saved chat with this name." }) };
  };
  await page.settle();
  const connection = page.line().open({ chat: "chat-a", take_id: take }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  connection.keep(...said);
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
    ...page, line: connection, threads, asked: page.asked, asks: asked, loaded, dock, find, key, toggle,
    press: async (name) => {
      const button = dock().querySelectorAll("button").find((one) => one.getAttribute("aria-label") === name || one.textContent === name);
      assert.ok(button, `there is a button "${name}"`);
      assert.ok(!button.disabled, `"${name}" can be pressed`);
      button.click();
      await page.pass(200);
    },
    /** The part of the open tab whose line begins with `name`. */
    part: (name) => dock().querySelectorAll(".dbg-part").find((one) => words(one.querySelector("summary")).startsWith(name)),
    /** Folds or opens the part whose line begins with `name`, as a browser does for a press on it. */
    fold: async (name) => {
      const summary = dock().querySelectorAll("summary").find((one) => words(one).startsWith(name));
      assert.ok(summary, `there is a part "${name}"`);
      summary.dispatchEvent(new Event("click", { bubbles: true }));
      summary.parentElement.open = !summary.parentElement.open;
      summary.parentElement.dispatchEvent(new Event("toggle"));
      await page.pass(200);
      return summary.parentElement;
    },
    /** What the open tab says. */
    said: () => words(find(".dbg-panel")),
    /** The steps in the list, in words. */
    steps: () => dock().querySelectorAll(".dbg-step").filter((row) => !row.hidden).map(line),
    /** The step that is looked at, and the row of the chat that is marked for it. */
    step: () => words(find(".dbg-head h3")),
    marked: () => page.rows(".is-at-step").map(words),
  };
}

module.exports = { MODEL, SAID, STEPS, T, answered, at, difference, line, message, openLine, profile, recorded, request, saying, share, step, withChat };

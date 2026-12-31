"use strict";
// What the debugger's page reads of a chat, when, and how much of it stays in memory (ui/debugger-data.js).
const test = require("node:test");
const assert = require("node:assert/strict");
globalThis.RecodeDebuggerTime = require("../ui/debugger-time.js");
globalThis.apiHeaders = () => ({ authorization: "Bearer x" });
require("../ui/debugger-data.js");
const { threadOf } = globalThis.RecodeDebuggerData;

const S = 1_000_000;
const T = 1_798_000_000 * S;
const slim = (id, more = {}) => {
  const it = { state: 1, start: T + id * S, end: T + id * S + S / 2, label: `file ${id}`, ...more };
  return [id, 3, 4, 0, 0, it.state, it.start, it.end, null, "read_file", it.label, null, 1, `call_${id}`];
};
const full = (id) => ({ id, kind: "tool", lane: "tools", row: 0, by: 0, state: "done", start: T + id * S, end: T + id * S + S / 2, mid: null, name: "read_file", label: `the whole label of file ${id}`, parent: null, turn: 1, of: `call_${id}` });

/** A server with a chat of `count` events, that sums up what is more than `most` in a row. */
function server(count) {
  const it = { count, asked: [], open: false, streams: [], fails: null };
  const last = () => T + it.count * S + S / 2;
  const state = () => ({ now: last() + 5 * S, is_behind: false, events: it.count, failures: 0, lanes: [["tools", 1]], is_open: it.open, last: last() });
  const answers = {
    "": () => ({ ...state(), take: "tk_1", title: "Shop", root: "/work/shop", disk: { recording: 1 }, summary: { events: it.count, failures: 0, turns: 1, lanes: [["tools", 1]], names: [], agents: [], busy: [[T + S, last()]], is_open: it.open } }),
    "/window": ({ from = 0, until = Infinity, most = 300 }) => {
      const first = Math.max(1, Math.floor((from - T) / S));
      const end = Math.min(it.count, Math.floor((until - T) / S));
      const ids = Array.from({ length: Math.max(0, Math.min(end - first + 1, 5_000)) }, (_, at) => first + at);
      const isMany = end - first + 1 > most;
      return { ...state(), shown: isMany ? [] : ids.map((id) => slim(id)), crowds: isMany ? [[4, 0, T + first * S, T + end * S, end - first + 1, 0, S]] : [] };
    },
    "/events": ({ after = 0, limit = 100 }) => ({ events: Array.from({ length: Math.min(limit, it.count - after) }, (_, at) => full(Number(after) + at + 1)), next: null }),
  };
  globalThis.fetch = async (where, { signal } = {}) => {
    const { pathname, searchParams } = new URL(where, "http://localhost");
    const rest = pathname.replace("/api/debugger/threads/tk_1", "");
    it.asked.push(rest + new URL(where, "http://localhost").search);
    if (it.fails) return { ok: false, status: it.fails.status, json: async () => it.fails.said ?? JSON.parse("not json") };
    if (rest === "/live") {
      const text = new TextEncoder();
      let put;
      const body = new ReadableStream({ start: (controller) => { put = controller; } });
      signal?.addEventListener("abort", () => { try { put.error(new DOMException("aborted", "AbortError")); } catch { /* it has ended */ } });
      it.streams.push({ say: (said) => put.enqueue(text.encode(`data: ${JSON.stringify(said)}\n\n`)), pieces: (...all) => all.forEach((one) => put.enqueue(text.encode(one))), end: () => put.close(), signal });
      return { ok: true, status: 200, body };
    }
    const answer = structuredClone(answers[rest](Object.fromEntries([...searchParams].map(([name, value]) => [name, name === "filter" ? value : Number(value)]))));
    // The answer is ready, but it can take a while until it is here.
    await it.held?.(rest);
    return { ok: true, status: 200, json: async () => answer };
  };
  it.state = state;
  return it;
}
const settle = async () => { for (let turn = 0; turn < 20; turn += 1) await new Promise(setImmediate); };
const open = async (count, more = {}) => {
  const from = server(count);
  Object.assign(from, more);
  const told = { changes: 0, wrong: [] };
  const thread = threadOf("tk_1", { changed: () => { told.changes += 1; }, failed: (error) => told.wrong.push(error) });
  await thread.load();
  return { from, thread, told };
};

test("a short chat is read once, and then nothing more is asked for", async () => {
  const { from, thread } = await open(46);
  assert.deepEqual(from.asked, ["", "/window?most=600"]);
  assert.equal(thread.count, 46);
  assert.equal(thread.title, "Shop");
  assert.equal(thread.sheet, thread.all);
  thread.need({ from: 0, until: thread.clock.length });
  thread.need({ from: 3 * S, until: 4 * S });
  assert.equal((await thread.event(12)).label, "file 12");
  await settle();
  assert.equal(from.asked.length, 2);
});

test("of a long chat only the part that is looked at is read one by one", async () => {
  const { from, thread } = await open(100_000);
  assert.deepEqual(from.asked, ["", "/window?most=150"]);
  // All of it, more finely than for the strip.
  thread.need({ from: 0, until: thread.clock.length });
  await settle();
  assert.equal(from.asked[2], "/window?from=" + (T + S) + "&most=600");
  thread.need({ from: 0, until: thread.clock.length });
  await settle();
  assert.equal(from.asked.length, 3, "what is there is not asked for again, although it has sums in it");

  const view = { from: 5_000 * S, until: 5_100 * S };
  thread.need(view);
  await settle();
  assert.equal(from.asked.length, 4);
  // With half as much more on both sides, so that moving a little needs nothing.
  assert.equal(from.asked[3], `/window?from=${T + 4_951 * S}&until=${T + 5_151 * S}&most=600`);
  thread.need({ from: 5_040 * S, until: 5_140 * S });
  await settle();
  assert.equal(from.asked.length, 4);
  assert.ok(thread.sheet.events.size <= 202);
});

test("while an answer is on its way only the last wish waits", async () => {
  const { from, thread } = await open(100_000);
  for (let at = 0; at < 50; at += 1) thread.need({ from: at * 1_000 * S, until: (at * 1_000 + 50) * S });
  await settle();
  assert.equal(from.asked.length, 4, "the first and the last");
  assert.ok(thread.sheet.has(49_010));
});

test("a step that is not at hand is read with those around it, and few of them stay", async () => {
  const { from, thread } = await open(100_000);
  const before = from.asked.length;
  const [one, two] = await Promise.all([thread.event(1_001), thread.event(1_150)]);
  assert.equal(one.label, "the whole label of file 1001");
  assert.equal(two.id, 1_150);
  assert.deepEqual(from.asked.slice(before), ["/events?after=1000&limit=200"]);
  for (let page = 0; page < 40; page += 1) await thread.event(page * 200 + 1);
  assert.ok(thread.kept <= 12 * 200, `${thread.kept} are kept`);
  assert.equal(await thread.event(0), null);
  assert.equal(await thread.event(100_001), null);
});

test("what is new is taken in where it belongs", async () => {
  const { from, thread, told } = await open(46, { open: true });
  thread.follow();
  await settle();
  from.streams[0].say({ ...from.state(), changed: null });
  await settle();
  assert.equal(from.asked.length, 3, "the first message says nothing new");

  from.count = 47;
  told.changes = 0;
  from.streams[0].say({ ...from.state(), changed: [slim(47, { state: 0, end: null }), slim(46, { label: "again" })] });
  await settle();
  assert.equal(thread.count, 47);
  assert.equal(thread.known(47).state, "open");
  assert.equal(thread.known(46).label, "again");
  assert.ok(told.changes > 0);
  assert.equal(from.asked.length, 3);
  assert.ok(thread.clock.length >= 46 * S);
});

test("a message can come in pieces", async () => {
  const { from, thread } = await open(3, { open: true });
  thread.follow();
  await settle();
  from.count = 4;
  const said = `: here\n\ndata: ${JSON.stringify({ ...from.state(), changed: [slim(4, { label: "é" })] })}\n\n`;
  from.streams[0].pieces(said.slice(0, 40), said.slice(40, 90), said.slice(90));
  await settle();
  assert.equal(thread.known(4).label, "é");
});

test("more than can be told is read again", async () => {
  const { from, thread } = await open(46, { open: true });
  thread.follow();
  await settle();
  from.count = 5_000;
  from.streams[0].say({ ...from.state(), changed: null });
  await settle();
  assert.equal(thread.count, 5_000);
  assert.deepEqual(from.asked.slice(-2), ["", "/window?most=150"]);
  const asked = from.asked.length;
  from.streams[0].say({ changed: null });
  await settle();
  assert.equal(from.asked.length, asked + 2, "the page was too slow, and nothing is known");
});

test("a chat that goes on for long does not fill the memory", async () => {
  const { from, thread } = await open(700, { open: true });
  thread.follow();
  await settle();
  for (let id = 701; id <= 6_000; id += 1) {
    from.count = id;
    from.streams[0].say({ ...from.state(), changed: [slim(id)] });
    if (id % 100 === 0) await settle();
  }
  await settle();
  assert.equal(thread.count, 6_000);
  assert.ok(thread.all.events.size < 3_000, `${thread.all.events.size} events are kept`);
});

test("what happens while an older answer is on its way is not lost", async () => {
  for (const long of [false, true]) {
    const { from, thread } = await open(long ? 5_000 : 46, { open: true });
    thread.follow();
    await settle();
    let go;
    from.held = (rest) => (rest === "/window" ? new Promise((done) => { go = done; }) : null);
    if (long) thread.need({ from: thread.clock.length - 60 * S, until: thread.clock.length });
    else void thread.load();
    await settle();
    const id = ++from.count;
    from.streams[0].say({ ...from.state(), changed: [slim(id, { state: 0, end: null })] });
    from.streams[0].say({ ...from.state(), last: from.state().last + 1, changed: [slim(id, { label: "newest" })] });
    await settle();
    from.held = null;
    go();
    await settle();
    assert.equal(thread.sheet.has(id)?.label, "newest", long ? "in the part that is looked at" : "in all of it");
    assert.equal(thread.count, id);
  }
});

test("a dropped line is opened again, and only what is new is read", async () => {
  const { from, thread, told } = await open(46);
  thread.follow({ waits: [1, 1] });
  await settle();
  from.streams[0].end();
  await new Promise((done) => setTimeout(done, 30));
  assert.equal(from.streams.length, 2);
  from.streams[1].say({ ...from.state(), changed: null });
  await settle();
  assert.equal(from.asked.filter((one) => one === "").length, 1);
  thread.close();
  await new Promise((done) => setTimeout(done, 30));
  assert.equal(from.streams.length, 2, "a closed debugger does not ask again");
  assert.deepEqual(told.wrong, []);
});

test("what the server refuses is said in its own words", async () => {
  const from = server(1);
  const thread = threadOf("tk_1", { changed() {}, failed() {} });
  from.fails = { status: 404, said: { error: "not_saved", message: "This chat is not saved." } };
  await assert.rejects(thread.load(), (error) => error.message === "This chat is not saved." && error.code === "not_saved" && error.status === 404);
  from.fails = { status: 400 };
  await assert.rejects(thread.load(), /answered with 400/);
});

test("the time goes on only while something runs", async () => {
  const { thread } = await open(3);
  assert.equal(thread.now, T + 3 * S + S / 2);
  const running = await open(3, { open: true });
  const first = running.thread.now;
  // The server's clock counts, not the one of the page.
  assert.ok(Math.abs(first - (T + 3 * S + S / 2 + 5 * S)) < S, `${first}`);
  await new Promise((done) => setTimeout(done, 5));
  assert.ok(running.thread.now > first);
});

"use strict";
// Branches of a chat as the server tells them, for the tests of the debugger's page: what a fork at a step would be, a group
// of branches, and one branch.

const assert = require("node:assert/strict");
const { MODEL, STEPS, answered, openLine, profile, recorded, withChat } = require("./debugger_page.cjs");
const { isInSight, words } = require("./at_the_page.cjs");
const { Event } = require("./small_dom.cjs");

const MADE = 1_798_000_010_000;

/** What a fork at the second request of the chat in debugger_page.cjs would be. */
const plan = (more = {}) => ({
  event: 5, turn: 2, kind: "request", instruction: "", messages: 4, model: MODEL, effort: "high", tools: ["read_file", "write_file", "patch", "execute_command"],
  files: { is_exact: true, gaps: [], left_out: [], left_out_count: 0, along: [], now: { left_out: [], left_out_count: 0 } }, check: { command: "node --test", why: "There are test files here." },
  at_once: 4, most: 30, has_price: true, least_micro_usd: 80_000, room_micro_usd: 200_000, why_not: null, ...more,
});
/** What a request there would cost with another model, which is half as much. */
const price = (more = {}) => ({ has_price: true, least_micro_usd: 40_000, room_micro_usd: 100_000, ...more });

const totals = (more = {}) => ({
  input: 4000, output: 300, cache_read: 9000, cache_write: null, reasoning: null, requests: 3, calls: 4, failures: 0, repeated: 0, cost_micro_usd: 20_000, peak_bytes: 60_000_000, cpu_ms: 140, ...more,
});
const verdict = (state, more = {}) => ({ state, command: "node --test", exit: { passed: 0, failed: 1 }[state] ?? null, wall_ms: 210, text: state === "passed" ? "4 of 4 pass" : "1 of 4 fails", why: null, ...more });
const files = (more = {}) => ({ changed: 1, added: 2, removed: 1, paths: ["src/cart.mjs"], tests: [], missing: [], ...more });

/** A branch that is done and passed its check. */
const branch = (n, more = {}) => ({
  n, name: `Way ${n}`, instruction: `Fix it.\n\nWay ${n}`, model: null, effort: null, without: [], state: "done", error: null, take: `tk_b${n}`, folder: `/data/branches/br_1/${n}/shop`,
  limit_micro_usd: 300_000, least_micro_usd: 90_000, room_micro_usd: 200_000, started_ms: MADE + 1000, ended_ms: MADE + 1000 + n * 1000, doing: null, totals: totals(), said: `I did it in way ${n}.`, files: files(), verdict: verdict("passed"), kept: null, ...more,
});

/** One whose turn has not come yet, and one that is at work. */
const waiting = (n, more = {}) => branch(n, { state: "waiting", take: null, folder: null, limit_micro_usd: null, started_ms: null, ended_ms: null, totals: null, said: null, files: null, verdict: null, ...more });
const working = (n, more = {}) => branch(n, { state: "working", ended_ms: null, said: null, files: null, verdict: null, doing: { kind: "tool", name: "execute_command", label: "node --test" }, ...more });

const group = (branches = [branch(1)], more = {}) => ({
  id: "br_1", take: "tk_a", event: 5, turn: 2, kind: "request", made_ms: MADE, files: "then", is_exact: true, ceiling_micro_usd: 500_000,
  spent_micro_usd: branches.reduce((sum, one) => sum + (one.totals?.cost_micro_usd ?? 0), 0), has_unknown_cost: false, at_once: 4, check: "node --test", state: "done", error: null, waits: null,
  branches, ...more,
});

/** The checkpoint that is made before files are replaced. */
const checkpoint = (more = {}) => ({
  id: "cp_9", label: "Before branch 1 of a chat", number: 9, safety: true, created_unix: 1_798_000_020, git_ref: "refs/checkpoints/9", changed_count: 1, left_out: 0, unreadable: { count: 0, names: [] }, part: false, unfinished: false, ...more,
});

/** A made-up server of the branches of a chat. `routes` are for `recorded()`, and the thing itself for `withChat()`. Whoever
 *  asks for something to be done finds it in `sent`, by `POST /stop` and so on. `more` answers in its place. */
function crew(groups, more = {}) {
  const it = { groups: [...groups], lines: [], sent: [] };
  const find = (id) => it.groups.find((one) => one.id === id);
  it.routes = {
    "/branches": () => ({ groups: it.groups }),
    "/branches/live": (query, rest, { signal }) => {
      const line = openLine("/branches/live", it.lines, signal);
      it.lines.at(-1).say({ groups: it.groups });
      return line;
    },
  };
  const answers = {
    "GET /changes": () => ({ files: [{ path: "src/cart.mjs", what: "changed", added: 2, removed: 1, is_test: false }], count: 1 }),
    "GET /change": ({ path }) => ({ path, unknown: null, file: { path, status: "M", hunks: [{ header: "@@ -1,2 +1,2 @@", lines: [" top", "-before", "+after"] }] } }),
    "POST /stop": (query, { id }) => find(id),
    "POST /again": (query, { id }) => find(id),
    "DELETE ": () => ({ deleted: true }),
    "GET /apply": () => ({ files: [{ path: "src/cart.mjs", what: "changed", state: "ready" }], count: 1, touched_count: 0, back: [], back_count: 0, why_not: null }),
    "POST /apply": (query, { body }) => ({ applied: body.paths?.length ?? 1, went_back: 0, paths: body.paths ?? [], left: [], checkpoint: checkpoint(), differs: { count: 0, paths: [] } }),
    ...more,
  };
  it.answer = async (rest, { method = "GET", body } = {}) => {
    const { pathname, searchParams } = new URL(rest, "http://localhost/");
    const [, , id, ...parts] = pathname.split("/");
    const n = /^\d+$/.test(parts[0]) ? Number(parts.shift()) : null;
    const what = `${method} ${parts.length ? "/" : ""}${parts.join("/")}`;
    const query = Object.fromEntries(searchParams);
    const asked = { id, n, body: body ? JSON.parse(body) : undefined };
    if (method !== "GET") it.sent.push([what, id, ...(n ? [n] : []), ...(asked.body ? [asked.body] : [])]);
    return answered(method, `/branches/*${n ? "/*" : ""}${parts.length ? `/${parts.join("/")}` : ""}`, await answers[what](query, asked));
  };
  /** The branches have gone on, and the server says so. */
  it.goesOn = (group) => {
    it.groups = it.groups.map((one) => (one.id === group.id ? group : one));
    it.lines.at(-1).say({ groups: [group] });
  };
  return it;
}

/** The chat with the tab of its branches open. `undone` is what was asked to go back. */
async function opened(groups, more = {}, { routes = {}, threads = {} } = {}) {
  const made = crew(groups, more);
  const thread = recorded(STEPS, { ...made.routes, "/fork/": (query, id) => (id.endsWith("/price") ? price() : plan()), "/profile": () => profile(), ...routes });
  const undone = [];
  const page = await withChat({ threads: { tk_a: thread, ...threads }, branches: made, answers: {
    "GET /api/providers": () => ({ providers: [], models: [], available_models: [] }),
    "POST /api/changes/rewind": ({ body }) => { undone.push(body); return { checkpoints: [], rewind: { restored: 1 } }; },
  } });
  await page.toggle();
  await page.press("Branches");
  const sheet = () => page.document.querySelector(".sheet");
  const inSheet = async (name) => {
    const it = button(name);
    assert.ok(it, `there is no "${name}" in "${words(sheet())}"`);
    if (it.type === "submit") it.closest("form").dispatchEvent(new Event("submit", { cancelable: true, bubbles: true }));
    else it.click();
    await page.pass(200);
  };
  const button = (name, scope = sheet()) => scope.querySelectorAll("button").filter(isInSight).find((one) => words(one) === name);
  const tick = async (scope, isOn = true) => {
    const box = scope.querySelector("input[type=checkbox]") ?? scope.querySelectorAll("input").find((one) => one.type === "checkbox");
    box.checked = isOn;
    box.dispatchEvent(new Event("change", { bubbles: true }));
    await page.pass(50);
  };
  const choose = async (select, value) => {
    select.value = value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
    await page.pass(200);
  };
  const rows = () => page.dock().querySelectorAll(".dbg-crew tbody tr").filter(isInSight);
  /** What stands in the rows, cell by cell. */
  const cells = () => rows().map((row) => row.children.map(words));
  const names = () => cells().map(([name]) => name);
  const column = async (name) => {
    const head = page.dock().querySelectorAll(".dbg-crew thead button").find((one) => words(one) === name);
    assert.ok(head, `there is a column "${name}"`);
    head.click();
    await page.pass(50);
    return head.closest("th").getAttribute("aria-sort");
  };
  return { ...page, made, thread, undone, sheet, button, inSheet, tick, choose, rows, cells, names, column };
}

module.exports = { MADE, branch, checkpoint, crew, files, group, opened, plan, price, totals, verdict, waiting, working };

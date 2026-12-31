"use strict";

// Background runs, Swarms, Bots and Pressings bring scripts of their own. On the screen they begin like every other
// entry of the side bar, and what a person writes in them stays while the agents go on.
const test = require("node:test");
const assert = require("node:assert/strict");
const { dashboard, openPage } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");

const member = (name, state, more) => ({
  name, state, role: "Worker", provider: "anthropic", model: "claude-opus-5-6", brief: `The task of ${name}`, transcript: [], post_count: 0, workspace: "inherit", ...more,
});
const swarm = (more = {}) => ({
  id: "sw-1", title: "Faster search", status: "running", project: "/work/shop", captures: [], updated_at: 1,
  members: [member("coordinator", "working", { role: "Coordinator" }), member("index", "waiting", { workspace: "branch", branch: "recode/index" })],
  posts: [{ seq: 1, author: "coordinator", kind: "brief", mentions: ["index"], body: "@index build the index", created_at_ms: 1000 }],
  groups: [{ id: "tasks", title: "Tasks", items: [{ id: "t1", title: "Build the index", status: "in_progress", owner: "index" }] }],
  ...more,
});
/** One swarm that the test can let go on. */
const oneSwarm = () => {
  const now = { swarm: swarm() };
  const row = () => ({ id: "sw-1", title: now.swarm.title, status: now.swarm.status, member_count: 2, working_count: 1, post_count: now.swarm.posts.length });
  now.answers = {
    "GET /api/swarms": () => ({ swarms: [row()], active_id: "sw-1", available_models: [] }),
    "GET /api/swarms/sw-1": () => ({ swarm: structuredClone(now.swarm), metrics: { tasks_done: 0, tasks_total: 1 } }),
  };
  now.says = (body) => {
    const seq = now.swarm.posts.length + 1;
    now.swarm = { ...now.swarm, updated_at: seq, posts: [...now.swarm.posts, { seq, author: "index", kind: "post", mentions: [], body, created_at_ms: 1000 * seq }] };
  };
  return now;
};
const NOTHING = {
  "GET /api/swarms": () => ({ swarms: [], active_id: null, available_models: [] }),
  "GET /api/walkaway/runs": () => ({ runs: [] }),
  "GET /api/providers/detect": () => ({ providers: [{ id: "claude", ready: true }, { id: "codex", ready: false }], gh_authenticated: false }),
  "GET /api/bots/status": () => ({ enabled: true }),
  "GET /api/bots": () => [],
  "POST /api/pressings/session": () => ({ running: false }),
};

async function open(answers = {}) {
  const page = openPage({ answers: { ...NOTHING, ...answers } });
  await page.settle();
  page.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  const loaded = new Set();
  page.page.loadPart = async (name) => {
    if (!loaded.has(name)) page.load(`${name}.js`);
    loaded.add(name);
  };
  for (const name of ["rebot-home.js", "walkaway.js", "bots-panels.js", "bots.js"]) page.load(name);
  // The page itself does this when it starts. Here its scripts came first.
  page.of("globalThis.RecodeBots").init({ apiHeaders: page.of("apiHeaders"), nav: page.$("nav-bots"), badge: page.$("rail-bots-badge"), panel: page.$("bots-view") });
  await page.pass(50);
  page.panel = (view) => page.of("getViewMap()")[view].panel;
  page.go = async (view) => {
    page.page.switchView(view);
    for (let i = 0; i < 5; i += 1) await page.settle();
    return page.panel(view);
  };
  return page;
}
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const button = (scope, name) => {
  const found = scope.querySelectorAll("button").find((one) => words(one) === name);
  assert.ok(found, `there is no "${name}" in "${words(scope).slice(0, 400)}"`);
  return found;
};

for (const [view, name, nothing, begin] of [
  ["walkaway", "Background runs", "No runs yet", "Start ⌘⏎"],
  ["swarms", "Swarms", "No swarm yet", "Start a swarm"],
  ["bots", "Bots", "No bots yet", "Make a bot"],
  ["pressings", "Pressings", "Pressings is not running", "Look again"],
]) {
  test(`${name} begins like every other screen, and says how to begin when it is empty`, async () => {
    const page = await open();
    const panel = await page.go(view);
    assert.ok(panel.classList.contains("secondary-view"), "the page gives it its place");
    const heads = panel.querySelectorAll("h1");
    assert.deepEqual(heads.map(words), [name]);
    const head = panel.querySelector(".secondary-head");
    assert.ok(head?.contains(heads[0]), "the name is where every screen has it");
    assert.match(words(head.querySelector("p")), /^[A-Z].*\.$/, "a sentence says what it is for");
    assert.equal(words(panel.querySelector(".screen-empty h2")), nothing);
    button(panel, begin);
  });
}

test("a swarm that is open is named by its title, with how it goes", async () => {
  const page = await open(oneSwarm().answers);
  const panel = await page.go("swarms");
  assert.deepEqual(panel.querySelectorAll("h1").map(words), ["Faster search"]);
  assert.match(words(panel.querySelector(".secondary-head p")), /^Working, 0 of 1 task done\.$/);
});

test("what is written in a form of Swarms stays while the swarm goes on", async () => {
  const now = oneSwarm();
  const page = await open(now.answers);
  const panel = await page.go("swarms");
  button(panel, "New swarm").click();
  const goal = () => panel.querySelector(".sw-modal-card textarea");
  goal().focus();
  goal().value = "Make the checkout faster";
  now.says("The index is half done");
  await page.pass(20_000);
  assert.equal(goal()?.value, "Make the checkout faster");
  button(panel, "Cancel").click();
  await page.settle();
  button(panel, "Messages 2").click();
  assert.match(words(panel), /The index is half done/, "what came in the meantime is there");
});

test("a half-written message to the agents stays when one of them writes, also when the cursor is elsewhere", async () => {
  const now = oneSwarm();
  const page = await open(now.answers);
  const panel = await page.go("swarms");
  button(panel, "Messages 1").click();
  const box = () => panel.querySelector("#sw-board-input");
  for (const isIn of [true, false]) {
    box().focus();
    box().value = `@index please also ${isIn}`;
    box().dispatchEvent(new Event("input", { bubbles: true }));
    if (!isIn) box().blur();
    const before = box();
    now.says(`Something new ${isIn}`);
    await page.pass(20_000);
    assert.match(words(panel), new RegExp(`Something new ${isIn}`));
    assert.equal(box().value, `@index please also ${isIn}`);
    if (isIn) assert.equal(box(), before, "the box that is written in is left alone: a new one would lose the cursor");
  }
});

test("Swarms says when something did not work", async () => {
  const now = oneSwarm();
  const page = await open({ ...now.answers, "POST /api/swarms/sw-1/action": () => ({ code: 409, error: "index is not running." }) });
  const panel = await page.go("swarms");
  button(panel, "Stop").click();
  await page.settle();
  assert.match(words(panel.querySelector("[role=alert]")), /index is not running\./);
});

test("Background runs shows one run under its own name, and leads back to all", async () => {
  const run = {
    id: "wa-1", title: "Round the prices", state: "FUSE_BLOWN", provider: "claude", model: "sonnet", branch: "recode/prices",
    fuse: { spent_micro_usd: 90_000, cap_micro_usd: 100_000, spend_ticks_micro_usd: [90_000] }, egress_allowed: 0, egress_blocked: 0, gate_blocked: 0,
  };
  const page = await open({
    "GET /api/walkaway/runs": () => ({ runs: [run] }),
    "GET /api/walkaway/runs/wa-1": () => ({ run, transcript: [], audit: [] }),
  });
  const panel = await page.go("walkaway");
  assert.match(words(panel.querySelector(".wa-fleet-card")), /Round the prices.*At its spending limit.*Claude Code, sonnet.*\$0\.09 of \$0\.10.*Nothing blocked.*Add \$2 and go on/);
  panel.querySelector(".wa-fleet-card").click();
  await page.settle();
  const one = panel.querySelector("#wa-inspector-pane");
  assert.equal(one.hidden, false);
  assert.equal(words(one.querySelector("h1")), "Round the prices");
  page.$("nav-walkaway").click();
  await page.settle();
  assert.equal(one.hidden, true, "its entry in the side bar leads to all of them");
  assert.equal(panel.querySelector("#wa-fleet-pane").hidden, false);
});

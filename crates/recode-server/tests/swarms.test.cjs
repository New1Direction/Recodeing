"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

const swarms = require("../ui/swarms.js");
const flow = require("../ui/swarms-flow.js");
const COMMANDS_JS = path.join(__dirname, "..", "ui", "commands.js");
const SWARMS_JS = path.join(__dirname, "..", "ui", "swarms.js");

// The page's own script knows which models make a pair.
vm.runInThisContext(fs.readFileSync(path.join(__dirname, "../ui/dashboard/08-model-lists.js"), "utf8").replace(/^(?:document|window)\.addEventListener.*$/gm, ""));

function runCommands() {
  const ctx = { globalThis: {} };
  vm.createContext(ctx);
  vm.runInContext(fs.readFileSync(COMMANDS_JS, "utf8"), ctx);
  return ctx.globalThis.RecodeCommands;
}

test("commands.js exposes /swarm and /split swarms", () => {
  const cmds = runCommands();
  const parsed = cmds.parseInput("/swarm harden physics collisions");
  assert.equal(parsed.kind, "command");
  assert.equal(parsed.name, "swarm");
  assert.equal(parsed.args, "harden physics collisions");

  const split = cmds.commands.find((c) => c.name === "split");
  assert.ok(split.usage.includes("swarms"));

  const pair = cmds.parseInput("/sota opus+neon");
  assert.equal(pair.kind, "command");
  assert.equal(pair.name, "pair");
  assert.equal(pair.args, "opus+neon");

  const catchUp = cmds.parseInput("/catchup");
  assert.equal(catchUp.kind, "command");
  assert.equal(catchUp.name, "catch-up");
});

test("swarms.js never uses raw innerHTML", () => {
  const src = fs.readFileSync(SWARMS_JS, "utf8");
  assert.equal(src.includes("innerHTML"), false);
});

test("reconstructGraphAtStep replays station membership and active edges", () => {
  const swarm = {
    members: [
      { name: "coordinator", state: "working" },
      { name: "rigging", state: "done" },
      { name: "vfx", state: "done" },
    ],
    posts: [
      { seq: 1, author: "coordinator", kind: "brief", mentions: ["rigging"], waiting_on: ["rigging"], body: "@rigging start" },
      { seq: 2, author: "rigging", kind: "done", mentions: ["coordinator"], waiting_on: [], body: "@coordinator [DONE]" },
      { seq: 3, author: "coordinator", kind: "brief", mentions: ["vfx"], waiting_on: ["vfx"], body: "@vfx go" },
    ],
  };

  const at1 = swarms.reconstructGraphAtStep(swarm, 1);
  assert.equal(at1.cursor, 1);
  assert.equal(at1.states.get("rigging"), "working");
  assert.equal(at1.states.get("vfx"), "waiting");
  assert.equal(at1.waitingEdges.length, 1);

  const at2 = swarms.reconstructGraphAtStep(swarm, 2);
  assert.equal(at2.states.get("rigging"), "done");
  assert.equal(at2.recentEdges[0].kind, "done");

  const live = swarms.reconstructGraphAtStep(swarm, null);
  assert.equal(live.isLive, true);
  assert.equal(live.states.get("vfx"), "done");
});

test("aggregateMentions counts pair weights and waiting status", () => {
  const swarm = {
    members: [
      { name: "coordinator", state: "working" },
      { name: "rigging", state: "done" },
    ],
    posts: [
      { seq: 1, author: "coordinator", mentions: ["rigging"], waiting_on: [], body: "a" },
      { seq: 2, author: "coordinator", mentions: ["rigging"], waiting_on: ["rigging"], body: "b" },
      { seq: 3, author: "rigging", mentions: ["coordinator"], waiting_on: [], body: "c" },
    ],
  };

  const agg = swarms.aggregateMentions(swarm, null);
  assert.equal(agg.postCounts.get("coordinator"), 2);
  assert.equal(agg.postCounts.get("rigging"), 1);
  const edge = agg.edges.find((e) => e.from === "coordinator" && e.to === "rigging");
  assert.equal(edge.count, 2);
  assert.equal(edge.waiting, true);
});

test("cross-provider model encoding, and which two models make a pair", () => {
  assert.equal(swarms.encodeProviderModel("gemini", "gemini-4-neon"), "gemini::gemini-4-neon");
  assert.deepEqual(swarms.parseProviderModel("gemini::gemini-4-neon"), {
    provider: "gemini",
    model: "gemini-4-neon",
  });
  assert.deepEqual(swarms.parseProviderModel("claude-opus-5-5"), {
    provider: null,
    model: "claude-opus-5-5",
  });

  const pair = swarms.detectFrontierPair([
    { provider: "claude-agent", model: "opus", label: "Claude Opus" },
    { provider: "gemini", model: "gemini-4-neon", label: "Gemini 4 Neon" },
  ]);
  assert.equal(pair.opus.provider, "claude-agent");
  assert.equal(pair.neon.model, "gemini-4-neon");

  const apiPair = swarms.detectFrontierPair([
    { provider: "claude-agent", model: "opus", label: "Claude Opus" },
    { provider: "anthropic", model: "claude-opus-5-5", label: "Claude Opus 5.5" },
    { provider: "gemini", model: "gemini-4-neon", label: "Gemini 4 Neon" },
  ]);
  assert.equal(apiPair.opus.provider, "anthropic");
  assert.equal(apiPair.opus.model, "claude-opus-5-5");

  const planPair = swarms.detectFrontierPair([
    { provider: "claude-agent", model: "opus", label: "Claude Opus" },
    { provider: "gemini-agent", model: "gemini-4-neon", label: "Gemini 4 Neon" },
  ]);
  assert.equal(planPair.opus.provider, "claude-agent");
  assert.equal(planPair.neon.provider, "gemini-agent");
  assert.equal(planPair.neon.model, "gemini-4-neon");

  // The newest one is taken, whatever its number is.
  const newer = swarms.detectFrontierPair([
    { provider: "anthropic", model: "claude-opus-5-5", label: "Claude Opus 5.5" },
    { provider: "claude-agent", model: "opus", label: "Opus 5.6" },
    { provider: "gemini", model: "gemini-4-neon", label: "Gemini 4 Neon" },
  ]);
  assert.deepEqual([newer.opus.provider, newer.opus.name, newer.neon.name], ["claude-agent", "Opus 5.6", "Gemini 4 Neon"]);

  assert.equal(
    swarms.detectFrontierPair([{ provider: "anthropic", model: "claude-opus-5-5" }]),
    null,
  );
});

test("buildFlowTracks orders lanes by first appearance and records each state change", () => {
  const swarm = {
    members: [
      { name: "late", state: "waiting" },
      { name: "vfx", state: "working" },
      { name: "rigging", state: "done" },
      { name: "gone", state: "killed" },
      { name: "coordinator", state: "working" },
    ],
    posts: [
      { seq: 1, author: "coordinator", kind: "brief", mentions: ["rigging"], waiting_on: [] },
      { seq: 2, author: "coordinator", kind: "brief", mentions: ["vfx", "gone"], waiting_on: [] },
      { seq: 3, author: "rigging", kind: "done", mentions: ["coordinator", "vfx"], waiting_on: [] },
      { seq: 4, author: "vfx", kind: "post", mentions: ["rigging", "all"], waiting_on: [] },
      { seq: 5, author: "stranger", kind: "post", mentions: ["coordinator"], waiting_on: [] },
    ],
  };
  const rows = flow.buildFlowTracks(swarm);
  assert.deepEqual(rows.map((r) => r.member.name), ["coordinator", "rigging", "vfx", "late"]);
  assert.deepEqual(rows[0].changes, [{ i: -1, state: "working" }]);
  // A mention after [DONE] does not put a finished member back to work.
  assert.deepEqual(rows[1].changes, [{ i: 0, state: "working" }, { i: 2, state: "done" }]);
  assert.deepEqual(rows[2].changes, [{ i: 1, state: "working" }]);
  assert.equal(rows[3].first, null);
  assert.deepEqual(rows[3].changes, []);
  assert.deepEqual(flow.buildFlowTracks({}), []);
  assert.equal(flow.formatElapsed(165000), "+2:45");
  assert.equal(flow.formatElapsed(-5), "+0:00");
});

test("swarms.js loads the Flow chart from swarms-flow.js, which the service worker also lists", () => {
  const src = fs.readFileSync(SWARMS_JS, "utf8");
  assert.ok(src.includes('script.src = "./swarms-flow.js"'));
  const sw = fs.readFileSync(path.join(__dirname, "..", "ui", "sw.js"), "utf8");
  assert.ok(sw.includes('"./swarms-flow.js"'));
  assert.equal(fs.readFileSync(path.join(__dirname, "..", "ui", "swarms-flow.js"), "utf8").includes("innerHTML"), false);
});

test("ending a member asks before work is lost", async () => {
  const source = fs.readFileSync(SWARMS_JS, "utf8");
  const start = source.indexOf("  async function endMember(");
  const [sent, asked] = [[], []];
  const page = vm.createContext({
    answer: false,
    confirm: (question) => { asked.push(question); return page.answer; },
    sendAction: async (action) => {
      sent.push(JSON.stringify(action));
      if (action.name === "gone") throw Object.assign(new Error("Member not found."), {});
      if (!action.discard_work) throw Object.assign(new Error("@page has 2 uncommitted file(s)."), { code: "unsaved_work" });
    },
  });
  vm.runInContext(source.slice(start, source.indexOf("\n  }\n", start) + 4), page);

  await page.endMember("page");
  assert.deepEqual(sent, ['{"action":"kill","name":"page"}'], "nothing is lost without a yes");
  assert.match(asked[0], /2 uncommitted file/);

  page.answer = true;
  await page.endMember("page");
  assert.equal(sent.at(-1), '{"action":"kill","name":"page","discard_work":true}');

  await assert.rejects(page.endMember("gone"), /not found/);
  assert.equal(asked.length, 2);
});

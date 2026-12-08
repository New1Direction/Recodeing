"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

const swarms = require("../ui/swarms.js");
const COMMANDS_JS = path.join(__dirname, "..", "ui", "commands.js");
const SWARMS_JS = path.join(__dirname, "..", "ui", "swarms.js");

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

test("cross-provider model encoding and Opus 5.5 + Gemini 4 Neon detection", () => {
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

  assert.equal(
    swarms.detectFrontierPair([{ provider: "anthropic", model: "claude-opus-5-5" }]),
    null,
  );
});

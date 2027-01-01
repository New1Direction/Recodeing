"use strict";
// What the debugger calls things (ui/debugger-words.js).
const test = require("node:test");
const assert = require("node:assert/strict");
globalThis.RecodeChatActivity = require("../ui/chat-activity.js");
globalThis.RecodeDollars = require("../ui/dollars.js");
globalThis.friendlyModelName = (id) => (id === "claude-sonnet-5-5" ? "Claude Sonnet 5.5" : id);
const { named, whose, stateOf, money, tokens, bytes, many, isCheckpoint, KINDS } = require("../ui/debugger-words.js");

const event = (kind, name = "", label = "", state = "done") => ({ kind, name, label, state });
const said = (...one) => {
  const { title, about } = named(event(...one));
  return about ? `${title}: ${about}` : title;
};

test("an event is called as the chat calls it", () => {
  assert.equal(said("tool", "read_file", "src/cart.mjs"), "Read: src/cart.mjs");
  assert.equal(said("tool", "patch", "src/cart.mjs"), "Edited: src/cart.mjs");
  assert.equal(said("tool", "execute_command", "node --test", "open"), "Running: node --test");
  assert.equal(said("tool", "delegate_investigations", "tax, orders"), "Asked helpers: tax, orders");
  assert.equal(said("tool", "code_impact"), "Code impact");
  assert.equal(said("message", "normal", "Fix it"), "You: Fix it");
  assert.equal(said("request", "anthropic/claude-sonnet-5-5", "**First** the `tests`"), "Claude Sonnet 5.5: First the tests");
  assert.equal(said("request", "openrouter/deepseek/v4"), "deepseek/v4");
  assert.equal(said("request", "mock/mock", "invalid_request", "failed"), "mock: Invalid request");
  assert.equal(said("ask", "", "Go on?", "open"), "Waits for you: Go on?");
  assert.equal(said("command", "outside"), "Ran outside the sandbox");
  assert.equal(said("command", "sandbox", "", "open"), "Runs in the sandbox");
});

test("helpers have numbers, and their steps say whose they are", () => {
  const helper = (name, by) => { const { title, about } = named({ ...event("helper", name, "Read it"), by }); return `${title}: ${about}`; };
  assert.equal(helper("code", 1), "Helper 1: Read it");
  assert.equal(helper("tests", 2), "Helper 2 for tests: Read it");
  assert.equal(helper("planner", 3), "Helper 3, planner: Read it");
  assert.equal(whose({ ...event("tool", "read_file"), by: 3 }), "Helper 3");
  assert.equal(whose({ ...event("tool", "read_file"), by: 0 }), "", "the main agent is not named");
  assert.equal(whose({ ...event("helper", "code"), by: 3 }), "", "it has its own name");
});

test("the rules of a project are not shown as a message of a person", () => {
  assert.equal(said("message", "harness", "[Recodeing guidance snapshot] Follow the guidance"), "Rules of the project: What applies here, such as AGENTS.md");
  assert.equal(said("message", "harness", "The person stopped this turn here."), "Note from Recodeing: The person stopped this turn here.");
});

test("an answer that broke off is not shown as a message of a person", () => {
  assert.equal(said("message", "unfinished_reply", "The first half"), "Unfinished answer: The first half");
});

test("an agent can go on from what its model was asked and from what a person wrote, and from nothing else", () => {
  const is = (kind, name, by = 0) => isCheckpoint({ kind, name, by });
  assert.ok(is("request", "anthropic/claude-sonnet-5-5"));
  assert.ok(is("message", "normal"));
  assert.ok(is("message", "line_up"));
  assert.ok(!is("request", "anthropic/claude-sonnet-5-5", 2), "what a helper was asked is not in the chat");
  // The chat is in the middle of a call there.
  assert.ok(!is("message", "punch_in"));
  for (const name of ["harness", "helper_report", "tool_results", "unfinished_reply"]) assert.ok(!is("message", name), name);
  for (const kind of Object.keys(KINDS).filter((one) => one !== "request" && one !== "message")) assert.ok(!is(kind, "normal"), kind);
});

test("a path or a command is shown as code, words are not", () => {
  assert.equal(named(event("tool", "read_file", "a.rs")).isCode, true);
  assert.equal(named(event("tool", "ask_choice", "Go on?")).isCode, false);
  assert.equal(named(event("files", "", "a.rs")).isCode, true);
  assert.ok(!named(event("request", "a/b", "text")).isCode);
});

test("what is not known is never shown as nothing", () => {
  for (const say of [money, tokens, bytes]) assert.equal(say(null), "not known");
  assert.equal(money(0), "$0.0000");
  assert.equal(money(29_625), "$0.0296");
  assert.equal(money(12), "<$0.0001");
  assert.equal(tokens(0), "0");
  assert.equal(tokens(9_999), "9,999");
  assert.equal(tokens(12_345), "12.3k");
  assert.equal(tokens(1_204_000), "1.20M");
  assert.equal(bytes(463), "463 B");
  assert.equal(bytes(26_792), "27 kB");
  assert.equal(many(1, "step"), "1 step");
  assert.equal(many(1200, "step"), "1,200 steps");
});

test("everything that can be recorded has a name", () => {
  const { KINDS: kinds, STATES } = require("../ui/debugger-time.js");
  assert.deepEqual(kinds.filter((kind) => !KINDS[kind]), []);
  for (const state of STATES) assert.ok(stateOf(state)[0]);
});

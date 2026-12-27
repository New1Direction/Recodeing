"use strict";

// The version of the page without a server answers the page's requests itself. Three of them asked for a
// variable that was not there, so reading or saving hooks, threads and automations failed every time.
const test = require("node:test");
const assert = require("node:assert/strict");
const { browserBuild } = require("./browser_build.cjs");

test("in the browser version hooks and rules are saved and read back", async (t) => {
  const call = await browserBuild(t);
  assert.deepEqual((await call("/api/gate/config", undefined, "GET")).hooks, []);
  const hooks = [{ event: "Stop", matcher: "", command: "true" }];
  assert.equal((await call("/api/gate/config", { hooks, rules: [] })).ok, true);
  assert.deepEqual((await call("/api/gate/config", undefined, "GET")).hooks, hooks);
});

test("in the browser version a thread is made, listed and removed", async (t) => {
  const call = await browserBuild(t);
  const listed = async () => (await call("/api/threads", undefined, "GET")).threads.map((thread) => thread.title);
  assert.deepEqual(await listed(), []);
  await call("/api/threads", { prompt: "Fix the parser" });
  assert.deepEqual(await listed(), ["Fix the parser"]);
  const [{ id }] = (await call("/api/threads", undefined, "GET")).threads;
  await call(`/api/threads/${id}`, undefined, "DELETE");
  assert.deepEqual(await listed(), []);
});

test("in the browser version an automation is made, listed and removed", async (t) => {
  const call = await browserBuild(t);
  const listed = async () => (await call("/api/automations", undefined, "GET")).automations.map((job) => job.name);
  assert.deepEqual(await listed(), []);
  const { automation } = await call("/api/automations", { name: "Nightly check", prompt: "Look" });
  assert.deepEqual(await listed(), ["Nightly check"]);
  await call(`/api/automations/${automation.id}`, undefined, "DELETE");
  assert.deepEqual(await listed(), []);
});

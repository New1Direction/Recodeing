"use strict";
// Parts of the page that load when they are needed: each has a script, and some have a style.
const assert = require("node:assert/strict");
const test = require("node:test");
const { openPage } = require("./whole_page.cjs");

async function loading(...how) {
  const shown = openPage();
  await shown.settle();
  const { head } = shown.document;
  const asked = (kind) => head.querySelectorAll(kind).filter((one) => /swarms\./.test(one.src ?? one.href ?? ""));
  const says = [];
  const ask = () => shown.page.loadPart(...how).then(() => says.push("there"), (error) => says.push(error.message));
  ask();
  return { ...shown, ask, says, scripts: () => asked("script"), styles: () => asked("link") };
}

test("a part is there when both its script and its style are", async () => {
  const { says, scripts, styles, settle } = await loading("swarms", { hasStyle: true });
  scripts()[0].onload();
  await settle();
  assert.deepEqual(says, [], "without its style it would be seen half made");
  styles()[0].onload();
  await settle();
  assert.deepEqual(says, ["there"]);
});

test("a part is loaded once, however often it is asked for", async () => {
  const { ask, says, scripts, styles, settle } = await loading("swarms", { hasStyle: true });
  ask();
  scripts()[0].onload();
  styles()[0].onload();
  await settle();
  ask();
  await settle();
  assert.deepEqual([says.length, scripts().length, styles().length], [3, 1, 1]);
});

test("a file that did not come is asked for again, and only that one", async () => {
  const { ask, says, scripts, styles, settle } = await loading("swarms", { hasStyle: true });
  const [script] = scripts();
  script.onload();
  styles()[0].onerror();
  await settle();
  assert.match(says[0], /swarms\.css/);
  assert.equal(styles().length, 0);
  ask();
  assert.ok(scripts().length === 1 && scripts()[0] === script, "a script does not run twice");
  styles()[0].onload();
  await settle();
  assert.equal(says[1], "there");
});

test("a part without a style waits for its script only", async () => {
  const { says, scripts, styles, settle } = await loading("swarms");
  assert.equal(styles().length, 0);
  scripts()[0].onload();
  await settle();
  assert.deepEqual(says, ["there"]);
});

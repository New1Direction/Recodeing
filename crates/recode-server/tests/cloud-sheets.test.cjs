"use strict";
// The sheets for what runs beside the agent: a link to a page of a dev server, an app that stays on, a Mac for builds.
// Home and the Bots screen open the same ones.
const assert = require("node:assert/strict");
const test = require("node:test");
const { openPage } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");

const wrong = { code: 409, message: "This port is taken." };

async function open(show, answers = {}) {
  const shown = openPage({ answers: { "POST /api/bots/cloud/ensure-bot": () => ({ bot: { id: "bot_1" } }), ...answers } });
  await shown.settle();
  shown.load("cloud-sheets.js");
  let done = 0;
  void show(shown.page.RecodeCloudSheets, () => { done += 1; });
  await shown.settle();
  const sheet = () => shown.document.querySelector(".sheet");
  const fill = (...values) => sheet().querySelectorAll("input, textarea").forEach((field, at) => { field.value = values[at]; });
  const send = async () => {
    sheet().querySelector("form").dispatchEvent(new Event("submit", { cancelable: true }));
    await shown.settle();
  };
  const sent = (what) => shown.asked.filter((one) => one.what === what).map((one) => ({ ...one.body }));
  return { ...shown, sheet, fill, send, sent, done: () => done };
}

test("a preview link is made for a port, and one that was found can be picked", async () => {
  const where = "POST /api/bots/bot_1/portals";
  let answer = wrong;
  const { sheet, fill, send, sent, done } = await open((sheets, done) => sheets.previewLink({ ports: [{ port: 5173 }], done }), { [where]: () => answer });
  sheet().querySelectorAll("button").find((one) => one.textContent.includes("5173")).click();
  assert.deepEqual(sheet().querySelectorAll("input").map((one) => one.value), ["Port 5173", "5173"]);
  await send();
  assert.ok(sheet().textContent.includes(wrong.message));
  assert.equal(done(), 0);
  fill(" Checkout ", "3000");
  answer = { ok: true };
  await send();
  assert.equal(sheet(), null, "it closes");
  assert.equal(done(), 1);
  assert.deepEqual(sent(where).at(-1), { name: "Checkout", target_port: 3000 });
});

test("an app that stays on gets a name, an address and a command, and a folder only when one is given", async () => {
  const where = "POST /api/bots/bot_1/boxes";
  const { fill, send, sent } = await open((sheets, done) => sheets.alwaysOnApp({ done }), { [where]: () => wrong });
  fill("Team page", "team", "npm start -- --port $PORT", "");
  await send();
  fill("Team page", "team", "npm start -- --port $PORT", " apps/team ");
  await send();
  const app = { name: "Team page", slug: "team", command: "npm start -- --port $PORT", auto_start: true };
  assert.deepEqual(sent(where), [app, { ...app, workdir: "apps/team" }]);
});

test("a change to an app goes to its agent in the person's words", async () => {
  const where = "POST /api/bots/cloud/boxes/team/edit";
  const { sheet, fill, send, sent, done } = await open((sheets, done) => sheets.changeApp({ app: { name: "Team page", slug: "team" }, done }), { [where]: () => ({ ok: true }) });
  assert.equal(sheet().querySelector("h2").textContent, "Change Team page");
  fill(" Show the birthdays ");
  await send();
  assert.deepEqual(sent(where), [{ instruction: "Show the birthdays" }]);
  assert.equal(done(), 1);
});

test("the command for a Mac is shown and can be copied, and a refusal is said", async () => {
  const where = "POST /api/bots/cloud/satellites/token";
  const { page, sheet, settle } = await open((sheets) => sheets.buildMac(), { [where]: () => ({ command: "orbd enroll abc" }) });
  assert.equal(sheet().querySelector("code").textContent, "orbd enroll abc");
  const copied = [];
  page.navigator.clipboard = { writeText: async (text) => { copied.push(text); } };
  sheet().querySelectorAll("button").find((one) => one.textContent === "Copy the command").click();
  await settle();
  assert.deepEqual(copied, ["orbd enroll abc"]);
  const refused = await open((sheets) => sheets.buildMac(), { [where]: () => wrong });
  assert.ok(refused.sheet().textContent.includes(wrong.message));
});

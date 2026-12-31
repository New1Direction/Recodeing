"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const { openWith, refused, words } = require("./at_the_page.cjs");
const { oddWords } = require("./writing.cjs");

const UI_DIR = path.join(__dirname, "..", "ui");

test("cloud-onboard.js parses cleanly, uses zero raw HTML, and stays Rebot-branded", () => {
  const src = fs.readFileSync(path.join(UI_DIR, "cloud-onboard.js"), "utf8");
  assert.ok(!src.includes("inner" + "HTML"), "must not use raw HTML injection");
  assert.ok(!/\bpuck\b/i.test(src), "must not contain legacy assistant naming");
  new vm.Script(src, { filename: "cloud-onboard.js" });
});

test("RecodeCloudOnboard generates private ntfy topics and formats ship modes", () => {
  const src = fs.readFileSync(path.join(UI_DIR, "cloud-onboard.js"), "utf8");
  const sandbox = {
    sessionStorage: { getItem: () => "" },
    crypto: require("node:crypto").webcrypto,
    location: { protocol: "https:", origin: "https://box.tail.ts.net" },
    globalThis: null,
  };
  sandbox.globalThis = sandbox;
  const page = vm.createContext(sandbox);
  vm.runInContext(fs.readFileSync(path.join(UI_DIR, "dollars.js"), "utf8"), page, { filename: "dollars.js" });
  vm.runInContext(src, page, { filename: "cloud-onboard.js" });

  const api = sandbox.RecodeCloudOnboard;
  assert.ok(api, "RecodeCloudOnboard must register on globalThis");
  const u1 = api.generatePrivateNtfyUrl();
  const u2 = api.generatePrivateNtfyUrl();
  assert.match(u1, /^https:\/\/ntfy\.sh\/recode-[0-9a-f]{16}$/);
  assert.notEqual(u1, u2, "generated ntfy topics must be unique");
  assert.equal(api.formatShipMode("pr_only"), "opens a pull request");
  assert.equal(api.formatShipMode("staged_promote"), "shows a preview and goes live when you say so");
  assert.equal(api.formatShipMode("auto_deploy"), "goes live when its checks pass");
  assert.equal(api.formatSpendCap(10), "At most $10 for a task");
  assert.equal(api.formatSpendCap(0.5), "At most $0.50 for a task");
  assert.equal(api.formatSpendCap(null), "No spending limit", "a limit nobody set must not be shown");
});

const ALERTS = "POST /api/bots/cloud/alerts";
const PROJECTS = "POST /api/bots/cloud/projects";

/** The page with one of the two sheets open. `told` is what the page was told of besides. */
async function open(name, answers = {}) {
  const page = await openWith(["cloud-onboard.js"], {
    "GET /api/bots/cloud/alerts": () => ({ configured: true, format: "ntfy", masked_url: "https://ntfy.sh/recode-1", has_token: false, bots_wired: 1 }),
    "GET /api/bots/cloud/projects": () => ({ gh_authenticated: false, projects: [] }),
    ...answers,
  });
  const told = [];
  page.page.recodeProjectSwitched = () => told.push("switched");
  if (name) await page.page.RecodeCloudOnboard[name]();
  await page.settle();
  return { ...page, told, read: () => words(page.sheet()) };
}

test("a project that was added is the one that the page shows", async () => {
  const { press, field, sent, told, $, sheet } = await open("openAddProject", { [PROJECTS]: () => ({ project: { name: "cafe" } }) });
  field("GitHub project or folder").value = " octo/cafe ";
  await press("Add project");
  assert.deepEqual(sent(PROJECTS), [{ repo: "octo/cafe", spend_cap_usd: 5, delivery_mode: "pr_only", switch_active: true }]);
  assert.equal(sheet(), null);
  assert.equal($("workspace-name").textContent, "cafe");
  assert.deepEqual(told, ["switched"], "the files and chats of the other one are gone");
});

test("a project that was opened from the list is the one that the page shows", async () => {
  const { press, page, document, told, $ } = await open("", { "POST /api/bots/cloud/projects/bot-1/activate": () => ({ ok: true }) });
  document.body.append(page.RecodeCloudOnboard.buildProjectsPanel({ projects: [{ bot_id: "bot-1", name: "cafe" }] }));
  await press("Open", $("rebot-sec-projects"));
  assert.equal($("workspace-name").textContent, "cafe");
  assert.deepEqual(told, ["switched"]);
});

test("a project that cannot be added or opened says why", async () => {
  const { press, wrong, page, document, settle, told } = await open("openAddProject", { [PROJECTS]: refused("There is no such project."), "POST /api/bots/cloud/projects/bot-1/activate": refused("Its folder is gone.") });
  await press("Add project");
  assert.equal(wrong(), "There is no such project.");
  page.closeSheet();
  const panel = page.RecodeCloudOnboard.buildProjectsPanel({ projects: [{ bot_id: "bot-1", name: "cafe", spend_cap_usd: null, delivery_mode: "auto_deploy", alerts_enabled: true }, { bot_id: "bot-2", name: "shop", active: true, spend_cap_usd: 5 }] });
  document.body.append(panel);
  assert.deepEqual(oddWords(panel), []);
  assert.match(words(panel), /No spending limit\. When it is done it goes live when its checks pass\. Alerts are on\./);
  await press("Open", panel);
  await settle();
  assert.equal(wrong(panel), "Its folder is gone.");
  assert.deepEqual(told, []);
});

test("alerts are saved, tried and turned off, one at a time, and each that fails says why", async () => {
  const answers = { [ALERTS]: ({ body }) => (body.disable ? { code: 500, message: "They could not be turned off." } : { masked_url: "https://ntfy.sh/recode-2", has_token: true, bots_wired: 2 }), [`${ALERTS}/test`]: refused("Nobody listens there.") };
  const { press, field, read, sent, wrong, sheet } = await open("openPhoneAlerts", answers);
  await press("Make a private address");
  const made = field("Address").value;
  assert.match(read(), new RegExp(`subscribe to ${made.split("/").pop()}\\. Whoever knows it can read your alerts\\.`));
  await press("Save");
  assert.deepEqual(sent(ALERTS), [{ format: "ntfy", url: made }]);
  assert.match(read(), /Saved\. Send a test alert to see that it reaches you\./);
  await press("Send a test alert");
  assert.equal(wrong(), "Nobody listens there.");
  await press("Turn off");
  assert.equal(wrong(), "They could not be turned off.");
  assert.deepEqual(oddWords(sheet()), []);
});

test("alerts that could not be read are not shown as none", async () => {
  const { wrong, named } = await open("openPhoneAlerts", { "GET /api/bots/cloud/alerts": refused("The settings could not be read.") });
  assert.equal(wrong(), "The settings could not be read.");
  assert.equal(named("Save"), undefined);
});

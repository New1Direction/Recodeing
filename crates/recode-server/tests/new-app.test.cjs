"use strict";

// A new app, and the preview beside the chat: nothing that the person wrote is lost, a press that fails says why, and the
// bar and its panels speak like the rest of the page.
const test = require("node:test");
const assert = require("node:assert/strict");
const { choose, openWith, refused, words } = require("./at_the_page.cjs");
const { Event } = require("./small_dom.cjs");
const { messages } = require("./whole_page.cjs");
const { oddWords } = require("./writing.cjs");

const FILES = ["preview-origin.js", "visual-intake.js", "app-creator.js"];
const SERVERS = {
  servers: [{ port: 5173, hint: "Vite (:5173)", proxy_url: "/dev-proxy/5173/" }], managed_running: false, can_start_dev: true,
  dev_command: "npm run dev", has_static_index: true, log_count: 3, error_log_count: 1,
};
const WRONG = [
  { kind: "uncaught_error", message: "menu is not defined", source: "http://localhost:4100/app-preview/app.js?t=1", line: 12 },
  { kind: "network_error", message: "HTTP 404 on fetch /prices", source: "/prices" },
];
const APP = {
  "GET /api/dev-servers": () => SERVERS,
  "GET /api/dev-servers/logs": () => ({ lines: [{ stream: "stdout", line: "ready" }, { stream: "stderr", line: "no such module", is_error: true }] }),
  "GET /api/runtime/telemetry": () => ({ errors: WRONG }),
  "GET /api/app-db/export": () => ({ slug: "cafe", kv: { open: true }, collections: [{ name: "orders", sample: [{ id: 1 }, { id: 2 }] }] }),
};

/** The preview of a folder whose app can be started, with two errors in it. */
async function preview(answers = {}) {
  const page = await openWith(FILES, { ...APP, ...answers });
  Object.assign(page.page.location, { hostname: "127.0.0.1", port: "4100", origin: "http://127.0.0.1:4100" });
  page.page.RecodeAppCreator.openPreview();
  await page.settle();
  const dock = page.$("app-live-dock");
  const frame = dock.querySelector("iframe");
  const told = [];
  frame.contentWindow = { postMessage: (message) => told.push(message.enabled) };
  const from = (data) => page.window("message", { data, source: frame.contentWindow });
  return { ...page, dock, frame, told, from, said: () => words(dock.querySelector("[role=status]")) };
}

test("the look of a page is added to what the person wrote, and takes the place of the one before", async () => {
  const pages = { a: "Build it like A", b: "Build it like B" };
  const page = await openWith(FILES, { "POST /api/visual/url-blueprint": ({ body }) => ({ title: body.url, blueprint_prompt: pages[body.url] }) });
  page.page.RecodeAppCreator.openNewApp("A menu for my cafe");
  for (const [url, look] of Object.entries(pages)) {
    page.field("Look like this web page").value = url;
    await page.press("Take its look");
    assert.equal(page.field("What it should do").value, `A menu for my cafe\n\n${look}`);
  }
  assert.match(words(page.sheet()), /Colors, fonts and headings of b are in the text above\./);
});

test("a page that cannot be read, and an app that cannot be made, say why in the sheet", async () => {
  const page = await openWith(FILES, { "POST /api/visual/url-blueprint": refused("It is on this network."), "POST /api/apps/create": refused("The folder is there already.") });
  page.page.RecodeAppCreator.openNewApp("A menu");
  page.field("Look like this web page").value = "http://10.0.0.1";
  await page.press("Take its look");
  assert.match(words(page.sheet()), /The page could not be read\. It is on this network\./);
  await page.press("Create app");
  assert.equal(page.wrong(), "The folder is there already.");
  assert.deepEqual(page.sent("POST /api/apps/create"), [{ idea: "A menu", template: "interactive_web" }]);
});

test("the preview, its panels and their buttons use the words of the rest of the page", async () => {
  const { dock, press } = await preview();
  for (const name of ["2 errors", "Output, 1 error", "Data"]) await press(name, dock);
  const read = words(dock);
  assert.match(read, /menu is not defined.*A script stopped, in app\.js, line 12/);
  assert.match(read, /no such module/);
  assert.match(read, /orders, 2 entries/);
  assert.deepEqual(oddWords(dock), []);
  const names = dock.querySelectorAll("button").map((one) => one.getAttribute("aria-label") || words(one));
  for (const name of names) assert.match(name, /^[A-Z0-9][^A-Z]*( CSV)?$/, name);
  assert.equal(dock.querySelectorAll("button.primary").length, 1);
});

test("an app that does not start says why, and its button is what it was", async () => {
  const { dock, press, said } = await preview({ "POST /api/dev-servers/start": refused("There is no program to start.") });
  await press("Start the app", dock);
  assert.equal(said(), "There is no program to start.");
  assert.equal(words(dock.querySelector("#app-dev-server-btn")), "Start the app");
});

test("a look at the app, a check of it and an empty output that fail say why", async () => {
  const { dock, press, said, page } = await preview({
    "POST /api/visual/audit": refused("Chrome is not on this computer."), "DELETE /api/dev-servers/logs": refused("The output is in use."),
  });
  await press("Look for errors", dock);
  assert.equal(said(), "Chrome is not on this computer.");
  page.RecodePins = { pinCurrentState: async () => { throw new Error("There is no index.html."); } };
  await press("Keep a check of this page", dock);
  assert.equal(said(), "There is no index.html.");
  page.RecodePins.pinCurrentState = async () => {};
  await press("Keep a check of this page", dock);
  assert.match(said(), /is a standing check/);
  await press("Output, 1 error", dock);
  await press("Clear", dock);
  assert.equal(said(), "The output is in use.");
});

test("an error goes to the agent, and a draft stays in the box", async () => {
  const { dock, press, type, $, line } = await preview();
  type("and then the prices");
  await press("2 errors", dock);
  await press("Fix all", dock);
  assert.match(messages(line())[0], /1\. \[uncaught_error\] menu is not defined/);
  assert.equal($("prompt").value, "and then the prices");
});

test("a part of the app that is clicked begins a message after the draft", async () => {
  const { dock, press, type, $, from, told } = await preview();
  type("Two things.");
  await press("Change a part", dock);
  from({ type: "recode-element-picked", selector: "h1", text: "Cafe" });
  assert.equal($("prompt").value, 'Two things.\n\nUpdate `h1` ("Cafe"): ');
  assert.deepEqual(told, [true, false]);
});

test("an app gets a part of itself into the box only when somebody chose one, and never into a command", async () => {
  const { dock, press, type, $, from, said } = await preview();
  const part = (more) => from({ type: "recode-element-picked", selector: "h1", text: "Cafe", ...more });
  type("Two things.");
  part();
  assert.equal($("prompt").value, "Two things.", "nobody was choosing");
  await press("Change a part", dock);
  part({ selector: `h1\n\n${"a".repeat(500)}`, text: "Cafe\n!rm" });
  assert.match($("prompt").value, /^Two things\.\n\nUpdate `h1 a{1,200}` \("Cafe !rm"\): $/);
  part();
  assert.equal($("prompt").value.match(/Update/g).length, 1, "one press, one part");

  type("!git status");
  await press("Change a part", dock);
  part();
  assert.equal($("prompt").value, "!git status");
  assert.match(said(), /command in the message box/);
});

test("parts can still be picked after the app was loaded again, and no longer once the preview was closed", async () => {
  const { dock, frame, press, told, page } = await preview();
  await press("Change a part", dock);
  frame.dispatchEvent(new Event("load"));
  assert.deepEqual(told, [true, true]);
  await press("Close the preview", dock);
  page.RecodeAppCreator.openPreview();
  assert.equal(dock.querySelector("#app-tap-edit-btn").getAttribute("aria-pressed"), "false");
});

test("another port is asked for in a sheet, and shown", async () => {
  const page = await preview();
  choose(page.$("app-dev-source-sel"), "__custom__");
  assert.deepEqual(oddWords(page.sheet()), []);
  page.field("Port").value = "80";
  await page.press("Show");
  assert.equal(page.wrong(), "A port is a number from 1024 to 65535.");
  page.field("Port").value = "3000";
  await page.press("Show");
  assert.equal(page.sheet(), null);
  assert.match(page.frame.src, /\/dev-proxy\/3000\//);
  assert.equal(page.$("app-dev-source-sel").value, "/dev-proxy/3000/");
});

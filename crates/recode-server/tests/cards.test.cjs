"use strict";

// The cards and strips of the chat and of Home: their words, and what a press on them does.
const test = require("node:test");
const assert = require("node:assert/strict");
const { openWith, words } = require("./at_the_page.cjs");
const { messages } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");
const { oddWords } = require("./writing.cjs");

/** The page with `card` in the chat. */
async function withCard(file, make, answers = {}) {
  const page = await openWith([file], answers);
  const card = make(page.page);
  page.document.body.append(card);
  return { ...page, card, press: (name) => page.press(name, card), named: (name) => page.named(name, card) };
}

// ---- the plan ----------------------------------------------------------------------------------------

const plan = (steps) => withCard("plan-card.js", (page) => page.RecodePlanCard.buildPlanCard(steps.map((text) => ({ text, checked: true }))));

test("a plan is sent once, and a draft stays in the box", async () => {
  const { card, press, named, pass, line, type, $ } = await plan(["Change the limiter", "Run the tests"]);
  assert.deepEqual(oddWords(card), []);
  type("and then the prices");
  await press("Build these steps");
  await press("Build these steps");
  await pass(100);
  assert.equal(messages(line()).length, 1);
  assert.match(messages(line())[0], /1\. Change the limiter\n2\. Run the tests/);
  assert.equal($("prompt").value, "and then the prices");
  assert.equal(named("Build these steps").disabled, true);
});

test("a plan without a step cannot be sent, and one has 14 steps at most", async () => {
  const { card, press, named } = await plan(["Change the limiter"]);
  const tick = card.querySelector("input");
  tick.checked = false;
  tick.dispatchEvent(new Event("change", { bubbles: true }));
  assert.equal(named("Build these steps").disabled, true);
  assert.equal(named("Give them to a remote agent").disabled, true);
  for (let i = 0; i < 13; i += 1) await press("Add step");
  assert.equal(named("Add step").disabled, true);
  assert.match(words(card), /13 of 14 steps/);
});

test("a remote agent gets the steps of the plan", async () => {
  const { press, page } = await plan(["Change the limiter", "Run the tests"]);
  const got = [];
  page.RecodeOrbFleet = { open: (task) => got.push(task) };
  await press("Give them to a remote agent");
  assert.match(got[0], /1\. Change the limiter\n2\. Run the tests/);
});

// ---- the first steps ---------------------------------------------------------------------------------

const APP = { project_name: "cafe", slug: "cafe", preview_url: "/app-preview/" };

test("in the simple view Home begins with three apps, in plain words", async () => {
  const { page, $, document, load } = await openWith([]);
  const [shell, steps] = [document.createElement("div"), document.createElement("div")];
  shell.className = "rebot-shell is-local";
  steps.className = "home-steps";
  shell.append(steps);
  $("home-view").replaceChildren(shell);
  load("experience-mode.js");
  page.RecodeExperienceMode.setMode("builder");
  assert.deepEqual(steps.querySelectorAll("button").map(words), ["Quotes and invoices", "Stock and orders", "Bookings"]);
  assert.deepEqual(oddWords(steps), []);
});

test("a starter app is made once, however often it is pressed, and by the name that the server knows", async () => {
  const { page, sent, load, settle } = await openWith([], { "POST /api/apps/create": () => APP });
  load("experience-mode.js");
  void page.RecodeExperienceMode.launchBusinessTemplate("quotes");
  void page.RecodeExperienceMode.launchBusinessTemplate("quotes");
  await settle();
  assert.deepEqual(sent("POST /api/apps/create").map((one) => [one.name, one.template]), [["Client Quotes & Invoices", "quotes"]]);
});

test("the apps to start from speak plainly, too", async () => {
  const { page, document, load } = await openWith([]);
  load("business-starters.js");
  load("home-quickstart.js");
  const part = document.createElement("div");
  const add = (tag, text) => part.append(Object.assign(document.createElement(tag), { textContent: text.replaceAll("&amp;", "&") }));
  for (const id of ["quotes", "inventory", "booking"]) {
    const { files, title } = page.RecodeBusinessStarters.getStarterBundle(id);
    add("h1", title);
    for (const [, tag, text] of files["index.html"].matchAll(/<(button|h1|h2|p|div)[^>]*>([^<]+)</g)) add(tag, text);
    for (const [, text] of files["app.js"].matchAll(/el\("button", "[^"]*", "([^"]+)"/g)) add("button", text);
  }
  for (const { title, meta } of page.RecodeHomeQuickstart.BLUEPRINTS) {
    add("button", title);
    add("p", meta);
  }
  assert.deepEqual(oddWords(part), []);
});

// ---- the connection to a model -----------------------------------------------------------------------

/** The rows of the accounts, as the panel for models draws them. */
async function accounts(answers) {
  const page = await openWith([], answers);
  const list = page.$("providers-list");
  for (const id of ["claude-agent", "gemini-agent", "local"]) {
    const [row, body] = [page.document.createElement("details"), page.document.createElement("div")];
    Object.assign(row, { open: true });
    row.dataset.provider = id;
    row.setAttribute("data-provider", id);
    body.className = "mp-row-body";
    row.append(body);
    list.append(row);
  }
  page.load("provider-connect.js");
  await page.settle();
  return { ...page, list };
}

test("the helpers for a model's connection speak plainly, and say what they found", async () => {
  const { page, list, $ } = await accounts({
    "GET /api/providers/readiness": () => ({ ollama_running: true, ollama_models: ["llama"], recommended_ollama_models: ["qwen"] }),
    "POST /api/providers/ping": () => ({ ok: true, latency_ms: 230, detail: "Connected" }),
  });
  await page.RecodeProviderConnect.refresh();
  assert.match(words(list), /Ollama runs, with 1 model/);
  await page.RecodeProviderConnect.ping();
  assert.equal(words($("rc-conn-ping-status")), "Connected, 230 ms");
  assert.deepEqual(oddWords(list), []);
  assert.deepEqual(oddWords($("orch-lead-label").parentElement), []);
  // Each stands in the part of the panel that it belongs to, once.
  assert.equal($("orch-lead-label").parentElement.className, "rc-lead-head-row");
  assert.ok($("rc-conn-ping-btn").closest(".rc-lead-head-row"));
  assert.ok($("rc-ollama-pull-btn").closest('[data-provider="local"]'));
  assert.deepEqual(list.querySelectorAll("[data-rc-cli-launch]").map((one) => one.closest("details").dataset.provider), ["claude-agent", "gemini-agent"]);
});

test("an Ollama that could not be asked is not shown as if nothing was wrong", async () => {
  const { page, list } = await accounts({ "GET /api/providers/readiness": () => ({ code: 500, message: "No answer." }) });
  await page.RecodeProviderConnect.refresh();
  assert.match(words(list), /Ollama could not be asked\. No answer\./);
});

// ---- what goes into the message box ------------------------------------------------------------------

test("a pasted stack trace is a chip with a name, and can be taken away", async () => {
  const { $, document, press, settle } = await openWith([]);
  const trace = "TypeError: no\n    at a (src/a.js:1:2)\n    at b (src/b.js:3:4)\n    at c (src/c.js:5:6)";
  $("prompt").dispatchEvent(Object.assign(new Event("paste", { bubbles: true, cancelable: true }), { clipboardData: { getData: () => trace, items: [] } }));
  await settle();
  const chips = document.querySelector(".rc-paste-chips");
  assert.match(words(chips), /Stack trace, 4 lines \(src\/a\.js:1:2\)/);
  assert.deepEqual(oddWords(chips), []);
  await press("Remove", chips);
  assert.equal(chips.hidden, true);
});

test("the panel that restyles a part of the page has the name of its command", async () => {
  const { page, document, load } = await openWith([]);
  load("pick-css.js");
  load("pick.js");
  page.RecodePick.start();
  const panel = document.querySelector(".pick-panel");
  assert.equal(panel.getAttribute("aria-label"), "Restyle one part of the page");
  assert.deepEqual(oddWords(panel), []);
});

// ---- a comment on a preview --------------------------------------------------------------------------

/** A page with the button for comments in it, as somebody with the link sees it. */
async function preview(answers = {}) {
  const page = await openWith([], answers);
  let root;
  page.document.createElement("div").constructor.prototype.attachShadow = function attachShadow() {
    root = page.document.createElement("div");
    return root;
  };
  page.document.currentScript = { dataset: { kind: "portal", targetId: "p1", botId: "bot-1", name: "Cafe" } };
  page.page.CSS = { escape: String };
  page.load("portal-overlay.js");
  const press = (name) => page.press(name, root);
  await press("Comment");
  const part = Object.assign(page.document.createElement("button"), { textContent: "Pay" });
  page.document.body.append(part);
  part.click();
  await page.settle();
  return { ...page, root, press, box: root.querySelector("textarea"), read: () => words(root) };
}
const SEND = "POST /api/bots/bot-1/portal-feedback";

test("a comment on a preview is sent with its part, and one that is empty or refused says so", async () => {
  let answer = { code: 403, error: "expired", message: "This link has ended." };
  const { root, press, box, sent, read } = await preview({ [SEND]: () => answer });
  assert.deepEqual(oddWords(root), []);
  await press("Send comment");
  assert.match(read(), /Write what should change first\./);
  box.value = "Greener";
  await press("Send comment");
  assert.match(read(), /Not sent\. This link has ended\./);
  assert.equal(box.value, "Greener");
  answer = { ok: true };
  await press("Send comment");
  assert.match(read(), /Sent\. The bot gets it\./);
  assert.deepEqual(sent(SEND).map((one) => one.comment), ["Greener", "Greener"]);
  assert.deepEqual(oddWords(root), []);
});

// ---- on a phone --------------------------------------------------------------------------------------

/** The page at an address of its own, as a phone opens it. `key` is what signs this phone in. */
async function atItsAddress(key) {
  const page = await openWith([]);
  Object.assign(page.page.location, { protocol: "https:", hostname: "box.example.net", origin: "https://box.example.net", hash: "" });
  for (const store of [page.page.localStorage, page.page.sessionStorage]) {
    for (const name of ["recode-session-token", "recode-cloud-token", "recode.cloud_token"]) store.removeItem(name);
  }
  if (key) page.page.sessionStorage.setItem("recode-session-token", key);
  page.load("mobile.js");
  await page.settle();
  return page;
}

test("a phone that is not signed in is asked for its link, in a field with a name", async () => {
  const { document, press, field, wrong } = await atItsAddress("");
  const card = document.querySelector(".mobile-cloud-connect");
  assert.deepEqual(oddWords(card), []);
  field("Your private link", card).value = "https://box.example.net/";
  await press("Sign in", card);
  assert.equal(wrong(card), "This is not the whole link. It ends with # and 64 characters.");
});

test("the private link can be copied by hand when the browser does not let the page", async () => {
  const key = "a".repeat(64);
  const { page, document, press, field, sheet } = await atItsAddress(key);
  const menu = [...document.querySelectorAll(".mobile-drawer-quick")].at(-1);
  assert.deepEqual(oddWords(menu), []);
  page.navigator.clipboard = { writeText: async () => { throw new Error("no"); } };
  await press("Copy private link", menu);
  assert.equal(field("Link").value, `https://box.example.net/#${key}`);
  assert.deepEqual(oddWords(sheet()), []);
});

"use strict";

// Bots: a list, a chat and the panels beside it. Here a dashboard has one of every kind of thing in it, so that each
// button and each word of a panel is on the page that is checked.
const test = require("node:test");
const assert = require("node:assert/strict");
const { dashboard, openPage } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");
const { oddWords } = require("./writing.cjs");

const NOW = Date.now();
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const each = (names, make) => names.map(make);

// ---- what the server has ----------------------------------------------------------------------------------------------

const BOT = {
  id: "bot_1", name: "Shop keeper", state: "active", responsibility: "Keep the shop healthy.", instructions: "Small changes.", success_criteria: "The checks pass.",
  verify_command: "cargo test", repos: ["acme/shop"], project_path: "/work/shop", base_branch: "main", needs_you: 2, running_workers: 2, open_tasks: 3,
  model: { provider: "claude-agent", model: "opus" }, policy: { prepare: "allow", publish_pr: "ask", act_on_events: "deny" },
  limits: {
    max_concurrent_workers: 2, max_open_tasks: 10, max_requests_per_day: 400, max_requests_per_task: 60, max_requests_per_lead_run: 20, max_attempts: 3,
    max_task_runtime_ms: 1_800_000, max_verify_runtime_ms: 600_000, estimated_micro_usd_per_request: 20_000,
  },
  cloud: {
    backend: "orbd", orbd: { max_micro_usd_per_task: 2_000_000, allow_egress: ["registry.npmjs.org"], engine: "claude-code" },
    delivery: { mode: "staged_promote", adapter: "command", stage_command: "bin/stage", health_expect: "ok", protected_globs: ["auth/**"] },
    notify: { format: "ntfy", url_env: "RECODE_NOTIFY_URL", token_env: "NTFY_TOKEN" },
  },
};
const TASK = {
  title: "Fix the limiter", kind: "code", inputs: [], attempt: 1, max_attempts: 3, updated_at_ms: NOW, objective: "Count each request once.", branch: "bots/limiter",
  base_commit: "1a2b3c4d5e6f7a8b", write_scope: ["src/**"], depends_on: ["task_0"], changed_files: ["src/limit.rs"], outcomes: {},
};
const TASK_STATES = ["queued", "provisioning", "running", "verifying", "reviewing", "awaiting_approval", "publishing", "succeeded", "failed", "cancelled", "blocked"];
const RUN = { kind: "worker", state: "running", reserved_requests: 12, used_requests: null, started_at_ms: NOW - 65_000, ended_at_ms: null, exit_code: null, note: null };
const RUNS = [
  RUN,
  { ...RUN, state: "exited", used_requests: 1, ended_at_ms: NOW, exit_code: 0 },
  { ...RUN, kind: "verify", state: "exited", used_requests: 3, ended_at_ms: NOW, exit_code: 101, note: "timed out" },
  { ...RUN, kind: "integration", state: "lost", ended_at_ms: NOW },
  { ...RUN, state: "cancelled", ended_at_ms: NOW },
];
const ARTIFACTS = each(["patch", "summary", "verification", "stdout", "stderr", "conflict"], (kind) => ({
  id: `art_${kind}`, kind, bytes: 2048, label: kind === "patch" ? " src/limit.rs | 3 +-\n 1 file changed, 2 insertions(+), 1 deletion(-)" : "orbd worker summary",
}));
const RELEASE = { task_id: "task_1", delivery_mode: "auto_deploy", target: "production", source_commit: "9f8e7d6c5b4a", updated_at_ms: NOW, staged_url: "https://stage.example", production_url: "https://shop.example" };
const RELEASE_STATES = ["queued", "integrating", "staging", "awaiting_promote", "promoting", "checking_health", "live", "rolling_back", "rolled_back", "failed", "cancelled"];
const WORK = {
  limits: BOT.limits, requests_today: { confirmed: 11, reserved_or_unknown: 12 }, metered_micro_usd_today: 31_200, estimated_micro_usd_today: 460_000,
  tasks: [
    ...each(TASK_STATES, (state) => ({ task: { ...TASK, id: `task_${state}`, state }, runs: [], artifacts: [], operations: [] })),
    {
      task: {
        ...TASK, id: "task_all", title: "Put the parts together", kind: "integration", inputs: ["a", "b"], state: "running", write_scope: [],
        outcomes: { patch_prepared: true, checks_passed: true, reviewed: true, approved: true, pr_url: "https://git.example/1", merged: true, staged_url: "https://stage.example", production_url: "https://shop.example", cost_micro_usd: 1200 },
      },
      runs: RUNS, artifacts: ARTIFACTS,
      operations: each(["requested", "succeeded", "failed", "uncertain"], (state) => ({ kind: "publish_pr", state, attempts: 1 })),
    },
    { task: { ...TASK, id: "task_again", state: "queued", failure: "The checks failed.", next_attempt_at_ms: NOW, outcomes: { checks_passed: false } }, runs: [], artifacts: [], operations: [] },
  ],
  releases: each(RELEASE_STATES, (state) => ({ ...RELEASE, id: `rel_${state}`, state, previous_deployment_id: state === "live" ? "dep_0" : null, failure: state === "failed" ? "The page did not answer." : null })),
  lead_runs: [{ ...RUN, kind: "lead" }],
};
const ASK = { why: "The bot is not sure.", recommendation: "Use the small one.", created_at_ms: NOW, evidence: {}, alternatives: [] };
const ask = (kind, action, more = {}) => ({ due: true, item: { ...ASK, id: `ask_${action || kind}`, title: `About the ${action || kind}`.replaceAll("_", " "), kind, state: "open", action: action ? { kind: action } : {}, ...more } });
const INBOX = {
  needs_you: 8,
  items: [
    ask("review_patch", "publish_pr", { after_text: "A pull request opens.", evidence: { files: ["src/limit.rs"], patch_artifact: "art_patch", staged_url: "https://stage.example" } }),
    ask("promote_release", "promote_release"),
    ask("approval", "start_task"),
    ask("blocker", "retry_publish"),
    ask("access", "act_on_event", { action: { kind: "act_on_event", event: { text: "Please merge this." } } }),
    ask("decision", "", { alternatives: ["Keep it", "Drop it"] }),
    ask("budget", "", { state: "snoozed", snooze_until_ms: NOW + 1 }),
    ...each(["approved", "rejected", "changes_requested", "answered", "stale", "withdrawn"], (state) => ({
      due: false, item: { ...ASK, id: `ask_${state}`, title: "An older question", kind: "decision", state, action: {}, resolved_at_ms: NOW, response_text: "Yes." },
    })),
  ],
};
const NOTE = { scope: "project", status: "user_instruction", kind: "fact", sources: [{ event: 12 }, { artifact: "art_patch" }, { task: "task_1" }, { url: "https://git.example/1" }], created_at_ms: NOW, disputed: false };
const MEMORY = {
  entries: [
    ...each(["preference", "constraint", "fact", "decision", "procedure", "question"], (kind) => ({ ...NOTE, id: `mem_${kind}`, kind, text: `A ${kind}.` })),
    { ...NOTE, id: "mem_seen", status: "verified_observation", scope: "bot", text: "The shop uses Rust.", disputed: true },
    { ...NOTE, id: "mem_guess", status: "hypothesis", text: "The limiter counts twice.", sources: [] },
    { ...NOTE, id: "mem_old", text: "An old one.", superseded_by: "mem_fact" },
    { ...NOTE, id: "mem_gone", text: "", deleted_at_ms: NOW },
  ],
};
const SOURCES = {
  sources: [
    ...each(["user", "bot", "controller", "trigger"], (actor) => ({ kind: "event", seq: 12, event: { actor, text: "Count once.", created_at_ms: NOW } })),
    { kind: "task", task: { title: "Fix the limiter", state: "awaiting_approval" } },
    { kind: "artifact", artifact: ARTIFACTS[0] },
    { kind: "missing", source: { event: 1 } },
  ],
};
const AUTOMATION = {
  schedules: [
    { id: "sch_1", label: "Morning check", spec: "weekdays 09:00", timezone: "Europe/Berlin", catch_up: "skip", prompt: "Look at the checks.", next_at_ms: NOW, last_run_at_ms: NOW, last_status: "fired" },
    { id: "sch_2", label: "Weekly look", spec: "weekly mon 09:00", timezone: "UTC", catch_up: "run_once", prompt: "Look at the issues.", paused: true, last_run_at_ms: NOW, last_status: "fired late (catch-up)" },
    { id: "sch_3", label: "Night check", spec: "every 2h", timezone: "UTC", catch_up: "skip", prompt: "Look again.", next_at_ms: NOW, last_status: "skipped: missed while Recodeing was closed" },
  ],
  triggers: each([
    ["github_issues", { repo: "acme/shop", label: "bot" }], ["github_pr_followup", { repo: "acme/shop" }],
    ["linear_issues", { secret_env: "LINEAR_KEY", assignee: "me", label: "bot", comment_on_pr: true }], ["slack_mentions", { secret_env: "SLACK_KEY", channel: "C01" }],
    ["github_webhook", { secret_env: "HOOK_KEY", events: ["issues"] }],
  ], ([kind, config]) => ({ id: `trg_${kind}`, kind, config, cooldown_ms: 600_000, poll_every_ms: 300_000, last_polled_at_ms: NOW, last_status: "checked 3 issues, acted on 1" })),
};
const HOME = {
  summary: "Two things wait for you.", counts: { needs_you: 1, staged_promote: 1, working: 1, portals: 1, boxes_running: 1 },
  needs_you: [{ id: "ask_1", bot_id: "bot_1", bot_name: "Shop keeper", kind: "review_patch", title: "Look at the limiter", body: "The checks pass." }],
  releases: [{ ...RELEASE, id: "rel_1", bot_id: "bot_1", bot_name: "Shop keeper", state: "awaiting_promote" }],
  portals: [{ id: "por_1", bot_id: "bot_1", bot_name: "Shop keeper", name: "Checkout", target_port: 5173, url: "/portal/por_1/" }],
  boxes: each(["running", "stopped", "failed"], (state) => ({ slug: `wiki-${state}`, bot_id: "bot_2", bot_name: "Docs keeper", name: `The ${state} wiki`, port: 8123, command: "bin/wiki", state, url: `/box/wiki-${state}/`, last_health_ok: null, last_error: null })),
  satellites: [
    { name: "mac-mini", os: "macos", arch: "aarch64", os_version: "macOS 15.1", state: "Active", online: true, busy: 0, operations: ["swift_build", "xcodebuild_test"] },
    { name: "old-mini", state: "Active", online: false, operations: [] },
  ],
};
const ANSWERS = {
  "GET /api/bots/status": () => ({ enabled: true, needs_you: 2, jail: { available: false, detail: "No sandbox here" }, gh: false }),
  "GET /api/bots": () => [BOT, { ...BOT, id: "bot_2", name: "Docs keeper", state: "paused", needs_you: 0 }, { ...BOT, id: "bot_3", name: "Old keeper", state: "archived", needs_you: 0 }],
  "GET /api/bots/bot_1": () => BOT,
  "GET /api/bots/bot_1/automation": () => AUTOMATION,
  "GET /api/bots/bot_1/events?limit=300": () => ({ events: [{ seq: 1, kind: "user_message", text: "Look at the limiter.", created_at_ms: NOW }], cursor: 1, state: "active" }),
  "GET /api/bots/bot_1/events?after=1": () => ({ events: [], cursor: 1, state: "active" }),
  "GET /api/bots/bot_1/work": () => WORK,
  "GET /api/bots/inbox?bot=bot_1": () => INBOX,
  "GET /api/bots/bot_1/memory": () => MEMORY,
  "GET /api/bots/bot_1/memory/mem_fact/sources": () => SOURCES,
  "GET /api/bots/bot_1/memory/export": () => MEMORY,
  "GET /api/bots/bot_1/artifacts/art_patch": () => ({ artifact: { ...ARTIFACTS[0], created_at_ms: NOW }, text: "diff --git a/x b/x\n+one\n-two" }),
  "GET /api/bots/cloud/home": () => HOME,
  "GET /api/bots/cloud/ports": () => ({ ports: [{ port: 5173, host: "127.0.0.1" }] }),
  "GET /api/bots/cloud/satellites": () => ({ control_url: "http://100.64.0.1:7700", satellites: [] }),
  "GET /api/bots/cloud/boxes/wiki-running/logs": () => ({ logs: "started" }),
  "POST /api/bots/cloud/satellites/token": () => ({ command: "recode enroll abc" }),
};

// ---- the page ---------------------------------------------------------------------------------------------------------

/** Bots, open at `tab`. `more` is what this dashboard answers in another way. */
async function open(tab, more = {}, spoken) {
  const answers = { ...ANSWERS, ...more };
  const page = openPage({ answers });
  if (spoken) Object.assign(page.page, spoken);
  await page.settle();
  page.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  for (const name of ["rebot-home.js", "bots-panels.js", "bots-settings.js", "bots-cloud.js", "bots.js", "cloud-sheets.js"]) page.load(name);
  page.page.loadPart = async () => {};
  const bots = page.of("globalThis.RecodeBots");
  bots.init({ apiHeaders: page.of("apiHeaders"), nav: page.$("nav-bots"), badge: page.$("rail-bots-badge"), panel: page.$("bots-view") });
  await page.pass(50);
  if (tab) bots.requestTab(tab);
  page.page.switchView("bots");
  await quiet(page);
  return page;
}
async function quiet(page) {
  for (let i = 0; i < 6; i += 1) await page.settle();
}
const side = (page) => page.$("bots-view").querySelector(".bots-side-body");
const sheets = (page) => page.document.querySelectorAll(".sheet");
const inSight = (node) => !node.closest("[hidden]");
const posts = (page, what) => page.asked.filter((one) => one.what === `POST ${what}`);
const wait = () => { const it = {}; it.done = new Promise((done, fail) => Object.assign(it, { go: done, fail })); return it; };

function button(scope, name) {
  const found = scope.querySelectorAll("button").find((one) => words(one) === name || one.getAttribute("aria-label") === name);
  assert.ok(found, `there is no "${name}" in "${words(scope).slice(0, 600)}"`);
  return found;
}
async function press(page, name, scope = side(page)) {
  const node = button(scope, name);
  node.click();
  await quiet(page);
  return node;
}
/** The card or row that has `text` in it. */
function card(page, text) {
  const found = side(page).querySelectorAll(".bots-item").filter((one) => words(one).includes(text)).at(-1);
  assert.ok(found, `nothing has "${text}" in it`);
  return found;
}
const fieldOf = (scope, name) => {
  const found = scope.querySelectorAll("label").find((one) => words(one.querySelector("span")) === name);
  assert.ok(found, `there is no field "${name}" in ${scope.querySelectorAll("label").map((one) => words(one.querySelector("span")))}`);
  return found.querySelector("input, textarea, select");
};

/** `names` are what a person called things: they are written as they came. */
function readsWell(scope, ...names) {
  assert.deepEqual(oddWords(scope).filter((text) => !names.includes(text)), []);
  const texts = scope.querySelectorAll("*").filter((node) => node.children.length === 0 && !node.closest("code, pre")).map(words);
  assert.deepEqual(texts.filter((text) => /\((s|es)\)|orbd|\b[a-z]+_[a-z]+\b|undefined|null/.test(text)), [], "no words of the code");

  for (const field of scope.querySelectorAll("input, select, textarea")) {
    assert.ok(field.closest("label")?.querySelector("span")?.textContent, `a field has its name in sight, also this one: ${field.placeholder}`);
  }
}

// ---- how it reads -----------------------------------------------------------------------------------------------------

for (const tab of ["cloud", "work", "inbox", "memory", "settings"]) {
  test(`the panel "${tab}" writes like the rest of the app, and its fields have names`, async () => {
    const page = await open(tab);
    assert.ok(words(side(page)).length > 200, "it has something of every kind in it");
    readsWell(side(page));
  });
}

test("the list, the chat and what is in the way are said in words that a person knows", async () => {
  const page = await open("work", { "GET /api/bots": () => [{ ...BOT, model: { lead_mock: "x" } }, { ...BOT, id: "bot_2", running_workers: 0, needs_you: 0 }] });
  const view = page.$("bots-view");
  assert.deepEqual(oddWords(view), []);
  assert.match(words(view.querySelector(".bots-pills")), /No sandbox for its commands.*GitHub CLI is not installed/);
  assert.match(words(view.querySelector(".bots-list")), /Working on 2 tasks.*3 open tasks/);
  assert.match(words(view.querySelector(".bots-chat-head")), /Scripted, not a model/, "no one takes a script for a model");
});

test("Cloud says what waits, and what each thing on the server does", async () => {
  const page = await open("cloud");
  const all = words(side(page));
  assert.match(all, /^What needs me\? ?2 waiting ?Two things wait for you\./);
  assert.equal(side(page).querySelectorAll("strong").length, 0, "no row of numbers");
  assert.deepEqual(side(page).querySelectorAll("h3").map(words), ["Waits for you", "Preview links", "Always-on apps", "Macs for builds"]);
  assert.match(words(card(page, "has a new version")), /Ready to publish.*Open preview.*Publish/);
  assert.match(words(card(page, "Look at the limiter")), /Shop keeper.*Answer/);
  assert.match(words(card(page, "Checkout")), /Live.*[Pp]ort 5173.*Open and comment.*Stop/);
  assert.match(words(card(page, "The running wiki")), /Working.*\/box\/wiki-running\/, port 8123.*Open.*Change by chat.*Restart.*Stop.*Check it.*Logs/);
  assert.match(words(card(page, "The stopped wiki")), /Stopped.*Change by chat.*Start.*Check it.*Logs/);
  assert.match(words(card(page, "mac-mini")), /Online.*macOS 15\.1 on arm64, 0 at work.*swift build, xcodebuild test/);
  assert.match(words(card(page, "old-mini")), /Offline.*macOS on arm64, 0 at work/, "a Mac that is away is not active");
  for (const name of ["New preview link", "New app", "Connect a Mac"]) button(side(page), name);
});

test("Cloud with nothing in it says what each part is for, and asks for nothing", async () => {
  const page = await open("cloud", { "GET /api/bots/cloud/home": () => ({ summary: "Nothing waits.", counts: {} }) });
  assert.equal(side(page).querySelectorAll(".bots-pill").length, 0);
  assert.deepEqual(side(page).querySelectorAll("h3").map(words), ["Preview links", "Always-on apps", "Macs for builds"]);
  for (const text of [
    "See a page from your dev server on your phone, and tap it to leave a comment.",
    "Keep a dashboard or a small web app running on your server.",
    "Build for macOS and iOS on a Mac that is reached over Tailscale.",
  ]) assert.ok(words(side(page)).includes(text), text);
});

const TALKS = { speechSynthesis: { cancel() {}, speak() {} }, SpeechSynthesisUtterance: class {} };
test("Cloud reads its summary aloud only where the browser can", async () => {
  assert.ok(button(side(await open("cloud", {}, TALKS)), "Read aloud"));
  assert.doesNotMatch(words(side(await open("cloud"))), /Read aloud/);
});

test("settings stand under short names, and only what matters for the choice is asked", async () => {
  const page = await open("settings");
  const names = side(page).querySelectorAll("h3").map(words);
  assert.ok(names.length >= 10 && names.every((name) => name.length < 32), String(names));
  const asked = () => side(page).querySelectorAll("label").filter(inSight).map((one) => words(one.querySelector("span")));
  assert.ok(asked().includes("Websites its tasks may reach"));
  const where = fieldOf(side(page), "Where its tasks run");
  where.value = "local";
  where.dispatchEvent(new Event("change", { bubbles: true }));
  assert.ok(!asked().includes("Websites its tasks may reach"), "that is only for tasks in Docker");
  assert.ok(asked().includes("For one try of a task, at most ($)"), "what it may cost holds in both places");
  const how = fieldOf(side(page), "What happens with a finished change");
  how.value = "pr_only";
  how.dispatchEvent(new Event("change", { bubbles: true }));
  assert.ok(!asked().includes("Address of the live page"));
});

test("settings keep saying what costs, what cannot be undone and what is not held back", async () => {
  const text = words(side(await open("settings")));
  for (const fact of [
    /Pausing lets running tasks finish and starts nothing new/, /cancels its open tasks for good/, /You merge/, /only to estimate/i, /UTC/, /Planning is not counted/,
    /never the secret itself/, /never published by itself/, /not databases/, /Nothing is merged/, /untrusted/, /through a tunnel/,
  ]) assert.match(text, fact);
});

// ---- the sheets -------------------------------------------------------------------------------------------------------

const SHEETS = {
  "New bot": ["work", (page) => press(page, "New bot", page.$("bots-view"))],
  "Changes": ["work", (page) => press(page, "Changes: 1 file changed, 2 insertions(+), 1 deletion(-)")],
  "Why it remembers this": ["memory", (page) => press(page, "Sources (4)", card(page, "A fact."))],
  "Memory of Shop keeper": ["memory", (page) => press(page, "Export")],
  "Logs of The running wiki": ["cloud", (page) => press(page, "Logs")],
  "New preview link": ["cloud", (page) => press(page, "New preview link")],
  "New always-on app": ["cloud", (page) => press(page, "New app")],
  "Change The running wiki": ["cloud", (page) => press(page, "Change by chat", card(page, "The running wiki"))],
  "Connect a Mac for builds": ["cloud", (page) => press(page, "Connect a Mac")],
  "New schedule": ["settings", (page) => press(page, "New schedule")],
  "New trigger": ["settings", (page) => press(page, "New trigger")],
};
for (const [name, [tab, show]] of Object.entries(SHEETS)) {
  test(`the sheet "${name}" is the one that every part of the app opens`, async () => {
    const page = await open(tab);
    await show(page);
    assert.equal(sheets(page).length, 1);
    assert.equal(sheets(page)[0].querySelector("h2").textContent, name);
    readsWell(sheets(page)[0], ...(/ of |^Change /.test(name) ? [name] : []));
    assert.ok(sheets(page)[0].querySelectorAll("button.primary").length <= 1);
    button(sheets(page)[0], "Close").click();
    assert.equal(sheets(page).length, 0);
  });
}

const send = async (page, ...values) => {
  const form = sheets(page)[0].querySelector("form");
  form.querySelectorAll("input, textarea").forEach((field, at) => { field.value = values[at] ?? ""; });
  form.dispatchEvent(new Event("submit", { cancelable: true }));
  await quiet(page);
};

test("a link or an app that is made beside an open bot belongs to that bot", async () => {
  const page = await open("cloud", { "POST /api/bots/bot_1/portals": () => ({}), "POST /api/bots/bot_1/boxes": () => ({}) });
  await press(page, "New preview link");
  await send(page, "Checkout", "3000");
  await press(page, "New app");
  await send(page, "Team page", "team", "npm start");
  assert.equal(sheets(page).length, 0);
  assert.deepEqual([posts(page, "/api/bots/bot_1/portals").length, posts(page, "/api/bots/bot_1/boxes").length], [1, 1]);
  assert.equal(posts(page, "/api/bots/cloud/ensure-bot").length, 0, "no other one is asked to look after them");
});

test("a change to an app can be dictated, and leads to the bot that makes it", async () => {
  const page = await open("cloud", { "GET /api/bots": () => [BOT, { ...BOT, id: "bot_2", name: "Wiki keeper" }], "POST /api/bots/cloud/boxes/wiki-running/edit": () => ({}) }, { SpeechRecognition: class {} });
  await press(page, "Change by chat", card(page, "The running wiki"));
  assert.ok(button(sheets(page)[0], "Voice dictation"));
  await send(page, "Show the birthdays");
  assert.equal(posts(page, "/api/bots/cloud/boxes/wiki-running/edit").length, 1);
  assert.match(words(page.$("bots-view").querySelector('.bots-list [aria-current="true"]')), /Wiki keeper/);
});

test("a new bot is made once, and is the open one then", async () => {
  const made = wait();
  const bots = [BOT];
  const page = await open("work", {
    "GET /api/bots": () => bots,
    "POST /api/bots": async () => { await made.done; bots.push({ ...BOT, id: "bot_9", name: "Release keeper" }); return bots.at(-1); },
    "GET /api/bots/bot_9/events?limit=300": () => ({ events: [], cursor: 0, state: "active" }),
  });
  await press(page, "New bot", page.$("bots-view"));
  const form = sheets(page)[0].querySelector("form");
  fieldOf(form, "Name").value = "Release keeper";
  fieldOf(form, "What it looks after").value = "Releases.";
  fieldOf(form, "GitHub repository").value = "acme/shop, acme/docs";
  form.requestSubmit();
  form.requestSubmit();
  made.go();
  await quiet(page);
  assert.equal(posts(page, "/api/bots").length, 1);
  assert.deepEqual(posts(page, "/api/bots")[0].body, {
    name: "Release keeper", responsibility: "Releases.", repos: ["acme/shop", "acme/docs"], verify_command: "", instructions: "", success_criteria: "",
  });
  assert.equal(sheets(page).length, 0);
  assert.match(words(page.$("bots-view").querySelector(".bots-chat-head")), /Release keeper/);
});

test("a new bot stays the open one when an older look at the list is answered late", async () => {
  const late = wait();
  let isHeld = false;
  const bots = [BOT];
  const page = await open("work", {
    "GET /api/bots": async () => {
      const then = [...bots];
      if (isHeld) { isHeld = false; await late.done; }
      return then;
    },
    "POST /api/bots": () => { bots.push({ ...BOT, id: "bot_9", name: "Release keeper" }); return bots.at(-1); },
    "GET /api/bots/bot_9/events?limit=300": () => ({ events: [], cursor: 0, state: "active" }),
  });
  isHeld = true;
  while (isHeld) await page.pass(500);
  await press(page, "New bot", page.$("bots-view"));
  const form = sheets(page)[0].querySelector("form");
  fieldOf(form, "Name").value = "Release keeper";
  fieldOf(form, "What it looks after").value = "Releases.";
  form.requestSubmit();
  await quiet(page);
  late.go();
  await quiet(page);
  assert.match(words(page.$("bots-view").querySelector(".bots-chat-head")), /Release keeper/);
  assert.match(words(page.$("bots-view").querySelector(".bots-list")), /Release keeper/);
});

// ---- a press does one thing, and says when it did not -----------------------------------------------------------------

for (const [name, text, what] of [
  ["Publish", "has a new version", "/api/bots/bot_1/releases/rel_1/promote"],
  ["Stop", "Checkout", "/api/bots/bot_1/portals/por_1/stop"],
  ["Restart", "The running wiki", "/api/bots/cloud/boxes/wiki-running/restart"],
  ["Start", "The stopped wiki", "/api/bots/cloud/boxes/wiki-stopped/start"],
  ["Stop", "The running wiki", "/api/bots/cloud/boxes/wiki-running/stop"],
  ["Check it", "The running wiki", "/api/bots/cloud/boxes/wiki-running/health"],
]) {
  test(`"${name}" ${text} asks once, however often it is pressed, and says what went wrong beside it`, async () => {
    const answer = wait();
    const home = structuredClone(HOME);
    const page = await open("cloud", {
      "GET /api/bots/cloud/home": () => structuredClone(home),
      [`POST ${what}`]: async () => { await answer.done; return { code: 409, error: "Something else is on its way." }; },
    });
    const place = () => card(page, text);
    button(place(), name).click();
    button(place(), name).click();
    home.summary = "One more thing waits for you.";
    await page.pass(6_000);
    button(place(), name).click();
    await quiet(page);
    assert.equal(posts(page, what).length, 1);
    answer.go();
    await quiet(page);
    assert.match(words(place()), /Something else is on its way\./);
    await page.pass(12_000);
    assert.match(words(place()), /Something else is on its way\./, "it is still there when the panel was read again");
    assert.ok(!button(place(), name).disabled);
  });
}

test("what a check of an app found is said in words", async () => {
  const wiki = { ...HOME.boxes[0] };
  const checked = (more) => () => (Object.assign(wiki, more), { box: wiki });
  const answers = { "GET /api/bots/cloud/home": () => ({ ...HOME, boxes: [structuredClone(wiki)] }), "POST /api/bots/cloud/boxes/wiki-running/health": checked({ last_health_ok: false, last_error: "connect failed: refused" }) };
  const page = await open("cloud", answers);
  await press(page, "Check it");
  assert.match(words(card(page, "The running wiki")), /Not answering.*It did not answer the last check: connect failed: refused/);
  Object.assign(wiki, { last_health_ok: true, last_error: null });
  await page.pass(6_000);
  assert.match(words(card(page, "The running wiki")), /Working.*It answered the last check\./);
});

test("logs that cannot be read say so on their card", async () => {
  const page = await open("cloud", { "GET /api/bots/cloud/boxes/wiki-running/logs": () => ({ code: 500, error: "There is no log file." }) });
  await press(page, "Logs");
  assert.equal(sheets(page).length, 0);
  assert.match(words(card(page, "The running wiki")), /There is no log file\./);
});

test("an answer to a question stays to be read", async () => {
  const page = await open("cloud", { "POST /api/bots/cloud/rebot": () => ({ handled_locally: true, reply: "Two things wait: the limiter and the release." }) });
  const field = fieldOf(side(page), "Ask something, or give a task");
  field.value = "What needs me?";
  field.closest("form").requestSubmit();
  await quiet(page);
  assert.match(words(side(page)), /Two things wait: the limiter and the release\./);
  assert.equal(fieldOf(side(page), "Ask something, or give a task").value, "");
  await page.pass(12_000);
  assert.match(words(side(page)), /Two things wait: the limiter and the release\./);
  assert.deepEqual(posts(page, "/api/bots/cloud/rebot")[0].body, { text: "What needs me?", bot_id: "bot_1" });
});

test("Answer leads to what waits, also for the bot that is open", async () => {
  const page = await open("cloud");
  await press(page, "Answer");
  assert.equal(page.$("bots-view").querySelector(".bots-tab.is-active").dataset.tab, "inbox");
  assert.match(words(side(page)), /8 things need you/);
});

test("a file that cannot be read says so where it was asked for", async () => {
  const page = await open("inbox", { "GET /api/bots/bot_1/artifacts/art_patch": () => ({ code: 404, error: "The file is gone." }) });
  await press(page, "See the changes");
  assert.match(words(card(page, "About the publish pr")), /The file is gone\./);
  assert.equal(sheets(page).length, 0);
});

test("a memory that cannot be exported says so in the panel", async () => {
  const page = await open("memory", { "GET /api/bots/bot_1/memory/export": () => ({ code: 500, error: "The memory cannot be read." }) });
  await press(page, "Export");
  await page.pass(6_000);
  assert.match(words(side(page)), /The memory cannot be read\./);
});

// ---- the panel goes on under the person's hands -----------------------------------------------------------------------

test("one failed look does not stand in the way of the next", async () => {
  let fails = false;
  const page = await open("work", { "GET /api/bots/bot_1/work": () => (fails ? { code: 500, error: "Busy." } : WORK) });
  fails = true;
  await page.pass(4_500);
  assert.match(words(side(page)), /Busy\./);
  fails = false;
  await page.pass(4_500);
  assert.match(words(side(page)), /Put the parts together/);
});

test("what is open stays open, and a question waits for its answer, while the work goes on", async () => {
  const now = structuredClone(WORK);
  const page = await open("work", { "GET /api/bots/bot_1/work": () => structuredClone(now) });
  const details = () => card(page, "Put the parts together").querySelector("details");
  details().open = true;
  now.tasks[0].task.updated_at_ms += 60_000;
  await page.pass(4_500);
  assert.equal(details().open, true);
  const looks = () => page.asked.filter((one) => one.what.endsWith("/work")).length;
  for (const before = looks(); looks() === before; ) await page.pass(500);
  await page.pass(3_000);
  await press(page, "Cancel task", card(page, "Put the parts together"));
  now.tasks[0].task.updated_at_ms += 60_000;
  await page.pass(2_000);
  assert.ok(button(card(page, "Put the parts together"), "Cancel it?"), "the next look came, and did not take the question away");
  await page.pass(4_500);
  assert.ok(button(card(page, "Put the parts together"), "Cancel task"));
});

test("an answer to one question leaves what was written for another", async () => {
  const left = structuredClone(INBOX);
  const page = await open("inbox", { "GET /api/bots/inbox?bot=bot_1": () => structuredClone(left), "POST /api/bots/inbox/ask_start_task/answer": () => { left.items.splice(2, 1); return { ok: true }; } });
  const note = () => fieldOf(card(page, "About the decision"), "Your answer");
  note().value = "Keep it, because";
  await press(page, "Start it", card(page, "About the start task"));
  assert.doesNotMatch(words(side(page)), /About the start task/);
  assert.equal(note().value, "Keep it, because");
});

test("a schedule that is paused leaves what was written in the settings", async () => {
  const page = await open("settings", { "POST /api/bots/bot_1/schedules/sch_1": () => ({ ok: true }) });
  fieldOf(side(page), "Instructions").value = "Never touch the prices.";
  await press(page, "Pause", card(page, "Morning check"));
  assert.equal(posts(page, "/api/bots/bot_1/schedules/sch_1").length, 1);
  assert.equal(fieldOf(side(page), "Instructions").value, "Never touch the prices.");
});

test("settings are sent as the server knows them, with what the page has no field for", async () => {
  const page = await open("settings", { "POST /api/bots/bot_1": () => BOT });
  const forms = side(page).querySelectorAll("form");
  const send = async (name) => { forms.find((form) => form.querySelectorAll("label span").some((one) => words(one) === name)).requestSubmit(); await quiet(page); return posts(page, "/api/bots/bot_1").at(-1).body; };
  const { name, responsibility, instructions, success_criteria, verify_command, repos, model, policy, limits, cloud } = BOT;
  assert.deepEqual(await send("What it looks after"), { name, responsibility, instructions, success_criteria, verify_command, repos, model, policy, limits });
  const sent = (await send("Where its tasks run")).cloud;
  assert.equal(sent.orbd.engine, cloud.orbd.engine);
  assert.equal(sent.orbd.max_micro_usd_per_task, 2_000_000);
  assert.equal(sent.orbd.max_micro_usd_per_day, null);
  assert.equal(sent.delivery.health_expect, "ok");
  assert.equal(sent.delivery.stage_command, "bin/stage");
  assert.deepEqual(sent.notify, { ...cloud.notify, dashboard_url: null });
  assert.match(words(side(page)), /Saved\./);
});

test("your own commands can be chosen, because there is a place to write them", async () => {
  const page = await open("settings", { "POST /api/bots/bot_1": () => BOT });
  for (const [name, value] of [["Command that makes the preview", "bin/stage v2"], ["Command that publishes it", "bin/publish"], ["Command that goes back", "bin/back"]]) fieldOf(side(page), name).value = value;
  fieldOf(side(page), "Command that goes back").closest("form").requestSubmit();
  await quiet(page);
  const { delivery } = posts(page, "/api/bots/bot_1")[0].body.cloud;
  assert.deepEqual([delivery.stage_command, delivery.promote_command, delivery.rollback_command], ["bin/stage v2", "bin/publish", "bin/back"]);
});

// ---- the chat ---------------------------------------------------------------------------------------------------------

test("Enter pressed twice sends a message once", async () => {
  const answer = wait();
  const page = await open("work", { "POST /api/bots/bot_1/events": async () => { await answer.done; return { seq: 2 }; } });
  const form = page.$("bots-view").querySelector(".bots-composer");
  form.querySelector("textarea").value = "Look at the prices.";
  form.requestSubmit();
  form.requestSubmit();
  answer.go();
  await quiet(page);
  assert.equal(posts(page, "/api/bots/bot_1/events").length, 1);
});

test("a bot that cannot be paused says why, and goes on saying it", async () => {
  const page = await open("work", { "POST /api/bots/bot_1": () => ({ code: 409, error: "The bot is busy." }) });
  await press(page, "Pause", page.$("bots-view").querySelector(".bots-chat"));
  await page.pass(12_000);
  assert.match(words(page.$("bots-view").querySelector(".bots-chat")), /The bot is busy\./);
});

test("bots that cannot be reached are not called switched off", async () => {
  let fails = true;
  const page = await open("work", { "GET /api/bots/status": () => (fails ? { code: 503, error: "The database is locked." } : { enabled: true }) });
  assert.doesNotMatch(words(page.$("bots-view")), /Bots are off/);
  assert.match(words(page.$("bots-view")), /The database is locked\./);
  fails = false;
  await press(page, "Try again", page.$("bots-view"));
  assert.match(words(page.$("bots-view")), /Shop keeper/);
});

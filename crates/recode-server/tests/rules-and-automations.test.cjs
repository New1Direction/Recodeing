"use strict";

// "Permissions and hooks" and "Automations" decide what runs on the person's computer, and what is refused. So the page
// says what really happens, and what it saves is what it showed.
const test = require("node:test");
const assert = require("node:assert/strict");
const { dashboard, openPage } = require("./whole_page.cjs");

const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const button = (scope, name) => {
  const found = scope.querySelectorAll("button").find((one) => words(one) === name);
  assert.ok(found, `there is no "${name}" in "${words(scope).slice(0, 500)}"`);
  return found;
};
const REFUSE_RM = { id: "no-rm", label: "Refuse rm -rf", tool: "execute_command", action: "reject", command_glob: "*rm -rf*", message: "Not this one." };
const CHECK = { id: "check", label: "Check it before the end", event: "Stop", matcher: "", command: "cargo check || exit 2" };

/** The page with the tab open. What it saves is what the server answers with from then on. */
async function openTab(view, tab, answers) {
  const page = openPage({ answers });
  await page.settle();
  page.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  page.page.switchView(view);
  page.$(`orch-tab-${tab}`).click();
  for (let i = 0; i < 4; i += 1) await page.settle();
  page.panel = page.$(`orch-panel-${tab}`);
  return page;
}
async function openGate({ hooks = [], rules = [] } = {}) {
  const saved = [];
  const now = { hooks, rules };
  const page = await openTab("swarm", "hooks", {
    "GET /api/gate/config": () => ({ ok: true, ...now, settings_digest: "d1", presets: { hooks: [CHECK], rules: [REFUSE_RM] } }),
    "POST /api/gate/config": ({ body }) => {
      saved.push(body);
      Object.assign(now, { hooks: body.hooks, rules: body.rules });
      return { ok: true, ...now, settings_digest: "d2" };
    },
  });
  return { page, saved, panel: page.panel, press: async (name) => { button(page.panel, name).click(); await page.settle(); } };
}
const listed = (page, id) => page.$(id).querySelectorAll("li").map(words);

test("permissions and hooks are said to hold, and from when on", async () => {
  const { panel } = await openGate();
  assert.doesNotMatch(words(panel), /not enforced|not run or apply|rely on them/i, "they do hold: docs/REFERENCE.md#hooks");
  assert.match(words(panel), /hold in every chat that starts after/, "a chat that runs already began without them");
});

test("a permission and a hook are read as sentences", async () => {
  const { page } = await openGate({
    rules: [
      { tool: "execute_command", action: "allow", matches: { command: "cargo test*" } },
      { tool: "execute_command", action: "ask", matches: {} },
      { tool: "write_file", action: "reject", matches: { path: "migrations/**" }, context: "overdub", message: "Ask first." },
      { tool: "*", action: "delegate", to: "guard.sh", matches: {} },
    ],
    hooks: [{ event: "PostToolUse", matcher: "write_file|patch", command: "cargo fmt" }, { event: "Stop", command: "make check" }],
  });
  assert.deepEqual(listed(page, "gate-rules-list"), [
    "Allow cargo test* Remove",
    "Ask first every command Remove",
    "Refuse write_file with path migrations/** For helpers only. The agent is told: Ask first. Remove",
    "Ask a program every tool guard.sh decides. Remove",
  ]);
  assert.deepEqual(listed(page, "gate-hooks-list"), ["After write_file|patch cargo fmt Remove", "Before the agent ends make check Remove"]);
  assert.equal(words(page.$("gate-rules-count")), "4");
});

test("the ready-made ones are the server's own, and are offered until they are in the list", async () => {
  const { page, saved, press } = await openGate();
  await press("Check it before the end");
  await press("Refuse rm -rf");
  assert.deepEqual(saved.at(-1).hooks, [{ event: "Stop", command: "cargo check || exit 2" }], "a hook that only fails says no to nothing: it has to end with 2");
  assert.deepEqual(saved.at(-1).rules, [{ tool: "execute_command", action: "reject", matches: { command: "*rm -rf*" }, message: "Not this one." }]);
  assert.equal(page.$("gate-hook-presets").children.length + page.$("gate-rule-presets").children.length, 0);
  assert.match(words(page.$("gate-config-feedback")), /^Saved\. .* next chat/);
});

test("nothing is allowed by an empty field", async () => {
  const { page, saved, press } = await openGate();
  const form = page.$("gate-rule-cmd").parentElement;
  button(form, "Add").click();
  await page.settle();
  assert.deepEqual(saved, [], "an empty field would have allowed every command");
  assert.match(words(page.$("gate-config-feedback")), /which command/);
  page.$("gate-rule-cmd").value = "*";
  button(form, "Add").click();
  await page.settle();
  assert.deepEqual(saved.at(-1).rules, [{ tool: "execute_command", action: "allow", matches: { command: "*" } }]);
  // A rule about another tool never fits when it names a command.
  page.$("gate-rule-tool").value = "write_file";
  page.$("gate-rule-cmd").value = "npm test";
  button(form, "Add").click();
  await page.settle();
  assert.equal(saved.length, 1);
  assert.match(words(page.$("gate-config-feedback")), /write_file/);
  await press("Remove");
  assert.deepEqual(saved.at(-1).rules, []);
});

async function openAutomations({ automations = [], runs = [], presets = [], running = [], answers = {} } = {}) {
  const asked = [];
  const page = await openTab("labs", "automations", {
    ...answers,
    "GET /api/automations": () => ({ automations, runs, presets, running }),
    "POST /api/automations": ({ body }) => (asked.push(body), { ok: true, automation: { id: "a1", ...body } }),
    "POST /api/automations/runs/r1/read": () => ({ ok: true }),
  });
  return { page, asked, panel: page.panel };
}

test("an automation is a command, since that is all it runs", async () => {
  const { page, asked, panel } = await openAutomations();
  assert.equal(page.$("auto-prompt-input"), null, "words for an agent were stored and never given to one");
  button(panel, "Add").click();
  await page.settle();
  assert.deepEqual(asked, []);
  assert.match(words(page.$("automations-feedback")), /command/);
  page.$("auto-cmd-input").value = "npm test";
  page.$("auto-interval-select").value = "60";
  button(panel, "Add").click();
  await page.settle();
  assert.deepEqual(asked, [{ name: "npm test", command: "npm test", interval_minutes: 60 }], "without a name it is called what it runs");
  assert.equal(page.$("auto-cmd-input").value, "");
});

test("the automations say when they run, and what came with the project waits", async () => {
  const { page } = await openAutomations({
    automations: [
      { id: "a", name: "Tests", command: "npm test", interval_minutes: 360, approved: true },
      { id: "b", name: "Theirs", command: "./deploy.sh", interval_minutes: 1440, approved: false },
      { id: "c", name: "Old", prompt: "Look for bugs", interval_minutes: 0 },
      { id: "d", name: "Often", command: "date", interval_minutes: 90, approved: true },
    ],
  });
  const [tests, theirs, old, often] = listed(page, "automations-list");
  assert.equal(tests, "Tests, every 6 hours npm test Run now Delete");
  assert.match(theirs, /^Theirs, every day \.\/deploy\.sh .*came with the project.* until you have run it here once/);
  assert.match(old, /^Old, when you run it .*no command, so nothing is done/);
  assert.match(often, /^Often, every 90 minutes/);
  assert.equal(words(page.$("automations-count-badge")), "4");
});

test("a run that takes longer is shown as running until it is over", async () => {
  const [running, runs] = [[], []];
  const { page, panel } = await openAutomations({
    automations: [{ id: "a", name: "Tests", command: "npm test", interval_minutes: 0, approved: true }],
    runs, running,
    answers: { "POST /api/automations/a/run": () => (running.push("a"), { ok: true, running: true }) },
  });
  button(panel, "Run now").click();
  await page.settle();
  assert.equal(button(panel, "Running…").disabled, true);
  assert.match(words(page.$("automations-feedback")), /goes on/);
  running.pop();
  runs.push({ id: "r1", automation_id: "a", automation_name: "Tests", status: "ok", output: "9 passed", finished_at_ms: 1, unread: true });
  await page.pass(3500);
  await page.settle();
  assert.match(listed(page, "automations-runs-list")[0], /^Tests passed .*9 passed/);
  assert.equal(button(panel, "Run now").disabled, false);
  assert.equal(words(page.$("automations-feedback")), "Tests passed.");
  const asked = page.asked.length;
  await page.pass(9000);
  assert.equal(page.asked.length, asked, "nothing is asked again when nothing runs");
});

test("what came out goes into the message box, not into the chat as if the agent had said it", async () => {
  const { page, panel } = await openAutomations({
    runs: [{ id: "r1", automation_name: "Tests", status: "failed", summary: "Sandboxed command exited with status 1.", output: "1 of 9 tests failed", finished_at_ms: 1, unread: true }],
  });
  const before = page.of("ui").messages?.textContent ?? "";
  assert.match(listed(page, "automations-runs-list")[0], /^Tests failed .*1 of 9 tests failed/);
  assert.equal(words(page.$("automations-unread-badge")), "1 new");
  button(panel, "Send to chat").click();
  await page.settle();
  assert.match(page.of("ui").prompt.value, /Tests[\s\S]*1 of 9 tests failed/);
  assert.equal(page.of("ui").messages?.textContent ?? "", before, "the agent has not seen it, so it is not in the chat yet");
});

test("only what this folder does not have yet is offered", async () => {
  const instructions = [{ path: "AGENTS.md", description: "" }];
  const page = await openTab("swarm", "toolbox", { "GET /api/toolbox": () => ({ instructions, skills: [], tools: [] }) });
  const offered = () => page.panel.querySelectorAll("button").filter((one) => /^Write /.test(words(one)) && !one.hidden).map(words);
  assert.deepEqual(offered(), ["Write DESIGN.md"]);
  instructions.pop();
  await page.page.loadToolbox();
  assert.deepEqual(offered(), ["Write AGENTS.md", "Write DESIGN.md"]);
});

test("a program that is not on this computer cannot be chosen for the helpers", async () => {
  const page = await openTab("swarm", "routing", {
    "GET /api/orchestrator/config": () => ({
      decider: { url: "http://127.0.0.1:8000/v1/systemone", reachable: false, threshold: 0.75 },
      verification: {}, cli_workers: [{ id: "claude", name: "Claude Code", installed: true }, { id: "codex", name: "Codex", installed: false }],
    }),
  });
  await page.page.loadOrchestratorConfig();
  const choices = page.$("cli-worker-select").querySelectorAll("option").map((one) => [words(one), Boolean(one.disabled)]);
  assert.deepEqual(choices, [["Recodeing", false], ["Claude Code", false], ["Codex, not on this computer", true]]);
  assert.equal(page.$("decider-url-input").value, "", "an address that nobody set and nobody answers at is an example, not a setting");
  assert.ok(page.panel.contains(page.$("role-badge-builder")), "the helpers are listed where they are set, not under every tab");
});

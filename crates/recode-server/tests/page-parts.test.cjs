"use strict";

// Parts of the page that nothing else covers: what the helpers do, alerts, dictation, the graph of files,
// the /ralph loop, the proof card in the Mac app and the small shell in the browser version.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { dashboardScript } = require("./page_script.cjs");

const script = dashboardScript();
const plain = (value) => JSON.parse(JSON.stringify(value));

/** The page's own function, by its name. */
function named(name) {
  const from = script.search(new RegExp(`^(?:async )?function ${name}\\(`, "m"));
  assert.notEqual(from, -1, `the page has no ${name}`);
  return script.slice(from, script.indexOf("\n}\n", from) + 3);
}

/** A page with these functions of its own, and `parts` for everything they reach for. */
function pageWith(names, parts) {
  const page = vm.createContext({ safe: (text) => String(text ?? ""), setTimeout, URL, ...parts });
  vm.runInContext(names.map(named).join("\n"), page);
  return page;
}

function feed() {
  const lines = [];
  const badge = () => ({ className: "", textContent: "", classList: { contains(name) { return this.of().includes(name); }, of: () => [] } });
  const ui = {};
  for (const role of ["investigator", "scout", "builder", "reviewer"]) {
    const one = badge();
    one.classList.of = () => one.className.split(" ");
    ui[`role-badge-${role}`] = one;
  }
  const page = pageWith(["setRoleStatus", "observeOrchestrationEvent"], { ui, pushLiveFeed: (text) => lines.push(text) });
  return { ui, lines, see: (event) => page.observeOrchestrationEvent(event) };
}

test("a helper that starts is shown at work, in the words that the agent sends", () => {
  const { ui, lines, see } = feed();
  see({ type: "system", subtype: "tool_started", name: "delegate_edit" });
  assert.equal(ui["role-badge-builder"].textContent, "Editing");
  assert.deepEqual(lines, ["Builder active (delegate_edit)"]);
  see({ type: "system", subtype: "turn_finished", stop_reason: "end_turn" });
  assert.equal(ui["role-badge-builder"].textContent, "Standby");
  assert.equal(lines.at(-1), "Turn completed cleanly");
});

test("a turn that was stopped or failed is not called clean", () => {
  for (const end of [{ subtype: "turn_finished", stop_reason: "cancelled" }, { subtype: "turn_failed" }]) {
    const { ui, lines, see } = feed();
    see({ type: "system", subtype: "tool_started", name: "delegate_edit" });
    see({ type: "system", ...end });
    assert.equal(ui["role-badge-builder"].textContent, "Stopped");
    assert.ok(!lines.includes("Turn completed cleanly"));
  }
});

test("no helper is shown at work when its session is over", () => {
  for (const [end, shown] of [
    [{ type: "dashboard", subtype: "closed" }, "Stopped"],
    [{ type: "dashboard", subtype: "error", message: "the agent ended" }, "Stopped"],
    [{ type: "system", subtype: "idle" }, "Standby"],
  ]) {
    const { ui, see } = feed();
    see({ type: "system", subtype: "tool_started", name: "delegate_investigation" });
    see(end);
    assert.equal(ui["role-badge-investigator"].textContent, shown, end.subtype);
    assert.equal(ui["role-badge-scout"].textContent, shown, end.subtype);
  }
});

test("the reviewer is at work for the check of a helper's change only", () => {
  const { ui, lines, see } = feed();
  see({ type: "system", subtype: "tool_started", name: "execute_command", input: { command: "ls" } });
  assert.equal(ui["role-badge-reviewer"].textContent, "");
  assert.deepEqual(lines, []);

  const result = (verification) => {
    const content = JSON.stringify({ verification: { command: "make test", attempts: 2, escalated: false, model_used: "m", ...verification } });
    see({ type: "user", message: { content: [{ type: "tool_result", tool_use_id: "c", content }] } });
    return [ui["role-badge-reviewer"].textContent, lines.at(-1)];
  };
  assert.deepEqual(result({ passed: true }), ["Verified", "Post-condition passed: make test"]);
  assert.deepEqual(result({ passed: false }), ["Check failed", "Post-condition failed: make test"]);
});

test("an alert of the desktop is made only when alerts are on and allowed", () => {
  const seen = (isOn, permission) => {
    const made = [];
    class Notification { constructor(title, more) { made.push([title, more.body]); } }
    Notification.permission = permission;
    const page = pageWith(["notifyUser"], { showMagicToast() {}, desktopNotifyEnabled: isOn, Notification, window: { Notification } });
    page.notifyUser("Thread done", "Look");
    return plain(made);
  };
  assert.deepEqual(seen(true, "granted"), [["Thread done", "Look"]]);
  assert.deepEqual(seen(false, "granted"), []);
  assert.deepEqual(seen(true, "denied"), []);
});

test("dictation keeps what was typed and puts the spoken words after it", () => {
  const from = script.indexOf("let dictation = null;");
  const source = script.slice(from, script.indexOf("\n});\n", from) + 5);
  const heard = {};
  let press;
  class SpeechRecognition { addEventListener(name, run) { heard[name] = run; } start() {} stop() { heard.end(); } }
  const button = { classList: { toggle() {} }, setAttribute() {}, addEventListener: (_, run) => { press = run; } };
  const ui = { "composer-mic-btn": button, prompt: { value: "Fix this:  ", focus() {} } };
  const page = { ui, window: { SpeechRecognition }, navigator: {}, syncPromptRows() {}, syncComposerReadyState() {}, showMagicToast() {} };
  vm.runInContext(source, vm.createContext(page));
  press();
  const words = (text, isFinal) => Object.assign([{ transcript: text }], { isFinal });
  heard.result({ results: [words("the login ", true), words("pa", false)] });
  assert.equal(ui.prompt.value, "Fix this: the login pa");
  heard.result({ results: [words("the login ", true), words("page", true)] });
  assert.equal(ui.prompt.value, "Fix this: the login page");
});

test("the graph of files keeps a match, its neighbours and the lines between them", () => {
  const node = (id) => ({ id, path: `src/${id}.js` });
  const edge = (from, to) => ({ from, to });
  const codeGraphData = { nodes: ["login", "user", "store", "far"].map(node), edges: [edge("login", "user"), edge("user", "store"), edge("store", "far")] };
  const shown = (value) => plain(pageWith(["filteredGraph"], { codeGraphData, ui: { "files-graph-filter": { value } } }).filteredGraph());
  const found = shown("LOGIN");
  assert.deepEqual(found.nodes.map((one) => one.id), ["login", "user"]);
  assert.deepEqual(found.edges, [edge("login", "user")]);
  assert.equal(shown("").nodes.length, 4);
});

/** What a /ralph loop does when a turn ends with `reply` in round `iter` of 3. */
async function afterRound(iter, reply) {
  const sent = [];
  const told = [];
  const ralphState = { active: true, goal: "green tests", iter, max: 3, lastAssistantText: reply };
  const page = pageWith(["renderRalphUi", "ralphIterationPrompt", "stopRalphLoop", "maybeAdvanceRalphLoop"], {
    ralphState, ui: {}, ended: false, finishing: false, RALPH_DONE_MARKER: "RALPH_DONE", showMagicToast() {},
    entry: (_, title) => told.push(title),
    submitPromptText: async (text) => { sent.push(text); return true; },
  });
  await page.maybeAdvanceRalphLoop();
  return { sent, told, active: ralphState.active };
}

test("a /ralph loop goes on until the agent says it is done or the limit is reached", async () => {
  const next = await afterRound(1, "two tests fail");
  assert.equal(next.active, true);
  assert.match(next.sent[0], /iteration 2 of 3[^]*green tests/);
  assert.deepEqual(await afterRound(2, "All pass.\nRALPH_DONE"), { sent: [], told: ["Ralph loop complete"], active: false });
  assert.deepEqual(await afterRound(3, "one test fails"), { sent: [], told: ["Ralph loop stopped"], active: false });
});

test("the Mac app gets a proof card as a picture with its name", async () => {
  const posted = [];
  const window = { webkit: { messageHandlers: { recodeWindow: { postMessage: (message) => posted.push(message) } } } };
  const answer = { ok: true, arrayBuffer: async () => new Uint8Array([137, 80, 78, 71]).buffer };
  const page = vm.createContext({ window, document: { addEventListener() {} }, btoa, Uint8Array, fetch: async () => answer });
  vm.runInContext(fs.readFileSync(path.join(__dirname, "../ui/walkaway-proof.js"), "utf8"), page);
  const { copyProofCardPng } = page.RecodeWalkAwayProof;
  await copyProofCardPng("r1", {}, false);
  await copyProofCardPng("r1", {}, true);
  const picture = { base64: "iVBORw==", filename: "recode-proof-r1.png" };
  assert.deepEqual(plain(posted), [{ action: "copyProofCardPng", ...picture }, { action: "saveProofCardPng", ...picture }]);
});

test("the small shell of the browser version reads and writes the project's files", async () => {
  const files = { "a.txt": "one\ntwo" };
  const store = {
    ws_list_files: () => JSON.stringify(Object.keys(files)),
    ws_read_file: (name) => JSON.stringify(name in files ? { ok: true, content: files[name] } : { ok: false }),
    ws_write_file: (name, text) => { files[name] = text; },
  };
  const page = vm.createContext({ performance, setTimeout, URL, window: { location: { href: "http://127.0.0.1/", search: "" } } });
  vm.runInContext(fs.readFileSync(path.join(__dirname, "../ui/browser_linux.js"), "utf8"), page);
  const shell = page.RecodeBrowserLinux;
  assert.equal((await shell.start("quick", false, store)).status, "running");
  assert.equal((await shell.exec("cat a.txt", store)).stdout.trim(), "one\ntwo");
  await shell.exec("echo three > b.txt", store);
  assert.equal(files["b.txt"].trim(), "three");
  const unknown = await shell.exec("cargo test && echo done", store);
  assert.deepEqual([unknown.ok, unknown.exit_code, unknown.stdout], [false, 127, ""]);
});

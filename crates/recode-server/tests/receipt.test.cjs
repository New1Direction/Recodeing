"use strict";
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { WorkReceipt } = require("../ui/receipt.js");
const { dashboardScript } = require("./page_script.cjs");

const user = (text, delivery = "line_up") => ({
  type: "user",
  delivery,
  message: { content: [{ type: "text", text }] },
});
const proposed = (id, name) => ({
  type: "assistant",
  message: { content: [{ type: "tool_use", id, name }] },
});
const result = (id, is_error) => ({
  type: "user",
  message: { content: [{ type: "tool_result", tool_use_id: id, is_error }] },
});

test("receipt distinguishes a tool's reported result from a verified change", () => {
  const receipt = new WorkReceipt();
  receipt.observe(user("Fix this"));
  receipt.observe(proposed("call1", "edit_file"));
  receipt.observe({
    type: "system",
    subtype: "tool_started",
    tool_use_id: "call1",
    name: "edit_file",
    input: { path: "src/a.rs" },
  });
  receipt.observe(result("call1", false));
  const finished = receipt.observe({
    type: "system",
    subtype: "turn_finished",
    stop_reason: "end_turn",
  });
  assert.equal(finished.status, "ended");
  assert.deepEqual(
    [...finished.tools.values()],
    [{ name: "edit_file", status: "reported_success", paths: ["src/a.rs"] }],
  );
});

test("denied and failed tool calls are not shown as successful", () => {
  const receipt = new WorkReceipt();
  receipt.observe(user("Change files"));
  receipt.observe(proposed("call1", "patch_files"));
  receipt.observe({
    type: "system",
    subtype: "gate",
    tool_use_id: "call1",
    tool_name: "patch_files",
    verdict: "blocked",
  });
  receipt.observe(result("call1", true));
  let finished = receipt.observe({
    type: "system",
    subtype: "turn_finished",
    stop_reason: "end_turn",
  });
  assert.equal([...finished.tools.values()][0].status, "blocked");
  receipt.observe({
    type: "system",
    subtype: "turn_failed",
    error_code: "outcome_unknown",
  });
  finished = receipt.observe({
    type: "system",
    subtype: "turn_finished",
    stop_reason: "end_turn",
  });
  assert.equal(finished.status, "failed");
  assert.equal(finished.reason, "outcome_unknown");
});

test("missing IDs, interrupted turns and new turns remain distinct", () => {
  const receipt = new WorkReceipt();
  receipt.observe(user("First"));
  receipt.observe(result(null, false));
  let finished = receipt.observe({ type: "dashboard", subtype: "error" });
  assert.equal(finished.status, "unknown");
  assert.equal(finished.incomplete, true);
  receipt.observe(user("Second"));
  receipt.observe(user("A steering message", "punch_in"));
  receipt.observe(proposed("call2", "read_file"));
  finished = receipt.observe({
    type: "system",
    subtype: "turn_finished",
    stop_reason: "cancelled",
  });
  assert.equal(finished.status, "cancelled");
  assert.deepEqual(
    [...finished.tools.values()].map((item) => item.name),
    ["read_file"],
  );
});

test("no tool evidence is not evidence that no files or checks changed", () => {
  const receipt = new WorkReceipt();
  receipt.observe(user("Task"));
  const finished = receipt.observe({ type: "system", subtype: "idle" });
  assert.equal(finished.status, "unknown");
  assert.equal(finished.tools.size, 0);
});

test("a closed session leaves an unfinished turn unknown", () => {
  const receipt = new WorkReceipt();
  receipt.observe(user("Task"));
  receipt.observe(proposed("call1", "edit_file"));
  const finished = receipt.observe({ type: "dashboard", subtype: "closed" });
  assert.equal(finished.status, "unknown");
  assert.equal([...finished.tools.values()][0].status, "proposed");
});

test("a patch's files come from its edits", () => {
  const receipt = new WorkReceipt();
  receipt.observe(user("Fix both"));
  receipt.observe(proposed("call1", "patch"));
  receipt.observe({
    type: "system",
    subtype: "tool_started",
    tool_use_id: "call1",
    name: "patch",
    input: {
      dry_run: false,
      edits: [
        { path: "app.py", old_text: "a - b", new_text: "a + b" },
        { path: "lib/util.py", old_text: "x", new_text: "y" },
      ],
    },
  });
  receipt.observe(result("call1", false));
  const finished = receipt.observe({
    type: "system",
    subtype: "turn_finished",
    stop_reason: "end_turn",
  });
  assert.deepEqual(receipt.summarizeVerification(finished).filesModified, [
    "app.py",
    "lib/util.py",
  ]);
});

test("a patch that only previews counts no file as edited", () => {
  for (const [input, text] of [
    [{ dry_run: true, edits: [{ path: "app.py", old_text: "a", new_text: "b" }] }, "Review ID: x"],
    [
      { edits: [{ path: "app.py", old_text: "a", new_text: "b" }] },
      "No file contents were written.\nReview ID: x\nDiff bytes 0..10 of 10.",
    ],
  ]) {
    const receipt = new WorkReceipt();
    receipt.observe(user("Fix it"));
    receipt.observe(proposed("call1", "patch"));
    receipt.observe({ type: "system", subtype: "tool_started", tool_use_id: "call1", name: "patch", input });
    receipt.observe({
      type: "user",
      message: {
        content: [{ type: "tool_result", tool_use_id: "call1", is_error: false, content: [{ type: "text", text }] }],
      },
    });
    const finished = receipt.observe({ type: "system", subtype: "turn_finished", stop_reason: "end_turn" });
    assert.deepEqual(receipt.summarizeVerification(finished).filesModified, []);
  }
});

test("E2E runners and formal proof tools count as verification checks", () => {
  for (const command of ["npx playwright test", "npx cypress run", "maestro test flow.yaml", "rattle check src/budget.rattle"]) {
    const receipt = new WorkReceipt();
    receipt.observe(user("Verify change"));
    receipt.observe(proposed("call1", "execute_command"));
    receipt.observe({
      type: "system",
      subtype: "tool_started",
      tool_use_id: "call1",
      name: "execute_command",
      input: { command },
    });
    receipt.observe(result("call1", false));
    const finished = receipt.observe({ type: "system", subtype: "turn_finished", stop_reason: "end_turn" });
    const summary = receipt.summarizeVerification(finished);
    assert.equal(summary.checksPassed, 1, command);
    assert.equal(summary.rlGrade, "verified_pass", command);
  }
});

// ---- After a turn that wrote a web page, the person is offered the page itself ---------------
// Found by a first-run test: "make me a one-page website" ended with screenshots in the chat and
// no way to open the page.

const ROOT = "/Users/someone/RecodeingApps/welcome";

/** One finished turn in which each `[tool, path, ok]` ran, and how the turn stopped. */
function turn(receipt, calls, stop_reason = "end_turn") {
  receipt.observe(user("Make me a website"));
  calls.forEach(([name, pathName, ok = true], i) => {
    const id = `call${i}`;
    receipt.observe(proposed(id, name));
    receipt.observe({ type: "system", subtype: "tool_started", tool_use_id: id, name, input: { path: pathName } });
    receipt.observe(result(id, !ok));
  });
  return receipt.observe({ type: "system", subtype: "turn_finished", stop_reason });
}

test("a turn that wrote the project's page offers that page", () => {
  const receipt = new WorkReceipt();
  const done = turn(receipt, [["write_file", "styles.css"], ["write_file", "index.html"]]);
  assert.equal(receipt.previewTarget(done, ROOT), "/app-preview/");
});

test("the page offered is the one written, wherever in the project it is and however it was named", () => {
  const cases = [
    ["./index.html", "/app-preview/"],
    [`${ROOT}/index.html`, "/app-preview/"],
    ["site/about us.html", "/app-preview/site/about%20us.html"],
    [`${ROOT}/docs/guide.htm`, "/app-preview/docs/guide.htm"],
  ];
  for (const [written, expected] of cases) {
    const receipt = new WorkReceipt();
    assert.equal(receipt.previewTarget(turn(receipt, [["edit_file", written]]), ROOT), expected, written);
  }
});

test("a turn that only restyled the page offers the page shown last, and none if there was none", () => {
  const receipt = new WorkReceipt();
  assert.equal(receipt.previewTarget(turn(receipt, [["edit_file", "styles.css"]]), ROOT), null);
  assert.equal(receipt.previewTarget(turn(receipt, [["write_file", "menu.html"]]), ROOT), "/app-preview/menu.html");
  assert.equal(receipt.previewTarget(turn(receipt, [["edit_file", "styles.css"]]), ROOT), "/app-preview/menu.html");
  assert.equal(receipt.previewTarget(turn(receipt, [["edit_file", "app.js"]]), ROOT), "/app-preview/menu.html");
  // A turn that touched no page file offers nothing, even with a page shown earlier.
  assert.equal(receipt.previewTarget(turn(receipt, [["edit_file", "README.md"]]), ROOT), null);
});

test("nothing is offered for a page that was not written, or that is not the project's", () => {
  const nothing = [
    [["write_file", "index.html", false]], // the write reported an error
    [["delete_file", "index.html"]], // a deleted page cannot be shown
    [["write_file", "/etc/hosts.html"]], // outside the project
    [["write_file", "../other/index.html"]], // climbs out of the project
    [["write_file", ".recode/captures/report.html"]], // the agent's own folder, not the person's page
  ];
  for (const calls of nothing) {
    const receipt = new WorkReceipt();
    assert.equal(receipt.previewTarget(turn(receipt, calls), ROOT), null, JSON.stringify(calls));
  }
  // A turn that was stopped or failed is not offered as a result.
  const receipt = new WorkReceipt();
  const stopped = turn(receipt, [["write_file", "index.html"]], "cancelled");
  assert.notEqual(stopped.status, "ended");
  assert.equal(receipt.previewTarget(stopped, ROOT), null);
});

// ---- The button itself (ui/app-creator.js) ----------------------------------------------------

function loadPreviewOffer() {
  const fs = require("node:fs");
  const path = require("node:path");
  const vm = require("node:vm");
  const listeners = {};
  const offer = {
    hidden: true,
    dataset: {},
    addEventListener: (type, fn) => {
      listeners[type] = (listeners[type] || []).concat(fn);
    },
  };
  const sandbox = {
    sessionStorage: { getItem: () => "" },
    window: { addEventListener() {} },
    document: {
      readyState: "complete",
      querySelector: () => null,
      getElementById: (id) => (id === "receipt-preview" ? offer : null),
      addEventListener() {},
    },
  };
  sandbox.globalThis = sandbox;
  vm.runInNewContext(fs.readFileSync(path.join(__dirname, "../ui/app-creator.js"), "utf8"), sandbox);
  return { offer, listeners, creator: sandbox.RecodeAppCreator };
}

test("the Open preview button shows only when there is a page, and opens that page beside the chat", () => {
  const { offer, listeners, creator } = loadPreviewOffer();
  creator.offerPreview(null);
  assert.equal(offer.hidden, true);

  creator.offerPreview("/app-preview/");
  assert.equal(offer.hidden, false);
  creator.offerPreview("/app-preview/menu.html");
  assert.equal(listeners.click.length, 1, "the click is bound once, however often a turn is shown");

  const opened = [];
  creator.openPreview = (url) => opened.push(url);
  const event = { prevented: 0, stopped: 0, preventDefault() { this.prevented += 1; }, stopPropagation() { this.stopped += 1; } };
  listeners.click[0](event);
  assert.deepEqual(opened, ["/app-preview/menu.html"]);
  // The button sits in the bar's <summary>: its click must not also fold the details open.
  assert.equal(event.prevented, 1);
  assert.equal(event.stopped, 1);

  creator.offerPreview(null);
  assert.equal(offer.hidden, true);
});

test("the latest-turn bar has the button, and shows it only for the turn on screen, where a server serves the page", () => {
  const fs = require("node:fs");
  const path = require("node:path");
  const html = fs.readFileSync(path.join(__dirname, "../ui/index.html"), "utf8");
  const bar = html.slice(html.indexOf('<summary class="receipt-heading">'), html.indexOf('<div class="receipt-body">'));
  assert.match(bar, /<button type="button" class="button primary btn-xs" id="receipt-preview" hidden>\s*Open preview\s*<\/button>/);
  const dash = dashboardScript();
  const start = dash.indexOf("function renderReceipt(");
  const body = dash.slice(start, dash.indexOf("\nfunction ", start + 1));
  // The web version with no Recodeing program behind it has nothing at /app-preview/.
  assert.match(body, /const page = prior \|\| standaloneBrowserOs \? null : receiptTracker\.previewTarget\(receipt, root\);/);
  assert.match(body, /RecodeAppCreator\?\.offerPreview\?\.\(page\);/);
});

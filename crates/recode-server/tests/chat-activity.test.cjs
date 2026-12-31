"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const activity = require("../ui/chat-activity.js");
const { dashboardScript } = require("./page_script.cjs");

test("a command reads as one plain line, shortened, with the whole command kept", () => {
  const command = `cd ../Recodeing && grep -rn "max_requests" crates | head -12\necho done\n${"x".repeat(200)}`;
  const step = activity.describeStep("execute_command", { command }, "running");
  assert.equal(step.verb, "Running");
  assert.equal(step.mono, true);
  assert.equal(step.phase, "running");
  assert.ok(!step.target.includes("\n"));
  assert.ok(step.target.length <= activity.MAX_TARGET_CHARS + 1);
  assert.ok(step.target.startsWith('cd ../Recodeing && grep -rn "max_requests"'));
  assert.equal(step.detail, command);
  assert.equal(activity.describeStep("execute_command", { command }, "done").verb, "Ran");
});

test("each kind of tool gets its own verb, including Claude Code's names", () => {
  const cases = [
    ["read_file", { path: "crates/recode-server/ui/dashboard.js" }, "Read", "crates/recode-server/ui/dashboard.js"],
    ["read_file", { path: "crates/recode-server/ui/some/deeply/nested/folder/dashboard.js" }, "Read", "…/folder/dashboard.js"],
    ["Read", { file_path: "/Users/me/app/src/main.rs" }, "Read", "…/src/main.rs"],
    ["edit_file", { path: "README.md" }, "Edited", "README.md"],
    ["patch_files", { edits: [{ path: "a.rs" }, { path: "b.rs" }, { path: "c.rs" }] }, "Edited", "a.rs and 2 more"],
    ["patch", { dry_run: false, edits: [{ path: "a.rs" }] }, "Edited", "a.rs"],
    ["delete_file", { path: "old.rs" }, "Deleted", "old.rs"],
    ["move_file", { from: "a.rs", to: "b.rs" }, "Moved", "a.rs"],
    ["vm_exec", { command: "wget -q https://example.com" }, "Ran in a sandbox", "wget -q https://example.com"],
    ["search_code", { pattern: "followAll" }, "Searched for", "followAll"],
    ["Grep", { pattern: "TODO" }, "Searched for", "TODO"],
    ["fetch_page", { url: "https://api.github.com/users/x?page=2" }, "Fetched", "api.github.com"],
    ["search_web", { query: "rust axum websockets" }, "Searched the web for", "rust axum websockets"],
    ["ask_choice", { question: "Which branch?" }, "Asked you", "Which branch?"],
    ["delegate_investigations", { tasks: [{}, {}, {}] }, "Asked helpers", "3 tasks"],
    ["browser_take_screenshot", {}, "Browser take screenshot", ""],
  ];
  for (const [name, input, verb, target] of cases) {
    const step = activity.describeStep(name, input, "done");
    assert.equal(step.verb, verb, name);
    assert.equal(step.target, target, name);
  }
});

test("a failed step says so; a queued one counts as running", () => {
  assert.equal(activity.describeStep("read_file", { path: "x" }, "error").phase, "error");
  assert.equal(activity.describeStep("read_file", { path: "x" }, "queued").phase, "running");
  assert.equal(activity.describeStep("read_file", { path: "x" }, "queued").verb, "Reading");
});

test("control and direction characters never reach a step's line", () => {
  const step = activity.describeStep("execute_command", { command: "ls\u202e\u0007 -la" }, "done");
  assert.equal(step.target, "ls -la");
});

test("while a turn works, the group says what is happening now", () => {
  const steps = [
    { kind: "thinking", phase: "done", verb: "Thought", target: "", mono: false },
    { kind: "tool", phase: "running", verb: "Running", target: "pwd", mono: true },
  ];
  assert.deepEqual(activity.summarize(steps, false), {
    live: true,
    verb: "Running",
    target: "pwd",
    mono: true,
    meta: "1 step",
    failed: "",
  });
  const between = [{ kind: "tool", phase: "done", verb: "Ran", target: "pwd", mono: true }];
  assert.equal(activity.summarize(between, false).verb, "Thinking");
});

test("once settled, the group is one quiet row that keeps failures visible", () => {
  const steps = [
    { kind: "tool", phase: "error", verb: "Ran in a sandbox", target: "python3 -", mono: true },
    { kind: "tool", phase: "done", verb: "Ran in a sandbox", target: "wget", mono: true },
    { kind: "thinking", phase: "done", verb: "Thought", target: "", mono: false },
  ];
  assert.deepEqual(activity.summarize(steps, true), {
    live: false,
    verb: "View activity",
    target: "",
    mono: false,
    meta: "2 steps",
    failed: "1 failed",
  });
  const thoughtOnly = [{ kind: "thinking", phase: "done", verb: "Thought", target: "", mono: false }];
  assert.equal(activity.summarize(thoughtOnly, true).verb, "View thinking");
});

test("two runs of the same tool never share a row", () => {
  const first = { type: "system", subtype: "tool_started", tool_use_id: "call_1", name: "vm_exec" };
  const second = { type: "system", subtype: "tool_started", tool_use_id: "call_2", name: "vm_exec" };
  assert.equal(activity.stepKey(first), "call_1");
  assert.notEqual(activity.stepKey(first), activity.stepKey(second));
  assert.equal(activity.stepKey({ call_id: "c" }), "c");
  assert.equal(activity.stepKey({ name: "vm_exec" }), null);
});

test("a thought's line is its heading, or else its first sentence", () => {
  assert.equal(activity.thoughtHeadline("**Fetching the GitHub profile**\n\nI need the user's repos."), "Fetching the GitHub profile");
  assert.equal(activity.thoughtHeadline("I'll check the repo first. Then the docs."), "I'll check the repo first.");
  assert.equal(activity.thoughtHeadline("\n\n  Looking at main.rs\nmore"), "Looking at main.rs");
  const long = activity.thoughtHeadline("word ".repeat(40));
  assert.ok(long.endsWith("…") && long.length <= activity.MAX_TARGET_CHARS + 1);
  assert.equal(activity.thoughtHeadline(""), "");
  assert.equal(activity.thoughtHeadline(null), "");
});

test("a notice is one plain line; only an error one counts as failed", () => {
  assert.deepEqual(activity.describeNote("Retrying after a rate limit.\nWaited 2s.", "info"), {
    verb: "Retrying after a rate limit.",
    target: "",
    detail: "Retrying after a rate limit.\nWaited 2s.",
    mono: false,
    phase: "done",
  });
  assert.equal(activity.describeNote("Handoff failed", "error").phase, "error");
});

test("a step still running when its turn ended says it has no result, never done", () => {
  const step = activity.describeStep("execute_command", { command: "make" }, "unknown");
  assert.equal(step.phase, "unknown");
  assert.equal(step.verb, "Ran");
  const steps = [{ kind: "tool", phase: "unknown", verb: "Ran", target: "make", mono: true }];
  assert.equal(activity.summarize(steps, false).verb, "Thinking");
  assert.equal(activity.summarize(steps, true).failed, "1 with no result");
});

// ---- the reply's inline Markdown ---------------------------------------------------------------

/** dashboard.js's appendInlineMarkdown and renderMarkdown, run against a small fake document. */
function inlineMarkdown() {
  const fs = require("node:fs");
  const path = require("node:path");
  const source = dashboardScript();
  const start = source.indexOf("function inlineCopy(");
  const end = source.indexOf("function renderTableRow(", start);
  const blockEnd = end > -1 ? end : source.indexOf("\nfunction ", source.indexOf("function renderMarkdown(") + 25);
  const element = (tag) => ({
    tagName: tag.toUpperCase(),
    attrs: {},
    dataset: {},
    children: [],
    append(...nodes) {
      this.children.push(...nodes);
    },
    setAttribute(k, v) {
      this.attrs[k] = String(v);
    },
    addEventListener(type, fn) {
      this._listeners = this._listeners || {};
      (this._listeners[type] = this._listeners[type] || []).push(fn);
    },
    click() {
      for (const fn of this._listeners?.click || []) fn();
    },
    set textContent(value) {
      this.children = [{ text: String(value), textContent: String(value) }];
    },
    get textContent() {
      return this.children.map((child) => child.textContent || "").join("");
    },
  });
  const document = {
    createElement: element,
    createTextNode: (text) => ({ text, textContent: text }),
    createDocumentFragment: () => element("fragment"),
  };
  const build = new Function(
    "document",
    "openEditorFile",
    "switchView",
    "showMagicToast",
    "displayText",
    `${source.slice(start, blockEnd)}; return { appendInlineMarkdown, renderMarkdown };`,
  );
  const opened = [];
  const exports = build(
    document,
    (filePath, force, line) => opened.push({ path: filePath, force, line }),
    () => {},
    () => {},
    (s) => s,
  );
  return { append: exports.appendInlineMarkdown, render: exports.renderMarkdown, element, opened };
}

test("a link's text keeps its bold instead of showing the asterisks", () => {
  const { append, element } = inlineMarkdown();
  const line = element("p");
  append(line, "[**New1Direction**](https://github.com/New1Direction) builds tools");
  const [link, copy, rest] = line.children;
  assert.equal(link.tagName, "A");
  assert.equal(link.children[0].tagName, "STRONG");
  assert.equal(link.textContent, "New1Direction");
  assert.equal(copy.tagName, "INPUT");
  assert.equal(copy.type, "button");
  assert.equal(rest.textContent, " builds tools");
});

test("a file path inside a link is code, not a second button inside the link, and line refs jump to line", () => {
  const { append, element, opened } = inlineMarkdown();
  const line = element("p");
  append(line, "[`crates/app/src/main.rs`](https://example.com/main.rs)");
  assert.equal(line.children[0].children[0].tagName, "CODE");
  const outside = element("p");
  append(outside, "`crates/app/src/main.rs:42` and `cargo test`");
  assert.equal(outside.children[0].tagName, "BUTTON");
  assert.equal(outside.children.filter((c) => c.tagName === "INPUT").length, 0);
  outside.children[0].click();
  assert.deepEqual(opened, [{ path: "crates/app/src/main.rs", force: true, line: 42 }]);
  const anchorRef = element("p");
  append(anchorRef, "`README.md#L18-L24`");
  assert.equal(anchorRef.children[0].tagName, "BUTTON");
  anchorRef.children[0].click();
  assert.deepEqual(opened[1], { path: "README.md", force: true, line: 18 });
});

test("inline hex/base58 addresses get copy buttons without splitting paths or leaking text", () => {
  const { append, element } = inlineMarkdown();
  const line = element("p");
  const eth = "0x1234567890abcdef1234567890abcdef12345678";
  append(line, `Send to ${eth} now`);
  const inputs = line.children.filter((c) => c.tagName === "INPUT");
  assert.equal(inputs.length, 1);
  assert.equal(inputs[0].attrs["aria-label"], "Copy address");
  assert.equal(line.textContent, `Send to ${eth} now`);

  const pathLine = element("p");
  pathLine.textContent = "";
  append(pathLine, `Check /api/${eth}/status`);
  assert.equal(pathLine.children.filter((c) => c.tagName === "INPUT").length, 0);
});

test("fenced code blocks include a Copy input control without polluting textContent", () => {
  const { render } = inlineMarkdown();
  const frag = render("```sh\necho hi\n```");
  const wrapper = frag.children[0];
  assert.equal(wrapper.children[0].tagName, "INPUT");
  assert.equal(wrapper.children[0].value, "Copy");
  assert.equal(wrapper.children[1].tagName, "PRE");
  assert.equal(frag.textContent, "echo hi");
});

// ---- unplugged mode's meter line ---------------------------------------------------------------

/** dashboard.js's showNotice and clearTimelineEntries, run against fake page parts. */
function meterLinePage() {
  const fs = require("node:fs");
  const path = require("node:path");
  const source = dashboardScript();
  const fn = (name) => {
    const start = source.indexOf(`\nfunction ${name}(`);
    assert.ok(start > -1, `dashboard.js has ${name}`);
    return source.slice(start, source.indexOf("\n}\n", start) + 2);
  };
  const prefix = source.match(/^const METER_PREFIX = .*$/m)[0];
  const ui = {
    "unplugged-meter": { hidden: true, textContent: "" },
    "empty-state": { hidden: true },
    timeline: { querySelectorAll: () => [] },
  };
  const build = new Function(
    "ui",
    "window",
    "streaming",
    "toolRowMap",
    "swarmChatCardMap",
    "resetStreaming",
    "entry",
    "chatActivity",
    `let entries = 0, trimmed = false, timelineFollowing = true, activeThreadTitle = "";
     let openActivity = null, currentView = "session";
     ${prefix}
     ${fn("showNotice")}
     ${fn("clearTimelineEntries")}
     ${fn("hideUnpluggedMeter")}
     return { showNotice, clearTimelineEntries };`,
  );
  const page = build(
    ui,
    { cancelAnimationFrame() {} },
    {},
    new Map(),
    new Map(),
    () => {},
    () => ({}),
    { writeStep() {}, describeNote: () => ({}) },
  );
  return { ...page, meter: ui["unplugged-meter"] };
}

test("the meter line above the composer leaves with the conversation it came from", () => {
  const page = meterLinePage();
  page.showNotice("info", "[meter] step 3 · context 10.0k of 200.0k · 4s");
  assert.equal(page.meter.hidden, false);
  assert.equal(page.meter.textContent, "meter · step 3 · context 10.0k of 200.0k · 4s");
  // A new, resumed, forked or other workspace's conversation starts by clearing the timeline.
  page.clearTimelineEntries();
  assert.equal(page.meter.hidden, true);
  assert.equal(page.meter.textContent, "");
});

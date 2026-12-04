"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const activity = require("../ui/chat-activity.js");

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

/** dashboard.js's appendInlineMarkdown, run against a small fake document. */
function inlineMarkdown() {
  const fs = require("node:fs");
  const path = require("node:path");
  const source = fs.readFileSync(path.join(__dirname, "../ui/dashboard.js"), "utf8");
  const start = source.indexOf("function appendInlineMarkdown(");
  const end = source.indexOf("function renderMarkdown(", start);
  const element = (tag) => ({
    tagName: tag.toUpperCase(),
    children: [],
    append(...nodes) {
      this.children.push(...nodes);
    },
    addEventListener() {},
    set textContent(value) {
      this.children = [{ text: String(value), textContent: String(value) }];
    },
    get textContent() {
      return this.children.map((child) => child.textContent).join("");
    },
  });
  const document = {
    createElement: element,
    createTextNode: (text) => ({ text, textContent: text }),
  };
  const build = new Function("document", "openEditorFile", "switchView", `${source.slice(start, end)}; return appendInlineMarkdown;`);
  return { append: build(document, () => {}, () => {}), element };
}

test("a link's text keeps its bold instead of showing the asterisks", () => {
  const { append, element } = inlineMarkdown();
  const line = element("p");
  append(line, "[**New1Direction**](https://github.com/New1Direction) builds tools");
  const [link, rest] = line.children;
  assert.equal(link.tagName, "A");
  assert.equal(link.children[0].tagName, "STRONG");
  assert.equal(link.textContent, "New1Direction");
  assert.equal(rest.textContent, " builds tools");
});

test("a file path inside a link is code, not a second button inside the link", () => {
  const { append, element } = inlineMarkdown();
  const line = element("p");
  append(line, "[`crates/app/src/main.rs`](https://example.com/main.rs)");
  assert.equal(line.children[0].children[0].tagName, "CODE");
  const outside = element("p");
  append(outside, "`crates/app/src/main.rs`");
  assert.equal(outside.children[0].tagName, "BUTTON");
});

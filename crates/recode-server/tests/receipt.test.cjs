"use strict";
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { WorkReceipt } = require("../ui/receipt.js");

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

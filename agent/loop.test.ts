import { expect, test } from "bun:test";
import { TOOLS, validateToolCall } from "./loop.ts";

const call = (name: string, args: unknown) => ({ id: "c", type: "function", function: { name, arguments: typeof args === "string" ? args : JSON.stringify(args) } });

test("workspace, runner, and thread/knowledge tools", () => {
  expect(TOOLS.map((t) => t.name).sort()).toEqual(["delegate_job", "edit_file", "execute_command", "find_related_changes", "get_decision_history", "list_files", "list_runners", "load_skill", "propose_improvement", "read_file", "read_thread", "register_service", "search_threads", "service_status"]);
});

test("tool calls are validated against the schemas", () => {
  expect(validateToolCall(call("read_file", { path: "a" }))).toBeNull();
  expect(validateToolCall(call("list_files", {}))).toBeNull();
  expect(validateToolCall(call("delete_everything", {}))).toContain("tool not found");
  expect(validateToolCall(call("read_file", "{nope"))).toContain("not valid JSON");
  expect(validateToolCall(call("read_file", {}))).toContain("missing required argument: path");
  expect(validateToolCall(call("read_file", { path: 3 }))).toContain("must be a string");
  expect(validateToolCall(call("edit_file", { path: "a", old_str: "", new_str: "x", mode: 1 }))).toContain("unknown argument");
  expect(validateToolCall(call("execute_command", { command: "ls", timeout_secs: "5" }))).toContain("must be a number");
  expect(validateToolCall(call("read_file", ["a"]))).toContain("JSON object");
  expect(validateToolCall(call("delegate_job", { operation: "swift_test", args: { filter: "X" } }))).toBeNull();
  expect(validateToolCall(call("delegate_job", { operation: "swift_test", args: "x" }))).toContain("must be an object");
});

test("task procedures load on demand through both engines' shared tool schema", () => {
  expect(validateToolCall(call("load_skill", { name: "bug-fix" }))).toBeNull();
  expect(validateToolCall(call("load_skill", { name: "project:verify-app", resource: "features/README.md" }))).toBeNull();
  expect(validateToolCall(call("load_skill", { name: "bug-fix", resource: 3 }))).toContain("must be a string");
});

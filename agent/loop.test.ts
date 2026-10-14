import { expect, test } from "bun:test";
import { TOOLS, validateToolCall } from "./loop.ts";

const call = (name: string, args: unknown) => ({ id: "c", type: "function", function: { name, arguments: typeof args === "string" ? args : JSON.stringify(args) } });

test("exactly the four tools", () => {
  expect(TOOLS.map((t) => t.name).sort()).toEqual(["edit_file", "execute_command", "list_files", "read_file"]);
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
});

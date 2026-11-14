import { expect, test } from "bun:test";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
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

test("model errors and uncertain HTTP failures exit without resending", async () => {
  for (const status of [200, 502]) {
    const dir = mkdtempSync(`${tmpdir()}/loop-no-retry-`);
    const socket = `${dir}/api.sock`;
    let modelCalls = 0;
    const server = Bun.serve({ unix: socket, fetch(req) {
      if (new URL(req.url).pathname === "/v1/state") {
        return Response.json({state:"Running", model:"scripted", turn:0, messages:[{role:"user",content:"test"}]});
      }
      modelCalls++;
      return Response.json({error:"upstream outcome unknown"}, {status});
    }});
    const child = Bun.spawn([process.execPath, new URL("./loop.ts", import.meta.url).pathname], {
      env: {PATH:process.env.PATH, ORBD_AGENTD_SOCK:socket, ORBD_RUN:"probe"}, stdout:"ignore", stderr:"ignore",
    });
    const timer = setTimeout(() => child.kill(), 3500);
    try {
      const code = await child.exited;
      expect(modelCalls).toBe(1);
      expect(code).toBe(status === 200 ? 0 : 1);
    } finally {
      clearTimeout(timer);
      child.kill();
      server.stop(true);
      rmSync(dir, {recursive:true,force:true});
    }
  }
}, 10000);

test("task procedures load on demand through both engines' shared tool schema", () => {
  expect(validateToolCall(call("load_skill", { name: "bug-fix" }))).toBeNull();
  expect(validateToolCall(call("load_skill", { name: "project:verify-app", resource: "features/README.md" }))).toBeNull();
  expect(validateToolCall(call("load_skill", { name: "bug-fix", resource: 3 }))).toContain("must be a string");
});

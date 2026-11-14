// Security and semantics of the sandbox tool executor (run via `cargo test`).
import { afterAll, beforeAll, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { runAgentTool } from "./agent_tools.ts";

let root: string, outside: string, staging: string;
const tool = (name: string, args: unknown, extra: object = {}) =>
  runAgentTool({ op: "tool", root, name, args, timeout_secs: 5, ...extra }, staging);

beforeAll(() => {
  const base = mkdtempSync(join(tmpdir(), "orbd-tools-"));
  root = join(base, "ws");
  outside = join(base, "outside");
  staging = join(base, "staging");
  for (const d of [root, outside, staging, join(root, "src")]) mkdirSync(d, { recursive: true });
  writeFileSync(join(outside, "secret.txt"), "host secret");
  writeFileSync(join(root, "src/a.ts"), "export const x = 1;\nexport const y = 1;\n");
  symlinkSync(join(outside, "secret.txt"), join(root, "leak.txt"));
  symlinkSync(outside, join(root, "outdir"));
  symlinkSync("src/a.ts", join(root, "inner-link.ts"));
});
afterAll(() => rmSync(join(root, ".."), { recursive: true, force: true }));

test("rejects traversal, absolute paths and escaping symlinks", async () => {
  for (const p of ["../outside/secret.txt", "/etc/passwd", "src/../../outside/secret.txt", "leak.txt", "outdir/secret.txt", "a\0b"]) {
    const r = await tool("read_file", { path: p });
    expect(r.is_error).toBe(true);
    expect(r.output).not.toContain("host secret");
  }
  const ok = await tool("read_file", { path: "inner-link.ts" });
  expect(ok.is_error).toBe(false);
});

test("edits require a unique match and never write through symlinks or into .git", async () => {
  expect((await tool("edit_file", { path: "src/a.ts", old_str: "= 1;", new_str: "= 2;" })).output).toContain("matches 2 times");
  expect((await tool("edit_file", { path: "src/a.ts", old_str: "nope", new_str: "x" })).output).toContain("not found");
  expect((await tool("edit_file", { path: "src/a.ts", old_str: "", new_str: "x" })).output).toContain("already exists");
  expect((await tool("edit_file", { path: "src/a.ts", old_str: "x", new_str: "x" })).output).toContain("invalid input");
  const ok = await tool("edit_file", { path: "src/a.ts", old_str: "const y = 1", new_str: "const y = 2" });
  expect(ok.is_error).toBe(false);
  expect(readFileSync(join(root, "src/a.ts"), "utf8")).toBe("export const x = 1;\nexport const y = 2;\n");
  const intent = JSON.parse(readFileSync(join(staging, "intent.json"), "utf8"));
  expect(intent.path).toBe("src/a.ts");
  expect(intent.pre_sha256).not.toBe(intent.post_sha256);
  const created = await tool("edit_file", { path: "test/new.test.ts", old_str: "", new_str: "hello" });
  expect(created.is_error).toBe(false);
  expect(readFileSync(join(root, "test/new.test.ts"), "utf8")).toBe("hello");
  expect((await tool("edit_file", { path: "leak.txt", old_str: "host", new_str: "pwned" })).is_error).toBe(true);
  expect(readFileSync(join(outside, "secret.txt"), "utf8")).toBe("host secret");
  expect((await tool("edit_file", { path: "outdir/new.txt", old_str: "", new_str: "x" })).is_error).toBe(true);
  expect(existsSync(join(outside, "new.txt"))).toBe(false);
  expect((await tool("edit_file", { path: ".git/hooks/pre-commit", old_str: "", new_str: "x" })).is_error).toBe(true);
});

test("commands are bounded in time and output, with a scrubbed environment", async () => {
  process.env.ORBD_TEST_SECRET = "should-not-leak";
  const env = await tool("execute_command", { command: "env" });
  expect(env.output).not.toContain("should-not-leak");
  const t0 = Date.now();
  const slow = await tool("execute_command", { command: "sleep 30 & sleep 30; echo never", timeout_secs: 1 });
  expect(slow.is_error).toBe(true);
  expect(slow.output).toContain("timed out after 1s");
  expect(Date.now() - t0).toBeLessThan(5000);
  const big = await tool("execute_command", { command: "head -c 200000 /dev/zero | tr '\\0' a" });
  expect(big.output.length).toBeLessThan(40 * 1024);
  expect(big.output).toContain("bytes elided");
  const fail = await tool("execute_command", { command: "echo out; echo err >&2; exit 3" });
  expect(fail.is_error).toBe(false);
  expect(fail.data?.exit_code).toBe(3);
  expect(fail.output).toContain("exit_code: 3");
});

test("list_files marks directories and outside symlinks", async () => {
  const r = await tool("list_files", {});
  const items = JSON.parse(r.output.split("\n")[0]);
  expect(items).toContain("src/");
  expect(items).toContain("src/a.ts");
  expect(items).toContain("leak.txt -> (outside workspace)");
});

test("source export is deterministic, honors .gitignore, and round-trips", async () => {
  const { spawnSync } = await import("node:child_process");
  const repo = join(root, "..", "srcrepo");
  mkdirSync(join(repo, "Sources/M"), { recursive: true });
  writeFileSync(join(repo, "Package.swift"), "// swift-tools-version:5.9\n");
  writeFileSync(join(repo, "Sources/M/M.swift"), "public let x = 1\n");
  writeFileSync(join(repo, ".gitignore"), ".build/\n");
  mkdirSync(join(repo, ".build"), { recursive: true });
  writeFileSync(join(repo, ".build/junk"), "ignored");
  for (const a of [["init", "-q"], ["add", "-A"], ["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "x"]]) spawnSync("git", a, { cwd: repo });
  writeFileSync(join(repo, "Sources/M/New.swift"), "public let y = 2\n"); // untracked, not ignored
  const s1 = join(root, "..", "st1"), s2 = join(root, "..", "st2");
  mkdirSync(s1); mkdirSync(s2);
  const a = await runAgentTool({ op: "export_source", root: repo }, s1);
  const b = await runAgentTool({ op: "export_source", root: repo }, s2);
  expect(a.is_error).toBe(false);
  expect(a.data!.sha256).toBe(b.data!.sha256);
  expect((a.data!.identity as any).dirty).toBe(true);
  const listing = spawnSync("tar", ["-tf", join(s1, "source.tar")], { encoding: "utf8" }).stdout;
  expect(listing.split("\n").filter(Boolean)).toEqual([".gitignore", "Package.swift", "Sources/M/M.swift", "Sources/M/New.swift"]);
  const out = join(root, "..", "untar");
  mkdirSync(out);
  expect(spawnSync("tar", ["-xf", join(s1, "source.tar"), "-C", out]).status).toBe(0);
  expect(readFileSync(join(out, "Sources/M/New.swift"), "utf8")).toBe("public let y = 2\n");
});

for (const [label, body, status, survivors] of [
  ["vacuous", 'test("weak", () => { calculate(7); expect(true).toBe(true); });', "vacuous", ["weak"]],
  ["strong", 'test("strong", () => expect(calculate(7)).toBe(21));', "detected", []],
  ["mixed", 'test("strong", () => expect(calculate(7)).toBe(21)); test("weak", () => { calculate(7); expect(1).toBe(1); });', "vacuous", ["weak"]],
  ["async", 'test("async", async () => expect(await calculate(7)).toBe(21));', "detected", []],
] as const) {
  test(`undefined mutation: ${label}`, async () => {
    const base = join(root, label), stage = join(staging, label);
    mkdirSync(base); mkdirSync(stage);
    writeFileSync(join(base, "product.ts"), "export function calculate(x: number) { return x * 3; }");
    writeFileSync(join(base, "contract.test.ts"), `import {test, expect} from "bun:test"; import {calculate} from "./product.ts"; ${body}`);
    const r = await runAgentTool({ op: "audit_tests", root: base, files: ["contract.test.ts"], timeout_secs: 5 }, stage);
    expect(r.is_error).toBe(false);
    const result = (r.data!.results as any[])[0];
    expect(result.status).toBe(status);
    expect(result.functions_mutated).toBe(1);
    expect(result.survivors).toEqual(survivors);
    expect(r.data!.ok).toBe(status === "detected");
  });
}

test("undefined mutation reports baseline failures and unsupported languages honestly", async () => {
  const base = join(root, "broken-audit"), stage = join(staging, "broken-audit");
  mkdirSync(base); mkdirSync(stage);
  writeFileSync(join(base, "broken.test.ts"), 'import {test, expect} from "bun:test"; test("broken", () => expect(2).toBe(3));');
  const r = await runAgentTool({ op: "audit_tests", root: base, files: ["broken.test.ts", "test_api.py"], timeout_secs: 5 }, stage);
  expect((r.data!.results as any[]).map(r => r.status)).toEqual(["inconclusive", "unsupported"]);
  expect(r.data!.ok).toBe(false);
});

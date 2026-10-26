// Agent tool executor. Runs inside the orb sandbox as one fenced job.
//
// The host decides *whether* a tool may run (permissions, approvals, budgets);
// this file decides *how* it runs safely inside the workspace:
//   * every path is resolved inside the workspace root; absolute paths, `..`
//     escapes, NUL bytes and symlinks that leave the workspace are rejected;
//   * edits require a unique match and are written atomically (tmp + rename),
//     with an intent record (pre/post sha256) written to staging *first*, so a
//     crash mid-edit can be resolved by hashing the file afterwards;
//   * commands run in their own process group with a wall-clock timeout, CPU
//     and file-size limits, a scrubbed environment, and bounded output.
// Results are written to `<staging>/result.json`; the supervisor promotes them
// as artifacts only after a fenced commit.
import { spawn, spawnSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import {
  existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, realpathSync, renameSync, statSync, writeFileSync,
} from "node:fs";
import { dirname, isAbsolute, join, relative, resolve, sep } from "node:path";

const MAX_READ = 256 * 1024;
const MAX_STREAM = 32 * 1024;
const MAX_LIST = 2000;
const SKIP_DIRS = new Set([".git", "node_modules", "target", ".venv", "__pycache__"]);

export type ToolResult = { is_error: boolean; output: string; data?: Record<string, unknown> };

class ToolError extends Error {}

const sha256 = (b: Buffer | string) => createHash("sha256").update(b).digest("hex");

function inside(root: string, p: string): boolean {
  const rel = relative(root, p);
  return rel === "" || (!rel.startsWith("..") && !isAbsolute(rel));
}

/** Resolve a model-supplied path inside `root`, refusing every way out. */
export function resolveInside(root: string, p: unknown, opts: { write?: boolean; allowRoot?: boolean } = {}): string {
  if (typeof p !== "string") throw new ToolError("path must be a string");
  if (p.includes("\0")) throw new ToolError("path contains a NUL byte");
  if (isAbsolute(p)) throw new ToolError("absolute paths are not allowed; use a path relative to the workspace");
  const realRoot = realpathSync(root);
  const abs = resolve(realRoot, p === "" ? "." : p);
  if (!inside(realRoot, abs)) throw new ToolError(`path ${p} escapes the workspace`);
  const rel = relative(realRoot, abs);
  if (rel === "" && !opts.allowRoot) throw new ToolError("path must name a file, not the workspace root");
  if (opts.write && rel.split(sep)[0] === ".git") throw new ToolError(".git is not writable by tools");
  // Walk every existing component: a symlink anywhere must stay inside.
  let cur = realRoot;
  const parts = rel === "" ? [] : rel.split(sep);
  for (let i = 0; i < parts.length; i++) {
    cur = join(cur, parts[i]);
    let st;
    try {
      st = lstatSync(cur);
    } catch {
      break; // does not exist yet (creation)
    }
    if (st.isSymbolicLink()) {
      if (opts.write && i === parts.length - 1) throw new ToolError(`refusing to write through symlink ${p}`);
      let target: string;
      try {
        target = realpathSync(cur);
      } catch {
        throw new ToolError(`dangling symlink in ${p}`);
      }
      if (!inside(realRoot, target)) throw new ToolError(`symlink ${relative(realRoot, cur)} points outside the workspace`);
    }
  }
  return abs;
}

function listFiles(root: string, args: any): ToolResult {
  const base = resolveInside(root, args?.path ?? ".", { allowRoot: true });
  if (!statSync(base).isDirectory()) throw new ToolError(`${args.path} is not a directory`);
  const out: string[] = [];
  const realRoot = realpathSync(root);
  const walk = (dir: string) => {
    for (const name of readdirSync(dir).sort()) {
      if (out.length >= MAX_LIST) return;
      const full = join(dir, name);
      const st = lstatSync(full);
      const rel = relative(base, full);
      if (st.isDirectory()) {
        out.push(rel + "/");
        if (!SKIP_DIRS.has(name)) walk(full);
      } else if (st.isSymbolicLink()) {
        let ok = false;
        try { ok = inside(realRoot, realpathSync(full)); } catch {}
        out.push(rel + (ok ? "" : " -> (outside workspace)"));
      } else {
        out.push(rel);
      }
    }
  };
  walk(base);
  const truncated = out.length >= MAX_LIST;
  return { is_error: false, output: JSON.stringify(out) + (truncated ? `\n(truncated at ${MAX_LIST} entries)` : ""), data: { count: out.length } };
}

function readFile(root: string, args: any): ToolResult {
  const p = resolveInside(root, args?.path);
  if (!existsSync(p)) throw new ToolError(`file not found: ${args.path}`);
  if (statSync(p).isDirectory()) throw new ToolError(`${args.path} is a directory; use list_files`);
  const buf = readFileSync(p);
  const text = buf.subarray(0, MAX_READ).toString("utf8");
  return {
    is_error: false,
    output: buf.length > MAX_READ ? `${text}\n... (truncated: file is ${buf.length} bytes)` : text,
    data: { sha256: sha256(buf), bytes: buf.length },
  };
}

function gitDiffFor(root: string, rel: string, created: boolean): string {
  const args = created ? ["diff", "--no-index", "--", "/dev/null", rel] : ["diff", "--", rel];
  const r = spawnSync("git", args, { cwd: root, encoding: "utf8", maxBuffer: 4 * 1024 * 1024 });
  return (r.stdout ?? "").slice(0, 64 * 1024);
}

function editFile(root: string, args: any, staging: string): ToolResult {
  const { path, old_str, new_str } = args ?? {};
  if (typeof path !== "string" || path === "" || typeof old_str !== "string" || typeof new_str !== "string") {
    throw new ToolError("invalid input parameters: path, old_str and new_str must be strings");
  }
  if (old_str === new_str) throw new ToolError("invalid input parameters: old_str equals new_str");
  const p = resolveInside(root, path, { write: true });
  const rel = relative(realpathSync(root), p);
  let pre: Buffer | null = null;
  let next: string;
  if (existsSync(p)) {
    if (statSync(p).isDirectory()) throw new ToolError(`${path} is a directory`);
    if (old_str === "") throw new ToolError(`${path} already exists; old_str must be non-empty to edit it`);
    pre = readFileSync(p);
    const text = pre.toString("utf8");
    const count = text.split(old_str).length - 1;
    if (count === 0) throw new ToolError("old_str not found in file");
    if (count > 1) throw new ToolError(`old_str matches ${count} times; include more context so it matches exactly once`);
    next = text.replace(old_str, () => new_str);
  } else {
    if (old_str !== "") throw new ToolError(`file not found: ${path} (use an empty old_str to create it)`);
    next = new_str;
  }
  const preHash = pre ? sha256(pre) : null;
  const postHash = sha256(Buffer.from(next, "utf8"));
  // Intent first: if we die after this, the host can tell applied from not.
  writeFileSync(`${staging}/intent.json`, JSON.stringify({ path: rel, pre_sha256: preHash, post_sha256: postHash }));
  mkdirSync(dirname(p), { recursive: true });
  resolveInside(root, path, { write: true }); // re-check after mkdir
  const tmp = join(dirname(p), `.orbd-edit-${randomBytes(6).toString("hex")}`);
  writeFileSync(tmp, next);
  if (pre) {
    try { spawnSync("chmod", ["--reference", p, tmp]); } catch {}
  }
  renameSync(tmp, p);
  const diff = gitDiffFor(root, rel, pre === null);
  return {
    is_error: false,
    output: pre === null ? `OK (created ${rel})` : "OK",
    data: { path: rel, pre_sha256: preHash, post_sha256: postHash, created: pre === null, diff },
  };
}

function bounded(s: string): string {
  if (s.length <= MAX_STREAM) return s;
  const half = MAX_STREAM / 2;
  return `${s.slice(0, half)}\n... (${s.length - MAX_STREAM} bytes elided) ...\n${s.slice(-half)}`;
}

async function executeCommand(root: string, args: any, timeoutSecs: number, execEnv?: Record<string, string>): Promise<ToolResult> {
  const command = args?.command;
  if (typeof command !== "string" || command.trim() === "") throw new ToolError("command must be a non-empty string");
  const limit = Math.max(1, Math.min(Number(args?.timeout_secs ?? timeoutSecs) || timeoutSecs, timeoutSecs));
  // Hard limits the command cannot raise: CPU seconds and file size (1 GiB).
  const wrapped = `ulimit -t ${limit + 5} -f 2097152 2>/dev/null; ${command}`;
  const started = Date.now();
  // Read at execution time, not from the durable task payload. Wake rotates it.
  const proxyFile = process.env.ORBD_EGRESS_FILE;
  const proxyEnv = proxyFile && existsSync(proxyFile) ? JSON.parse(readFileSync(proxyFile, "utf8")) : {};
  const child = spawn("bash", ["-c", wrapped], {
    cwd: realpathSync(root),
    detached: true,
    stdio: ["ignore", "pipe", "pipe"],
    // execEnv (e.g. a scoped egress proxy) is injected by the host, never by the model.
    env: { PATH: process.env.PATH ?? "/usr/local/bin:/usr/bin:/bin", HOME: process.env.HOME ?? "/tmp", LANG: "C.UTF-8", CI: "1", TERM: "dumb", NO_COLOR: "1", ...(execEnv ?? {}), ...proxyEnv },
  });
  let out = "";
  let err = "";
  child.stdout.on("data", (d) => { if (out.length < 4 * MAX_STREAM) out += d; });
  child.stderr.on("data", (d) => { if (err.length < 4 * MAX_STREAM) err += d; });
  let timedOut = false;
  const timer = setTimeout(() => {
    timedOut = true;
    try { process.kill(-child.pid!, "SIGKILL"); } catch {}
  }, limit * 1000);
  const code: number = await new Promise((res) => child.on("close", (c, sig) => res(c ?? (sig ? 128 : 1))));
  clearTimeout(timer);
  try { process.kill(-child.pid!, "SIGKILL"); } catch {} // no stragglers
  const stdout = bounded(out);
  const stderr = bounded(err);
  const header = timedOut ? `timed out after ${limit}s (process group killed)` : `exit_code: ${code}`;
  return {
    is_error: timedOut,
    output: `${header}\n--- stdout ---\n${stdout}\n--- stderr ---\n${stderr}`,
    data: { exit_code: timedOut ? null : code, timed_out: timedOut, duration_ms: Date.now() - started, stdout_sha256: sha256(out), stderr_sha256: sha256(err) },
  };
}

/** Changes vs `base` (commits + worktree + untracked, honoring .gitignore), without touching the real index. */
function exportDiff(root: string, base: string, staging: string): ToolResult {
  const idx = join("/tmp", `orbd-idx-${randomBytes(6).toString("hex")}`);
  const env = { ...process.env, GIT_INDEX_FILE: idx };
  const run = (a: string[]) => spawnSync("git", a, { cwd: root, env, encoding: "buffer", maxBuffer: 64 * 1024 * 1024 });
  const r1 = run(["read-tree", "HEAD"]);
  const r2 = run(["add", "-A"]);
  const diff = run(["diff", "--cached", "--binary", base]);
  const names = run(["diff", "--cached", "--name-status", base]);
  if (r1.status !== 0 || r2.status !== 0 || diff.status !== 0) {
    throw new ToolError(`git failed: ${r1.stderr}${r2.stderr}${diff.stderr}`);
  }
  writeFileSync(`${staging}/final.diff`, diff.stdout);
  const files = names.stdout.toString("utf8").split("\n").filter(Boolean).map((l) => {
    const [status, ...rest] = l.split("\t");
    return { status, path: rest[rest.length - 1] };
  });
  writeFileSync(`${staging}/modified.json`, JSON.stringify(files));
  let remaining = 64 * 1024;
  const review_context = files.map(({ path, status }) => {
    if (status === "D") return { path, status };
    try {
      const bytes = readFileSync(resolveInside(root, path));
      if (bytes.includes(0)) return { path, omitted: "binary" };
      const text = bytes.subarray(0, Math.max(0, remaining)).toString("utf8");
      remaining -= Buffer.byteLength(text);
      return { path, text, truncated: bytes.length > Buffer.byteLength(text) };
    } catch { return { path, omitted: "unreadable or outside workspace" }; }
  });
  return { is_error: false, output: `${files.length} files changed`, data: { files, diff_sha256: sha256(diff.stdout), review_context } };
}

/** Bundle commits reachable from `rev` for a host-side push. */
function gitBundle(root: string, rev: string, staging: string): ToolResult {
  if (!/^[A-Za-z0-9._\/@^~-]+$/.test(rev)) throw new ToolError(`invalid revision ${rev}`);
  const sha = spawnSync("git", ["rev-parse", "--verify", `${rev}^{commit}`], { cwd: root, encoding: "utf8" });
  if (sha.status !== 0) throw new ToolError(`unknown revision ${rev}`);
  const commit = sha.stdout.trim();
  // Bundles need a named ref; use a private one the host fetches by name.
  const u = spawnSync("git", ["update-ref", "refs/orbd/push", commit], { cwd: root, encoding: "utf8" });
  if (u.status !== 0) throw new ToolError(`git update-ref failed: ${u.stderr}`);
  const b = spawnSync("git", ["bundle", "create", `${staging}/push.bundle`, "refs/orbd/push"], { cwd: root, encoding: "utf8" });
  if (b.status !== 0) throw new ToolError(`git bundle failed: ${b.stderr}`);
  const stat = spawnSync("git", ["show", "--stat", "--format=%H %s", commit], { cwd: root, encoding: "utf8" });
  return { is_error: false, output: commit, data: { commit, stat: (stat.stdout ?? "").slice(0, 4000) } };
}

/** Deterministic ustar of the working tree (tracked + untracked, honoring
 *  .gitignore): sorted, mtime 0, uid/gid 0, modes 644/755. Same tree, same
 *  bytes, same sha256. Symlinks and files outside the tree are skipped. */
function exportSource(root: string, staging: string, maxBytes: number): ToolResult {
  const ls = spawnSync("git", ["ls-files", "-co", "--exclude-standard", "-z"], { cwd: root, encoding: "buffer", maxBuffer: 64 * 1024 * 1024 });
  if (ls.status !== 0) throw new ToolError(`git ls-files failed: ${ls.stderr}`);
  const names = ls.stdout.toString("utf8").split("\0").filter(Boolean).sort();
  const blocks: Buffer[] = [];
  const skipped: string[] = [];
  let total = 0;
  const realRoot = realpathSync(root);
  const header = (name: string, size: number, mode: number) => {
    const h = Buffer.alloc(512, 0);
    let prefix = "";
    let base = name;
    if (Buffer.byteLength(name) > 100) {
      const cut = name.lastIndexOf("/", 155);
      if (cut <= 0 || Buffer.byteLength(name.slice(cut + 1)) > 100) throw new ToolError(`path too long for ustar: ${name}`);
      prefix = name.slice(0, cut);
      base = name.slice(cut + 1);
    }
    h.write(base, 0, 100, "utf8");
    h.write(mode.toString(8).padStart(7, "0") + "\0", 100, "ascii");
    h.write("0000000\0", 108, "ascii");
    h.write("0000000\0", 116, "ascii");
    h.write(size.toString(8).padStart(11, "0") + "\0", 124, "ascii");
    h.write("00000000000\0", 136, "ascii");
    h.write("        ", 148, "ascii");
    h.write("0", 156, "ascii");
    h.write("ustar\0", 257, "ascii");
    h.write("00", 263, "ascii");
    h.write(prefix, 345, 155, "utf8");
    let sum = 0;
    for (const b of h) sum += b;
    h.write(sum.toString(8).padStart(6, "0") + "\0 ", 148, "ascii");
    return h;
  };
  for (const name of names) {
    const abs = join(realRoot, name);
    let st;
    try { st = lstatSync(abs); } catch { continue; } // deleted but tracked
    if (!st.isFile()) { skipped.push(name); continue; }
    const data = readFileSync(abs);
    total += data.length;
    if (total > maxBytes) throw new ToolError(`source exceeds ${maxBytes} bytes`);
    blocks.push(header(name, data.length, st.mode & 0o111 ? 0o755 : 0o644), data, Buffer.alloc((512 - (data.length % 512)) % 512, 0));
  }
  blocks.push(Buffer.alloc(1024, 0));
  const tar = Buffer.concat(blocks);
  writeFileSync(`${staging}/source.tar`, tar);
  // Working-tree identity: HEAD, the tree of the exact exported content, dirtiness.
  const idx = join("/tmp", `orbd-idx-${randomBytes(6).toString("hex")}`);
  const env = { ...process.env, GIT_INDEX_FILE: idx };
  spawnSync("git", ["read-tree", "HEAD"], { cwd: root, env });
  spawnSync("git", ["add", "-A"], { cwd: root, env });
  const tree = spawnSync("git", ["write-tree"], { cwd: root, env, encoding: "utf8" }).stdout.trim();
  const head = spawnSync("git", ["rev-parse", "HEAD"], { cwd: root, encoding: "utf8" }).stdout.trim();
  const headTree = spawnSync("git", ["rev-parse", "HEAD^{tree}"], { cwd: root, encoding: "utf8" }).stdout.trim();
  const identity = { head, worktree_tree: tree, dirty: tree !== headTree, files: names.length - skipped.length, skipped };
  return { is_error: false, output: `${identity.files} files, ${tar.length} bytes`, data: { sha256: sha256(tar), size: tar.length, identity } };
}

function probeHash(root: string, path: string): ToolResult {
  const p = resolveInside(root, path);
  const h = existsSync(p) ? sha256(readFileSync(p)) : null;
  return { is_error: false, output: h ?? "absent", data: { sha256: h } };
}

/** Runtime mutation, not a grep for assertions. Compare individual Bun test
 * outcomes so a strong test cannot hide a neighboring vacuous test. */
async function auditTests(root: string, files: string[] | undefined, staging: string, timeout: number): Promise<ToolResult> {
  if (!files) {
    const listed = spawnSync("git", ["ls-files", "-co", "--exclude-standard", "-z"], { cwd: root, encoding: "utf8" });
    if (listed.status !== 0) throw new ToolError("cannot enumerate project tests");
    files = [...new Set(listed.stdout.split("\0").filter(p => /(?:\.(?:test|spec)\.[cm]?[jt]sx?$|(?:^|\/)(?:test[^/]*|[^/]*_test)\.(?:py|rs|go)$)/.test(p)))];
  }
  const results: Record<string, unknown>[] = [];
  const quote = (s: string) => `'${s.replaceAll("'", "'\\''")}'`;
  const passingCases = (xml: string) => [...xml.matchAll(/<testcase\b([^>]*?)(?:\/>|>([\s\S]*?)<\/testcase>)/g)]
    .filter(m => !/<(?:failure|error|skipped)\b/.test(m[2] ?? ""))
    .map(m => m[1].match(/\bname="([^"]*)"/)?.[1]).filter((s): s is string => !!s);
  for (const file of files) {
    if (!/\.(?:test|spec)\.[cm]?[jt]sx?$/.test(file)) {
      results.push({ file, status: "unsupported", reason: "runtime undefined mutation currently supports Bun JS/TS test files" });
      continue;
    }
    const path = resolveInside(root, file);
    if (!existsSync(path)) continue; // deleted tests are reviewed from the diff
    const prefix = join(staging, `audit-${results.length}`);
    const marker = `${prefix}.json`, preload = `${prefix}.ts`;
    // Test framework / runtime imports stay real: disabling test registration
    // would manufacture a green result. Only project product modules mutate.
    writeFileSync(preload, `import { mock } from "bun:test";
import { readFileSync, writeFileSync, realpathSync } from "node:fs";
import { dirname, relative, isAbsolute } from "node:path";
const file = ${JSON.stringify(path)}, root = ${JSON.stringify(realpathSync(root))};
let count = 0;
for (const item of new Bun.Transpiler({loader: file.endsWith("x") ? "tsx" : "ts"}).scanImports(readFileSync(file, "utf8"))) {
  if (item.kind !== "import-statement") continue;
  if (item.path.startsWith("bun:") || item.path.startsWith("node:")) continue;
  const resolved = realpathSync(Bun.resolveSync(item.path, dirname(file)));
  const rel = relative(root, resolved);
  if (rel === ".." || rel.startsWith("../") || isAbsolute(rel) || rel.split("/").includes("node_modules")) continue;
  const original = await import(resolved);
  const replacement = Object.fromEntries(Object.entries(original).map(([key, value]) => {
    if (typeof value !== "function") return [key, value];
    count++;
    return [key, function () { return undefined; }];
  }));
  mock.module(resolved, () => replacement);
}
writeFileSync(${JSON.stringify(marker)}, JSON.stringify({count}));
`);
    const command = (mutant: boolean) => `bun test ${quote(path)} ${mutant ? `--preload ${quote(preload)}` : ""} --reporter=junit --reporter-outfile ${quote(`${prefix}-${mutant}.xml`)}`;
    const baseline = await executeCommand(root, { command: command(false) }, timeout);
    if (baseline.is_error || baseline.data?.exit_code !== 0) {
      results.push({ file, status: "inconclusive", reason: "baseline did not pass", log: baseline.output });
      continue;
    }
    const mutant = await executeCommand(root, { command: command(true) }, timeout);
    if (!existsSync(marker) || !existsSync(`${prefix}-true.xml`) || mutant.is_error) {
      results.push({ file, status: "inconclusive", reason: "mutation or report did not finish", log: mutant.output });
      continue;
    }
    const { count } = JSON.parse(readFileSync(marker, "utf8"));
    if (!count) {
      results.push({ file, status: "unsupported", reason: "no directly imported project functions found" });
      continue;
    }
    const before = passingCases(readFileSync(`${prefix}-false.xml`, "utf8"));
    const after = passingCases(readFileSync(`${prefix}-true.xml`, "utf8"));
    const survivors = after.filter(name => before.includes(name));
    results.push({ file, status: survivors.length ? "vacuous" : before.length ? "detected" : "inconclusive", functions_mutated: count, survivors, log: mutant.output });
  }
  return { is_error: false, output: JSON.stringify(results), data: { results,
    ok: results.every(r => r.status !== "vacuous" && r.status !== "inconclusive") } };
}

export async function runAgentTool(spec: any, staging: string): Promise<ToolResult> {
  const root: string = spec.root;
  const timeout: number = spec.timeout_secs ?? 120;
  try {
    switch (spec.op ?? "tool") {
      case "probe_hash": return probeHash(root, spec.path);
      case "audit_tests": return await auditTests(root, spec.files, staging, timeout);
      case "export_diff": return exportDiff(root, spec.base, staging);
      case "git_bundle": return gitBundle(root, spec.rev, staging);
      case "export_source": return exportSource(root, staging, spec.max_bytes ?? 256 * 1024 * 1024);
      case "tool":
        switch (spec.name) {
          case "list_files": return listFiles(root, spec.args);
          case "read_file": return readFile(root, spec.args);
          case "edit_file": return editFile(root, spec.args, staging);
          case "execute_command": return await executeCommand(root, spec.args, timeout, spec.exec_env);
          default: return { is_error: true, output: `tool not found: ${spec.name}` };
        }
      default:
        return { is_error: true, output: `unknown op ${spec.op}` };
    }
  } catch (e) {
    if (e instanceof ToolError) return { is_error: true, output: e.message };
    return { is_error: true, output: `tool failed: ${(e as Error).message}` };
  }
}

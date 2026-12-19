/**
 * Recodeing Standalone Browser OS Runtime (`recode-wasm` + OPFS + Unkernel Linux + ZIP export).
 * Compiled to ../browser_os.js via scripts/build-ui.sh (`bun build`). Zero eval, strict CSP safe.
 */
import { handleBrowserStudioV19Api } from "./browser_studio_v19";

export interface BrowserOsStatus {
  readonly wasmLoaded: boolean;
  readonly wasmVersion: string;
  readonly opfsSupported: boolean;
  readonly standaloneActive: boolean;
  readonly workspaceFiles: readonly string[];
}

export interface ImportWorkspaceResult {
  readonly ok: boolean;
  readonly filesCount: number;
  readonly source: string;
  readonly error?: string;
}

export interface RecodeBrowserOsApi {
  ensureWasm(): Promise<any>;
  getStatus(): Promise<BrowserOsStatus>;
  isStandalone(): boolean;
  shouldBootStandalone(): Promise<boolean>;
  installStandaloneFetch(): Promise<void>;
  syncOpfsFromWasm(): Promise<void>;
  runWasmTool(tool: string, args?: Record<string, unknown>): Promise<any>;
  exportWorkspaceZip(): Promise<{ ok: boolean; filesCount: number; bytes: number }>;
  importLocalFolder(): Promise<ImportWorkspaceResult>;
  importGithubRepo(repoSpec: string): Promise<ImportWorkspaceResult>;
  importZipFile(file: File | Blob): Promise<ImportWorkspaceResult>;
}

declare global {
  var RecodeBrowserOS: RecodeBrowserOsApi | undefined;
}

let wasmModPromise: Promise<any> | null = null;
let wasmApi: any = null;
let standaloneInstalled = false;
let nativeFetch: typeof window.fetch | null = null;

function resolveAssetPath(rel: string): string {
  try {
    return new URL(rel, window.location.href).toString();
  } catch {
    return rel;
  }
}

export function isStandalone(): boolean {
  return standaloneInstalled;
}

export async function ensureWasm(): Promise<any> {
  if (wasmApi) return wasmApi;
  if (!wasmModPromise) {
    wasmModPromise = (async () => {
      const glueUrl = resolveAssetPath("./wasm/recode_wasm.js");
      const wasmUrl = resolveAssetPath("./wasm/recode_wasm_bg.wasm");
      const mod = await import(/* webpackIgnore: true */ glueUrl);
      if (typeof mod.default === "function") {
        await mod.default(wasmUrl);
      }
      wasmApi = mod;
      return mod;
    })().catch((err) => {
      wasmModPromise = null;
      throw err;
    });
  }
  return wasmModPromise;
}

async function writeOpfsFile(
  rootDir: FileSystemDirectoryHandle,
  relPath: string,
  content: string,
): Promise<void> {
  const parts = relPath.split("/").filter(Boolean);
  if (parts.length === 0) return;
  let cur = rootDir;
  for (let i = 0; i < parts.length - 1; i++) {
    cur = await cur.getDirectoryHandle(parts[i], { create: true });
  }
  const fh = await cur.getFileHandle(parts[parts.length - 1], { create: true });
  const writable = await fh.createWritable();
  await writable.write(content);
  await writable.close();
}

async function clearOpfsWorkspace(): Promise<void> {
  try {
    if (!navigator.storage?.getDirectory) return;
    const root = await navigator.storage.getDirectory();
    await (root as any).removeEntry("recode-workspace", { recursive: true });
  } catch {
    // Ignore missing OPFS folder.
  }
}

export async function syncOpfsFromWasm(): Promise<void> {
  try {
    if (!wasmApi || !navigator.storage?.getDirectory) return;
    const root = await navigator.storage.getDirectory();
    const dir = await root.getDirectoryHandle("recode-workspace", {
      create: true,
    });
    const files: string[] = JSON.parse(wasmApi.ws_list_files());
    for (const rel of files) {
      const read = JSON.parse(wasmApi.ws_read_file(rel));
      if (!read?.ok) continue;
      await writeOpfsFile(dir, rel, String(read.content || ""));
    }
  } catch {
    // OPFS is optional in restricted/private browser contexts.
  }
}

async function restoreOpfsDir(
  dir: FileSystemDirectoryHandle,
  prefix: string,
): Promise<void> {
  for await (const [name, handle] of (dir as any).entries()) {
    const rel = prefix ? `${prefix}/${name}` : name;
    if (handle?.kind === "file") {
      const f = await handle.getFile();
      const text = await f.text();
      wasmApi.ws_write_file(rel, text);
    } else if (handle?.kind === "directory") {
      await restoreOpfsDir(handle, rel);
    }
  }
}

async function restoreOpfsIntoWasm(): Promise<void> {
  try {
    if (!wasmApi || !navigator.storage?.getDirectory) return;
    const root = await navigator.storage.getDirectory();
    const dir = await root.getDirectoryHandle("recode-workspace", {
      create: true,
    });
    await restoreOpfsDir(dir, "");
  } catch {
    // Ignore empty or restricted OPFS.
  }
}

export async function getStatus(): Promise<BrowserOsStatus> {
  let loaded = false;
  let version = "unavailable";
  let files: string[] = [];
  try {
    const mod = await ensureWasm();
    loaded = true;
    version = mod.wasm_version();
    files = JSON.parse(mod.ws_list_files());
  } catch {
    loaded = false;
  }
  return {
    wasmLoaded: loaded,
    wasmVersion: version,
    opfsSupported: Boolean(navigator.storage?.getDirectory),
    standaloneActive: standaloneInstalled,
    workspaceFiles: files,
  };
}

export async function shouldBootStandalone(): Promise<boolean> {
  const params = new URLSearchParams(window.location.search);
  if (params.get("mode") === "web" || window.location.protocol === "file:") {
    return true;
  }
  try {
    const res = await fetch("/api/auth", { credentials: "same-origin" });
    if (!res.ok) return true;
    const ct = res.headers.get("content-type") || "";
    return !ct.includes("application/json");
  } catch {
    return true;
  }
}

function jsonResp(data: unknown, status = 200): Response {
  return new Response(JSON.stringify(data), {
    status,
    headers: { "content-type": "application/json; charset=utf-8" },
  });
}

function formatWasmChanges(raw: any) {
  const changed = Array.isArray(raw?.changed_files) ? raw.changed_files : [];
  return {
    is_git_repo: true,
    branch: "browser-opfs",
    files: changed.map((f: any) => ({
      path: String(f.path || ""),
      status: f.status === "added" ? "A" : f.status === "deleted" ? "D" : "M",
      added: Number(f.additions || 0),
      removed: Number(f.deletions || 0),
      untracked: f.status === "added",
      diff: String(f.diff || ""),
      hunks: Array.isArray(f.hunks) ? f.hunks : [],
    })),
    checkpoints: (Array.isArray(raw?.checkpoints) ? raw.checkpoints : []).map(
      (cp: any) => ({
        id: String(cp.id || ""),
        label: String(cp.label || "Checkpoint"),
        changed_count: Number(cp.files_count || 0),
      }),
    ),
  };
}

let wasmRlTimer: number | null = null;
let wasmRlRunning = false;
let wasmRlParams = { lr: 0.0025, gamma: 0.96, ent_coef: 0.02, num_envs: 32 };
let standalonePerm = "workspace";
let standaloneThreshold = 0.75;
let standaloneRetries = 2;
let standaloneMode = "smart";
let standaloneEffort = "medium";
let activeWorkspaceLabel = "OPFS Browser Box";

function scanWasmWorkspaceFiles(mod: any): Array<{ path: string; content: string }> {
  let paths: string[] = [];
  try {
    paths = JSON.parse(mod.ws_list_files());
  } catch {
    paths = [];
  }
  const out: Array<{ path: string; content: string }> = [];
  for (const rel of paths) {
    try {
      const read = JSON.parse(mod.ws_read_file(rel));
      if (read?.ok && typeof read.content === "string") {
        out.push({ path: rel, content: read.content });
      }
    } catch {
      // Ignore unreadable files.
    }
  }
  return out;
}

function buildWasmToolboxInventory(mod: any) {
  const files = scanWasmWorkspaceFiles(mod);
  const instructions: Array<any> = [];
  const skills: Array<any> = [];
  const tools: Array<any> = [];

  for (const f of files) {
    if (f.path === "AGENTS.md" || f.path === "CLAUDE.md" || f.path === ".recode/rules.md" || ((f.path.startsWith(".recode/rules/") || f.path.startsWith(".agents/rules/")) && f.path.endsWith(".md"))) {
      const globs: string[] = [];
      let desc = f.path === "AGENTS.md" ? "Primary workspace instructions" : "Project rule";
      const fm = f.content.match(/^---\n([\s\S]*?)\n---/);
      if (fm) {
        for (const line of fm[1].split("\n")) {
          const dm = line.match(/^description:\s*(.+)$/);
          if (dm) desc = dm[1].trim().replace(/^["']|["']$/g, "");
          const gm = line.match(/^\s*-\s*["']?([^"'\n]+)["']?/);
          if (gm) globs.push(gm[1].trim());
        }
      }
      instructions.push({
        path: f.path,
        kind: globs.length > 0 ? "scoped-rule" : f.path === "AGENTS.md" ? "project" : "rule",
        globs,
        description: desc,
        preview: f.content.replace(/^---[\s\S]*?---\n?/, "").trim().split("\n")[0] || "",
        active: true,
      });
    } else if ((f.path.startsWith(".agents/skills/") || f.path.startsWith(".claude/skills/") || f.path.startsWith(".recode/skills/")) && f.path.endsWith("/SKILL.md")) {
      const parts = f.path.split("/");
      skills.push({
        name: parts[2] || "skill",
        description: f.content.trim().split("\n")[0] || "Custom skill",
        path: f.path,
        source: parts[0].replace(".", ""),
      });
    } else if (f.path.startsWith(".recode/toolbox/")) {
      const file = f.path.split("/").pop() || f.path;
      let description = "Browser sandbox toolbox script";
      const descMatch = f.content.match(/"description"\s*:\s*"([^"]+)"/);
      if (descMatch) description = descMatch[1];
      tools.push({
        name: file.replace(/\.[^.]+$/, ""),
        file: f.path,
        description,
        parameters: {},
        executable: true,
      });
    }
  }
  return { ok: true, instructions, skills, tools };
}

const SKIP_IMPORT_DIRS = new Set([
  ".git",
  "node_modules",
  "target",
  "dist",
  "dist-web",
  ".next",
  ".venv",
  "__pycache__",
  "__MACOSX",
]);

function isLikelyTextBytes(bytes: Uint8Array): boolean {
  const sampleLen = Math.min(bytes.length, 4096);
  for (let i = 0; i < sampleLen; i++) {
    if (bytes[i] === 0) return false;
  }
  return true;
}

async function applyImportedWorkspace(
  filesMap: Record<string, string>,
  label: string,
): Promise<ImportWorkspaceResult> {
  const mod = await ensureWasm();
  const res = JSON.parse(mod.ws_replace_workspace(JSON.stringify(filesMap)));
  if (!res?.ok) {
    return {
      ok: false,
      filesCount: 0,
      source: label,
      error: res?.error || "Failed to load workspace into recode-wasm.",
    };
  }
  activeWorkspaceLabel = label;
  await clearOpfsWorkspace();
  await syncOpfsFromWasm();
  return {
    ok: true,
    filesCount: Number(res.files_count || Object.keys(filesMap).length),
    source: label,
  };
}

export async function importLocalFolder(): Promise<ImportWorkspaceResult> {
  const picker = (window as any).showDirectoryPicker;
  if (typeof picker !== "function") {
    return {
      ok: false,
      filesCount: 0,
      source: "folder",
      error: "File System Access API (showDirectoryPicker) is unavailable in this browser; use Import .zip or GitHub URL.",
    };
  }
  try {
    const dirHandle = await picker();
    const collected: Record<string, string> = {};
    let total = 0;
    const walk = async (dir: any, prefix: string): Promise<void> => {
      for await (const [name, handle] of dir.entries()) {
        if (total >= 200) break;
        if (handle.kind === "directory") {
          if (SKIP_IMPORT_DIRS.has(name)) continue;
          await walk(handle, prefix ? `${prefix}/${name}` : name);
        } else if (handle.kind === "file") {
          const f = await handle.getFile();
          if (f.size > 256 * 1024) continue;
          const buf = new Uint8Array(await f.arrayBuffer());
          if (!isLikelyTextBytes(buf)) continue;
          const rel = prefix ? `${prefix}/${name}` : name;
          collected[rel] = new TextDecoder("utf-8", { fatal: false }).decode(buf);
          total += 1;
        }
      }
    };
    await walk(dirHandle, "");
    return await applyImportedWorkspace(collected, `folder:${dirHandle.name || "local"}`);
  } catch (err) {
    return {
      ok: false,
      filesCount: 0,
      source: "folder",
      error: String(err || "Folder selection cancelled."),
    };
  }
}

export async function importGithubRepo(repoSpec: string): Promise<ImportWorkspaceResult> {
  const cleaned = String(repoSpec || "")
    .trim()
    .replace(/^https?:\/\/github\.com\//i, "")
    .replace(/\.git$/i, "")
    .replace(/\/+$/, "");
  const parts = cleaned.split("/").filter(Boolean);
  if (parts.length < 2) {
    return {
      ok: false,
      filesCount: 0,
      source: "github",
      error: "Enter owner/repo or a https://github.com/owner/repo URL.",
    };
  }
  const owner = parts[0];
  const repo = parts[1];
  const rawFetch = nativeFetch || window.fetch.bind(window);
  try {
    const metaRes = await rawFetch(`https://api.github.com/repos/${owner}/${repo}`);
    if (!metaRes.ok) {
      return {
        ok: false,
        filesCount: 0,
        source: `github:${owner}/${repo}`,
        error: `GitHub API returned ${metaRes.status} for ${owner}/${repo}.`,
      };
    }
    const meta = await metaRes.json();
    const branch = String(meta.default_branch || "main");
    const treeRes = await rawFetch(
      `https://api.github.com/repos/${owner}/${repo}/git/trees/${encodeURIComponent(branch)}?recursive=1`,
    );
    if (!treeRes.ok) {
      return {
        ok: false,
        filesCount: 0,
        source: `github:${owner}/${repo}`,
        error: `Could not read repository tree (${treeRes.status}).`,
      };
    }
    const treeJson = await treeRes.json();
    const blobs = (Array.isArray(treeJson.tree) ? treeJson.tree : [])
      .filter(
        (n: any) =>
          n?.type === "blob" &&
          typeof n.path === "string" &&
          Number(n.size || 0) <= 200 * 1024 &&
          !n.path.split("/").some((seg: string) => SKIP_IMPORT_DIRS.has(seg)),
      )
      .slice(0, 60);

    const collected: Record<string, string> = {};
    const dec = new TextDecoder("utf-8", { fatal: false });
    await Promise.all(
      blobs.map(async (node: any) => {
        try {
          const r = await rawFetch(
            `https://raw.githubusercontent.com/${owner}/${repo}/${encodeURIComponent(branch)}/${node.path}`,
          );
          if (!r.ok) return;
          const bytes = new Uint8Array(await r.arrayBuffer());
          if (!isLikelyTextBytes(bytes)) return;
          collected[node.path] = dec.decode(bytes);
        } catch {
          // Skip individual unreadable files.
        }
      }),
    );
    return await applyImportedWorkspace(collected, `github:${owner}/${repo}`);
  } catch (err) {
    return {
      ok: false,
      filesCount: 0,
      source: `github:${owner}/${repo}`,
      error: String(err || "GitHub import failed."),
    };
  }
}

async function parseZipEntries(buf: ArrayBuffer): Promise<Record<string, string>> {
  const bytes = new Uint8Array(buf);
  const view = new DataView(buf);
  const dec = new TextDecoder("utf-8", { fatal: false });
  const collected: Record<string, string> = {};
  let eocdOffset = -1;
  for (let i = Math.max(0, bytes.length - 65557); i <= bytes.length - 22; i++) {
    if (view.getUint32(i, true) === 0x06054b50) {
      eocdOffset = i;
    }
  }
  if (eocdOffset < 0) {
    throw new Error("Invalid ZIP archive (missing EOCD record).");
  }
  const cdOffset = view.getUint32(eocdOffset + 16, true);
  const totalEntries = view.getUint16(eocdOffset + 10, true);
  let ptr = cdOffset;
  let count = 0;

  for (let e = 0; e < totalEntries && ptr + 46 <= bytes.length && count < 200; e++) {
    if (view.getUint32(ptr, true) !== 0x02014b50) break;
    const method = view.getUint16(ptr + 10, true);
    const compSize = view.getUint32(ptr + 20, true);
    const uncompSize = view.getUint32(ptr + 24, true);
    const nameLen = view.getUint16(ptr + 28, true);
    const extraLen = view.getUint16(ptr + 30, true);
    const commentLen = view.getUint16(ptr + 32, true);
    const localHeaderOff = view.getUint32(ptr + 42, true);
    const name = dec.decode(bytes.subarray(ptr + 46, ptr + 46 + nameLen));
    ptr += 46 + nameLen + extraLen + commentLen;

    if (
      !name ||
      name.endsWith("/") ||
      uncompSize > 256 * 1024 ||
      name.split("/").some((seg) => SKIP_IMPORT_DIRS.has(seg))
    ) {
      continue;
    }
    if (localHeaderOff + 30 > bytes.length || view.getUint32(localHeaderOff, true) !== 0x04034b50) {
      continue;
    }
    const lhNameLen = view.getUint16(localHeaderOff + 26, true);
    const lhExtraLen = view.getUint16(localHeaderOff + 28, true);
    const dataStart = localHeaderOff + 30 + lhNameLen + lhExtraLen;
    const compSlice = bytes.subarray(dataStart, dataStart + compSize);

    let payload: Uint8Array | null = null;
    if (method === 0) {
      payload = compSlice;
    } else if (method === 8 && typeof (globalThis as any).DecompressionStream === "function") {
      try {
        const ds = new (globalThis as any).DecompressionStream("deflate-raw");
        const stream = new Blob([compSlice]).stream().pipeThrough(ds);
        payload = new Uint8Array(await new Response(stream).arrayBuffer());
      } catch {
        payload = null;
      }
    }
    if (!payload || !isLikelyTextBytes(payload)) continue;
    collected[name] = dec.decode(payload);
    count += 1;
  }
  return collected;
}

export async function importZipFile(file: File | Blob): Promise<ImportWorkspaceResult> {
  try {
    const buf = await file.arrayBuffer();
    const collected = await parseZipEntries(buf);
    const fileName = (file as File).name || "archive.zip";
    return await applyImportedWorkspace(collected, `zip:${fileName}`);
  } catch (err) {
    return {
      ok: false,
      filesCount: 0,
      source: "zip",
      error: String(err || "Could not read ZIP file."),
    };
  }
}

export async function installStandaloneFetch(): Promise<void> {
  if (standaloneInstalled) return;
  const mod = await ensureWasm();
  await restoreOpfsIntoWasm();
  nativeFetch = window.fetch.bind(window);
  standaloneInstalled = true;
  if (window.location.protocol !== "file:" && navigator.serviceWorker?.register) {
    navigator.serviceWorker.register("./sw.js").catch(() => {});
  }

  window.fetch = async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    const urlStr = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
    let pathname = urlStr;
    try { pathname = new URL(urlStr, window.location.href).pathname; } catch {}
    if (!pathname.startsWith("/api/") && !pathname.startsWith("/app-db/")) {
      return (nativeFetch as typeof window.fetch)(input, init);
    }

    const bodyText = typeof init?.body === "string" ? init.body : "";
    const parsedBody = bodyText ? (() => { try { return JSON.parse(bodyText); } catch { return {}; } })() : {};

    // Instant Sandbox -> Unkernel In-Tab Linux Box / wasm-sh
    const linux = (globalThis as any).RecodeBrowserLinux;
    if (pathname === "/api/sandbox" && linux) {
      return jsonResp(linux.getStatus());
    }
    if (pathname === "/api/sandbox/start" && linux) {
      const st = await linux.start(
        String(parsedBody.preset || "unkernel-alpine"),
        Boolean(parsedBody.network ?? parsedBody.allow_net),
        mod,
        {
          distroUrl: parsedBody.distro_url ? String(parsedBody.distro_url) : undefined,
          wispUrl: parsedBody.wisp_url ? String(parsedBody.wisp_url) : undefined,
        },
      );
      return jsonResp(st);
    }
    if (pathname === "/api/sandbox/exec" && linux) {
      const res = await linux.exec(String(parsedBody.command || ""), mod);
      return jsonResp(res);
    }
    if (pathname === "/api/sandbox/stop" && linux) {
      const st = await linux.stop();
      return jsonResp(st);
    }

    // Protein CARBS Pareto via recode-wasm
    if (pathname === "/api/protein/state") {
      return jsonResp(JSON.parse(mod.protein_state_json()));
    }
    if (pathname === "/api/protein/sweep") {
      const iters = Number(parsedBody.iterations || 8);
      return jsonResp(JSON.parse(mod.protein_sweep(iters)));
    }
    if (pathname === "/api/protein/observe") {
      const res = JSON.parse(
        mod.protein_observe(
          String(parsedBody.label || "Browser Run"),
          Number(parsedBody.score ?? 1),
          Number(parsedBody.cost_ms ?? 500),
          Number(parsedBody.confidence_threshold ?? standaloneThreshold),
          Number(parsedBody.verify_retries ?? standaloneRetries),
          Boolean(parsedBody.prefer_sandbox ?? true),
        ),
      );
      return jsonResp(res);
    }
    if (pathname === "/api/protein/reset") {
      return jsonResp(JSON.parse(mod.protein_reset()));
    }
    if (pathname === "/api/protein/apply") {
      const state = JSON.parse(mod.protein_state_json());
      const preset = String(parsedBody.preset || "balanced");
      const chosenId = parsedBody.trial_id ?? state.recommended?.[preset] ?? state.trials?.[0]?.id;
      const chosen = (state.trials || []).find((t: any) => t.id === chosenId) || state.trials?.[0];
      if (!chosen) {
        return jsonResp({ error: "no_trials", message: "Run a Protein sweep first." }, 400);
      }
      standaloneThreshold = chosen.params.confidence_threshold;
      standaloneRetries = chosen.params.verify_retries;
      return jsonResp({ applied: chosen, state });
    }

    // RL Studio via recode-wasm
    if (pathname === "/api/rl/status") {
      const st = JSON.parse(mod.rl_status_json());
      st.running = wasmRlRunning;
      return jsonResp(st);
    }
    if (pathname === "/api/rl/start") {
      if (parsedBody.env_id) mod.rl_select(String(parsedBody.env_id));
      wasmRlParams = {
        lr: Number(parsedBody.lr || 0.0025),
        gamma: Number(parsedBody.gamma || 0.96),
        ent_coef: Number(parsedBody.ent_coef || 0.02),
        num_envs: Number(parsedBody.num_envs || 32),
      };
      wasmRlRunning = true;
      if (wasmRlTimer === null) {
        wasmRlTimer = window.setInterval(() => {
          if (!wasmRlRunning) return;
          mod.rl_train_burst(wasmRlParams.lr, wasmRlParams.gamma, wasmRlParams.ent_coef, wasmRlParams.num_envs);
        }, 120);
      }
      mod.rl_train_burst(wasmRlParams.lr, wasmRlParams.gamma, wasmRlParams.ent_coef, wasmRlParams.num_envs);
      const st = JSON.parse(mod.rl_status_json());
      st.running = true;
      return jsonResp(st);
    }
    if (pathname === "/api/rl/control") {
      const act = String(parsedBody.action || "");
      if (act === "stop" || act === "pause") wasmRlRunning = false;
      if (act === "resume") wasmRlRunning = true;
      if (act === "reset") {
        wasmRlRunning = false;
        mod.rl_reset();
      }
      if (act === "select" && parsedBody.env_id) {
        wasmRlRunning = false;
        mod.rl_select(String(parsedBody.env_id));
      }
      const st = JSON.parse(mod.rl_status_json());
      st.running = wasmRlRunning;
      return jsonResp(st);
    }
    if (pathname === "/api/rl/step") {
      const st = JSON.parse(mod.rl_manual_step(Number(parsedBody.action || 0)));
      st.running = wasmRlRunning;
      return jsonResp(st);
    }
    if (pathname === "/api/rl/autotune") {
      return jsonResp({
        summary: "Wasm Protein Auto-Tune applied balanced PPO parameters.",
        pareto_count: 3,
        hyperparams: { ...wasmRlParams, clip_coef: 0.2 },
        status: JSON.parse(mod.rl_status_json()),
      });
    }

    // Virtual Workspace Diffs & Checkpoints via recode-wasm + OPFS
    if (pathname === "/api/changes") {
      return jsonResp(formatWasmChanges(JSON.parse(mod.ws_diff_json())));
    }
    if (pathname === "/api/changes/checkpoint") {
      JSON.parse(mod.ws_checkpoint(String(parsedBody.note || "")));
      await syncOpfsFromWasm();
      return jsonResp(formatWasmChanges(JSON.parse(mod.ws_diff_json())));
    }
    if (pathname === "/api/changes/revert-file") {
      mod.ws_revert_file(String(parsedBody.path || ""));
      await syncOpfsFromWasm();
      return jsonResp(formatWasmChanges(JSON.parse(mod.ws_diff_json())));
    }
    if (pathname === "/api/changes/revert-hunk") {
      const res = JSON.parse(
        mod.ws_revert_hunk(
          String(parsedBody.path || ""),
          Number(parsedBody.hunk_index ?? 0),
        ),
      );
      if (!res?.ok) {
        return jsonResp(
          { error: "revert_hunk_failed", message: res?.error || "Could not revert hunk." },
          400,
        );
      }
      await syncOpfsFromWasm();
      return jsonResp(formatWasmChanges(JSON.parse(mod.ws_diff_json())));
    }
    if (pathname === "/api/changes/rewind") {
      mod.ws_rewind(String(parsedBody.id || ""));
      await syncOpfsFromWasm();
      return jsonResp(formatWasmChanges(JSON.parse(mod.ws_diff_json())));
    }
    if (pathname === "/api/changes/commit") {
      const msg = String(parsedBody.message || "");
      const committed = JSON.parse(mod.ws_commit(msg));
      if (!committed?.ok) {
        return jsonResp(
          { error: "commit_failed", message: committed?.error || "Commit failed." },
          400,
        );
      }
      await syncOpfsFromWasm();
      const payload: any = formatWasmChanges(JSON.parse(mod.ws_diff_json()));
      payload.committed = true;
      payload.commit_sha = String(committed.checkpoint?.id || "wasm");
      return jsonResp(payload);
    }
    if (pathname === "/api/changes/push") {
      return jsonResp(
        {
          ok: false,
          message: "Browser OS runs locally in OPFS — export .zip or use native Recode CLI to git push.",
        },
        400,
      );
    }

    // Virtual Files & Inline Editor via recode-wasm + OPFS
    if (pathname === "/api/files") {
      const paths: string[] = JSON.parse(mod.ws_list_files());
      const files = paths.map((p) => {
        const read = JSON.parse(mod.ws_read_file(p));
        const len = typeof read?.content === "string" ? read.content.length : 0;
        return { path: p, size: len };
      });
      return jsonResp({
        root: "browser-opfs://workspace",
        project_name: activeWorkspaceLabel,
        files,
      });
    }
    if (pathname === "/api/pressings/session") {
      // Pressings is served by `recode press serve` on the person's Mac; the demo has none.
      return jsonResp({ origin: null, message: "Pressings isn't available in the demo." });
    }
    if (pathname === "/api/files/read") {
      const targetPath = String(parsedBody.path || "");
      const read = JSON.parse(mod.ws_read_file(targetPath));
      if (!read?.ok) {
        return jsonResp(
          { error: "not_found", message: read?.error || "File not found." },
          400,
        );
      }
      const content = String(read.content || "");
      return jsonResp({
        path: targetPath,
        content,
        size: content.length,
        lines: Math.max(1, content.split("\n").length),
      });
    }
    if (pathname === "/api/files/write") {
      const targetPath = String(parsedBody.path || "");
      const content = String(parsedBody.content ?? "");
      const saved = JSON.parse(mod.ws_write_file(targetPath, content));
      if (!saved?.ok) {
        return jsonResp(
          { error: "write_failed", message: saved?.error || "Could not write file." },
          400,
        );
      }
      await syncOpfsFromWasm();
      return jsonResp({
        ok: true,
        path: String(saved.path || targetPath),
        size: content.length,
        lines: Math.max(1, content.split("\n").length),
      });
    }
    if (pathname === "/api/files/delete") {
      const targetPath = String(parsedBody.path || "");
      const del = JSON.parse(mod.ws_delete_file(targetPath));
      if (!del?.ok) {
        return jsonResp(
          { error: "delete_failed", message: del?.error || "Could not delete file." },
          400,
        );
      }
      await syncOpfsFromWasm();
      return jsonResp({ ok: true, path: String(del.path || targetPath) });
    }
    if (pathname === "/api/files/rename") {
      const fromPath = String(parsedBody.from || "").trim();
      const toPath = String(parsedBody.to || "").trim();
      if (!fromPath || !toPath) {
        return jsonResp({ error: "bad_request", message: "Missing source or destination path." }, 400);
      }
      if (fromPath === toPath) {
        return jsonResp({ ok: true, from: fromPath, to: toPath });
      }
      const existing = JSON.parse(mod.ws_read_file(toPath));
      if (existing?.ok) {
        return jsonResp({ error: "already_exists", message: "Destination path already exists." }, 400);
      }
      const read = JSON.parse(mod.ws_read_file(fromPath));
      if (!read?.ok) {
        return jsonResp({ error: "not_found", message: read?.error || "Source file not found." }, 400);
      }
      const written = JSON.parse(mod.ws_write_file(toPath, String(read.content || "")));
      if (!written?.ok) {
        return jsonResp({ error: "rename_failed", message: written?.error || "Could not write destination." }, 400);
      }
      mod.ws_delete_file(fromPath);
      await syncOpfsFromWasm();
      return jsonResp({ ok: true, from: fromPath, to: String(written.path || toPath) });
    }
    if (pathname === "/api/files/search") {
      const query = String(parsedBody.query || "").trim();
      const caseSensitive = Boolean(parsedBody.case_sensitive);
      if (!query) {
        return jsonResp({ error: "bad_request", message: "Search query required." }, 400);
      }
      const paths: string[] = JSON.parse(mod.ws_list_files());
      const needle = caseSensitive ? query : query.toLowerCase();
      const matches: Array<{ path: string; line: number; column: number; preview: string }> = [];
      let truncated = false;
      for (const p of paths.sort()) {
        const read = JSON.parse(mod.ws_read_file(p));
        if (!read?.ok || typeof read.content !== "string") continue;
        const lines = read.content.split("\n");
        for (let i = 0; i < lines.length; i++) {
          const line = lines[i];
          const hay = caseSensitive ? line : line.toLowerCase();
          const idx = hay.indexOf(needle);
          if (idx !== -1) {
            matches.push({ path: p, line: i + 1, column: idx + 1, preview: line.trim().slice(0, 180) });
            if (matches.length >= 80) {
              truncated = true;
              break;
            }
          }
        }
        if (truncated) break;
      }
      return jsonResp({ query, matches, truncated });
    }

    if (pathname === "/api/permissions") {
      if (init?.method === "POST" && parsedBody.mode) {
        standalonePerm = String(parsedBody.mode);
      }
      return jsonResp({ mode: standalonePerm, requires_confirmation: false });
    }
    if (pathname === "/api/orchestrator/config") {
      return jsonResp({
        decider: { url: "wasm://local-router", threshold: standaloneThreshold, reachable: true },
        verification: { command: "wasm-check", max_retries: standaloneRetries, use_sandbox: true },
        cli_workers: [],
      });
    }
    if (pathname === "/api/themes") {
      return jsonResp({ active_theme: "prism", active_font: null, themes: [] });
    }
    if (pathname === "/api/workspaces") {
      return jsonResp({
        current: "browser-opfs://workspace",
        workspaces: [{ path: "browser-opfs://workspace", name: "OPFS Browser Box" }],
        dogu: { installed: false, enabled: false },
      });
    }
    if (pathname === "/api/orchestrator") {
      if (parsedBody.orchestrator) standaloneMode = String(parsedBody.orchestrator);
      if (parsedBody.effort) standaloneEffort = String(parsedBody.effort);
      return jsonResp({
        orchestrator: standaloneMode,
        effort: standaloneEffort,
        take_id: null,
        mode: "browser_os",
      });
    }
    if (pathname === "/api/agents/oracle") {
      const question = String(parsedBody.question || "").trim();
      const files = scanWasmWorkspaceFiles(mod);
      const tokens = question.toLowerCase().split(/[^a-z0-9_-]+/).filter((t) => t.length >= 2);
      const findings: Array<{ title: string; path?: string; detail: string }> = [];
      for (const f of files) {
        const lines = f.content.split("\n");
        for (let i = 0; i < lines.length; i++) {
          const low = lines[i].toLowerCase();
          if (tokens.some((t) => low.includes(t))) {
            findings.push({
              title: `Relevant match at line ${i + 1}`,
              path: f.path,
              detail: lines[i].trim().slice(0, 140),
            });
            break;
          }
        }
        if (findings.length >= 6) break;
      }
      if (findings.length === 0) {
        findings.push({
          title: "Read-only Browser OS scan complete",
          detail: `Scanned ${files.length} workspace file(s) in OPFS for "${question.slice(0, 80)}".`,
        });
      }
      let engine = "local";
      let model = "Browser Oracle";
      let synthesis: string | null = null;
      const snippetCtx = findings.map((f) => `- ${f.path || "workspace"} (${f.title}): ${f.detail}`).join("\n");
      const llm = await (globalThis as any).RecodeWebGPU?.runSubagentSynthesis?.("oracle", question, snippetCtx).catch(() => null);
      if (llm?.text) {
        engine = llm.engine || "llm";
        model = llm.model || model;
        synthesis = llm.text;
      }
      return jsonResp({
        ok: true,
        engine,
        model,
        mode: "read-only",
        files_checked: files.length,
        synthesis,
        summary: synthesis || `Oracle inspected ${files.length} OPFS file(s) read-only for "${question.slice(0, 100)}" and surfaced ${findings.length} signal(s).`,
        findings,
      });
    }
    if (pathname === "/api/agents/librarian") {
      const query = String(parsedBody.query || "").trim();
      const files = scanWasmWorkspaceFiles(mod);
      const tokens = query.toLowerCase().split(/[^a-z0-9_-]+/).filter((t) => t.length >= 2);
      const manifests: Array<{ path: string; preview: string }> = [];
      const matches: Array<{ path: string; line: number; snippet: string; score: number }> = [];
      for (const f of files) {
        if (/^(Cargo\.toml|package\.json|pyproject\.toml|README\.md|AGENTS\.md|CLAUDE\.md)$/i.test(f.path.split("/").pop() || "")) {
          manifests.push({ path: f.path, preview: f.content.split("\n").slice(0, 6).join("\n").slice(0, 260) });
        }
        const lines = f.content.split("\n");
        let perFile = 0;
        for (let i = 0; i < lines.length; i++) {
          const low = lines[i].toLowerCase();
          const hits = tokens.filter((t) => low.includes(t)).length;
          if (hits > 0) {
            matches.push({ path: f.path, line: i + 1, snippet: lines[i].trim().slice(0, 160), score: hits });
            perFile += 1;
            if (perFile >= 3) break;
          }
        }
      }
      matches.sort((a, b) => b.score - a.score);
      let engine = "local";
      let synthesis: string | null = null;
      const topSnippets = matches.slice(0, 8).map((m) => `${m.path}:${m.line}: ${m.snippet}`).join("\n");
      if (topSnippets) {
        const llm = await (globalThis as any).RecodeWebGPU?.runSubagentSynthesis?.("librarian", query, topSnippets).catch(() => null);
        if (llm?.text) {
          engine = llm.engine || "llm";
          synthesis = llm.text;
        }
      }
      return jsonResp({
        ok: true,
        engine,
        query,
        files_indexed: files.length,
        manifests: manifests.slice(0, 8),
        matches: matches.slice(0, 16),
        synthesis,
        summary: synthesis || `Librarian scanned ${files.length} OPFS file(s) for "${query}": found ${Math.min(16, matches.length)} match(es).`,
      });
    }
    if (pathname === "/api/toolbox") {
      return jsonResp(buildWasmToolboxInventory(mod));
    }
    if (pathname === "/api/toolbox/create-starter") {
      const kind = String(parsedBody.kind || "").trim();
      let created = "";
      if (kind === "agents_md") {
        created = "AGENTS.md";
        mod.ws_write_file(created, "# Workspace Instructions\n\n- Keep edits small and tested in Sandbox.\n");
      } else if (kind === "glob_rule") {
        created = ".recode/rules/python-style.md";
        mod.ws_write_file(created, "---\ndescription: Verify Python changes in Sandbox before finishing\nglobs:\n  - \"**/*.py\"\n---\n\nRun python3 -m pytest or python3 main.py after editing Python modules.\n");
      } else if (kind === "toolbox_script") {
        created = ".recode/toolbox/project-info.sh";
        mod.ws_write_file(created, "#!/bin/sh\nif [ \"$1\" = \"--describe\" ]; then echo '{\"name\":\"project-info\",\"description\":\"List workspace files in /work\"}'; exit 0; fi\nls -la /work\n");
      } else {
        return jsonResp({ error: "bad_request", message: "Unsupported starter kind." }, 400);
      }
      await syncOpfsFromWasm();
      return jsonResp({ ...buildWasmToolboxInventory(mod), created });
    }
    if (pathname === "/api/toolbox/run") {
      const script = String(parsedBody.name || "").replace(/^\.recode\/toolbox\//, "").trim();
      const targetPath = `.recode/toolbox/${script}`;
      const read = JSON.parse(mod.ws_read_file(targetPath));
      if (!read?.ok) {
        return jsonResp({ error: "not_found", message: `Missing ${targetPath}` }, 404);
      }
      if (linux) {
        const res = await linux.exec(`sh /work/${targetPath}`, mod);
        return jsonResp({ ...res, tool: script });
      }
      return jsonResp({ ok: true, exit_code: 0, stdout: String(read.content || ""), stderr: "", tool: script });
    }
    if (pathname === "/api/changes/review") {
      const diffRaw = JSON.parse(mod.ws_diff_json());
      const changed = Array.isArray(diffRaw?.changed_files) ? diffRaw.changed_files : [];
      const findings: Array<any> = [];
      let nextId = 1;
      for (const f of changed) {
        const hunks = Array.isArray(f.hunks) ? f.hunks : [];
        for (const h of hunks) {
          const lines = Array.isArray(h.lines) ? h.lines : [];
          for (let idx = 0; idx < lines.length; idx++) {
            const raw = String(lines[idx] || "");
            if (!raw.startsWith("+")) continue;
            const text = raw.slice(1).trim();
            if (text.includes("eval(") || text.includes("innerHTML")) {
              findings.push({
                id: `rev-${nextId++}`,
                severity: "bug",
                path: f.path,
                line: idx + 1,
                title: "Unsafe DOM / eval sink",
                detail: `Remove \`${text.slice(0, 80)}\` to keep strict CSP compliance.`,
                fix_prompt: `Fix unsafe sink in @${f.path}: ${text.slice(0, 80)}`,
              });
            } else if (text.includes("TODO") || text.includes("FIXME") || text.includes("console.log(") || text.includes("print(")) {
              findings.push({
                id: `rev-${nextId++}`,
                severity: "suggestion",
                path: f.path,
                line: idx + 1,
                title: "Debug statement or TODO",
                detail: `Check \`${text.slice(0, 80)}\` in ${f.path}.`,
                fix_prompt: `Clean up debug output or TODO in @${f.path}: ${text.slice(0, 80)}`,
              });
            }
          }
        }
      }
      return jsonResp({
        ok: true,
        reviewer: "Oracle Diff Reviewer",
        files_reviewed: changed.length,
        findings,
        summary: changed.length === 0
          ? "No modified OPFS files to review."
          : findings.length === 0
            ? `Reviewed ${changed.length} changed file(s) — zero issues flagged.`
            : `Reviewed ${changed.length} changed file(s) and flagged ${findings.length} item(s).`,
      });
    }
    if (pathname === "/api/shell/exec") {
      const cmd = String(parsedBody.command || "").trim();
      if (!cmd) return jsonResp({ error: "bad_request", message: "Empty command" }, 400);
      const t0 = performance.now();
      if (linux) {
        const out = await linux.exec(cmd, mod);
        return jsonResp({
          ok: Boolean(out.ok),
          command: cmd,
          exit_code: Number(out.exit_code ?? 0),
          stdout: String(out.stdout || ""),
          stderr: String(out.stderr || ""),
          duration_ms: Math.round(performance.now() - t0),
        });
      }
      return jsonResp({
        ok: true,
        command: cmd,
        exit_code: 0,
        stdout: `(Browser OS Sandbox unavailable yet for: ${cmd})`,
        stderr: "",
        duration_ms: 1,
      });
    }
    if (pathname === "/api/attachments") {
      const name = String(parsedBody.name || "screenshot.png").replace(/[^A-Za-z0-9_.-]/g, "_").slice(0, 48);
      const mime = String(parsedBody.mime || "image/png");
      const rel = `.recode/attachments/${Date.now()}-${name}`;
      return jsonResp({
        ok: true,
        path: rel,
        relative_path: rel,
        bytes: String(parsedBody.data_base64 || "").length,
        mime,
        width: parsedBody.width || null,
        height: parsedBody.height || null,
      });
    }
    if (pathname === "/api/gate/config") {
      const settingsPath = ".recode/settings.json";
      const readRaw = (() => {
        try {
          const r = JSON.parse(mod.ws_read_file(settingsPath));
          return r?.ok ? JSON.parse(String(r.content || "{}")) : {};
        } catch {
          return {};
        }
      })();
      if (method === "POST") {
        const nextHooks = Array.isArray(parsedBody.hooks) ? parsedBody.hooks : [];
        const nextRules = Array.isArray(parsedBody.rules) ? parsedBody.rules : [];
        const merged = {
          ...(readRaw && typeof readRaw === "object" ? readRaw : {}),
          gate: {
            ...((readRaw?.gate && typeof readRaw.gate === "object") ? readRaw.gate : {}),
            hooks: nextHooks,
            rules: nextRules,
          },
        };
        mod.ws_write_file(settingsPath, JSON.stringify(merged, null, 2));
        await syncOpfsFromWasm();
        return jsonResp({ ok: true, path: settingsPath, hooks: nextHooks, rules: nextRules });
      }
      return jsonResp({
        ok: true,
        path: settingsPath,
        hooks: Array.isArray(readRaw?.gate?.hooks) ? readRaw.gate.hooks : [],
        rules: Array.isArray(readRaw?.gate?.rules) ? readRaw.gate.rules : [],
        presets: {
          hooks: [
            { id: "cargo-check-stop", label: "Check Python syntax before finish", event: "Stop", matcher: "", command: "python3 -m py_compile main.py" },
            { id: "format-on-write", label: "Log file edits", event: "PostToolUse", matcher: "write_file|edit_file", command: "ls -l /work" },
          ],
          rules: [
            { id: "allow-pytest", label: "Allow pytest", tool: "execute_command", action: "allow", command_glob: "pytest*" },
            { id: "block-rm-rf", label: "Block recursive rm -rf", tool: "execute_command", action: "reject", command_glob: "*rm -rf*" },
          ],
        },
      });
    }
    if (pathname === "/api/changes/pr-status") {
      return jsonResp({ ok: true, is_git_repo: false, gh_available: false, branch: "", has_pr: false, pr: null });
    }
    if (pathname === "/api/threads") {
      const storeKey = "__recodeBrowserThreads";
      const list: Array<any> = ((globalThis as any)[storeKey] ||= []);
      if (method === "POST") {
        const prompt = String(parsedBody.prompt || "").trim();
        if (!prompt) return jsonResp({ error: "Thread prompt required" }, 400);
        const id = `thr-${Math.random().toString(16).slice(2, 10)}`;
        const thr: any = {
          id,
          title: prompt.split("\n")[0].slice(0, 64),
          prompt,
          branch: `browser/${(String(parsedBody.branch || "opfs").replace(/[^a-z0-9-]/gi, "-") || "opfs").slice(0, 24)}`,
          worktree_path: "/work",
          isolated_worktree: false,
          status: "running",
          model: String(parsedBody.model || "Browser OS"),
          mode: String(parsedBody.mode || "smart"),
          created_at_ms: Date.now(),
          updated_at_ms: Date.now(),
          diff_added: 0,
          diff_removed: 0,
          diff_files: 0,
          output_tail: "Running in Browser OS workspace…",
        };
        list.unshift(thr);
        list.splice(24);
        void (globalThis as any).RecodeWebGPU?.runBrowserPrompt?.(prompt, mod, undefined, (c: string) => linux?.exec(c, mod))
          .then((res: any) => {
            if (thr.status === "running") {
              thr.status = "done";
              thr.updated_at_ms = Date.now();
              thr.output_tail = String(res?.text || "Completed in Browser OS.").slice(-2400);
            }
          })
          .catch(() => {
            if (thr.status === "running") {
              thr.status = "done";
              thr.updated_at_ms = Date.now();
              thr.output_tail = "Browser OS thread finished.";
            }
          });
        return jsonResp({ ok: true, thread: thr });
      }
      return jsonResp({ ok: true, git_available: false, threads: list });
    }
    if (pathname.startsWith("/api/threads/")) {
      const storeKey = "__recodeBrowserThreads";
      const list: Array<any> = ((globalThis as any)[storeKey] ||= []);
      if (pathname.endsWith("/diff")) {
        const id = pathname.slice("/api/threads/".length, -"/diff".length);
        const item = list.find((t) => t.id === id);
        const diffData = JSON.parse(mod.ws_diff_json());
        const changed = Array.isArray(diffData?.changed_files) ? diffData.changed_files : [];
        const diffTxt = changed.length > 0
          ? changed.map((f: any) => `--- ${f.path}\n${f.diff || ""}`).join("\n\n")
          : "Working tree clean in Browser OS /work.";
        return jsonResp({
          ok: true,
          id,
          branch: item?.branch || "browser/opfs",
          files_changed: changed.length,
          diff: diffTxt,
        });
      }
      if (pathname.endsWith("/pr")) {
        return jsonResp({ error: "PR creation requires native Git + GitHub CLI (`gh`) mode." }, 400);
      }
      if (pathname.endsWith("/cancel")) {
        const id = pathname.slice("/api/threads/".length, -"/cancel".length);
        const item = list.find((t) => t.id === id);
        if (item) item.status = "cancelled";
        return jsonResp({ ok: true, id });
      }
      if (method === "DELETE") {
        const id = pathname.slice("/api/threads/".length);
        const idx = list.findIndex((t) => t.id === id);
        if (idx >= 0) list.splice(idx, 1);
        return jsonResp({ ok: true, id });
      }
    }
    if (pathname === "/api/automations" || pathname.startsWith("/api/automations/")) {
      const aKey = "__recodeBrowserAutomations";
      const rKey = "__recodeBrowserAutomationRuns";
      const autos: Array<any> = ((globalThis as any)[aKey] ||= []);
      const runs: Array<any> = ((globalThis as any)[rKey] ||= []);
      if (pathname === "/api/automations" && method === "POST") {
        if (parsedBody.id) {
          const item = autos.find((a) => a.id === parsedBody.id);
          if (item && parsedBody.enabled !== undefined) item.enabled = Boolean(parsedBody.enabled);
          return jsonResp({ ok: true, automation: item });
        }
        const mins = Number(parsedBody.interval_minutes || 0);
        const created = {
          id: `auto-${Math.random().toString(16).slice(2, 10)}`,
          name: String(parsedBody.name || "Workspace Check"),
          prompt: String(parsedBody.prompt || "Check OPFS workspace"),
          command: parsedBody.command ? String(parsedBody.command) : null,
          schedule_label: mins === 0 ? "Manual" : mins === 60 ? "Hourly" : mins === 1440 ? "Daily" : `Every ${mins}m`,
          interval_minutes: mins,
          enabled: parsedBody.enabled !== undefined ? Boolean(parsedBody.enabled) : true,
          mode: String(parsedBody.mode || "smart"),
          last_run_at_ms: 0,
          last_status: "idle",
        };
        autos.unshift(created);
        return jsonResp({ ok: true, automation: created });
      }
      if (pathname.endsWith("/run")) {
        const id = pathname.slice("/api/automations/".length, -"/run".length);
        const job = autos.find((a) => a.id === id);
        if (!job) return jsonResp({ error: "Not found" }, 404);
        const files = scanWasmWorkspaceFiles(mod).map((f) => f.path);
        const run = {
          id: `run-${Math.random().toString(16).slice(2, 10)}`,
          automation_id: job.id,
          automation_name: job.name,
          started_at_ms: Date.now(),
          finished_at_ms: Date.now(),
          status: "ok",
          summary: `Scanned ${files.length} Browser OS file(s) for "${job.name}".`,
          output: `Prompt: ${job.prompt}\nFiles: ${files.join(", ")}`,
          unread: true,
        };
        job.last_run_at_ms = run.finished_at_ms;
        job.last_status = "ok";
        runs.unshift(run);
        return jsonResp({ ok: true, run });
      }
      if (pathname.startsWith("/api/automations/runs/") && pathname.endsWith("/read")) {
        const rid = pathname.slice("/api/automations/runs/".length, -"/read".length);
        const r = runs.find((x) => x.id === rid);
        if (r) r.unread = false;
        return jsonResp({ ok: true });
      }
      if (method === "DELETE") {
        const id = pathname.slice("/api/automations/".length);
        const idx = autos.findIndex((a) => a.id === id);
        if (idx >= 0) autos.splice(idx, 1);
        return jsonResp({ ok: true });
      }
      return jsonResp({
        ok: true,
        automations: autos,
        runs,
        unread_count: runs.filter((r) => r.unread).length,
        presets: [
          { id: "nightly-test-triage", name: "Nightly Test Triage", prompt: "Inspect /work Python files and run checks", command: "ls -la /work", interval_minutes: 1440, mode: "smart" },
          { id: "repo-health-audit", name: "Workspace Diff Audit", prompt: "Review uncommitted Browser OS changes", command: "ls -la /work", interval_minutes: 360, mode: "deep" },
        ],
      });
    }
    if (pathname === "/api/takes/fork") {
      const title = String(parsedBody.title || "Forked thread");
      const msgs = Array.isArray(parsedBody.messages) ? parsedBody.messages.slice(0, 40) : [];
      const lines = [`[Forked Thread: ${title}]`];
      for (const m of msgs) {
        const t = String(m?.text || "").trim().slice(0, 260);
        if (t) lines.push(`- ${m?.role === "user" ? "User" : "Assistant"}: ${t}`);
      }
      lines.push("\nContinue from this checkpoint:");
      return jsonResp({ ok: true, title, forked_messages: msgs.length, seed_prompt: lines.join("\n") });
    }
    if (pathname === "/api/takes/new") return jsonResp({ ok: true });
    const v19 = await handleBrowserStudioV19Api({
      mod, pathname, method: String(init?.method || "GET").toUpperCase(), body: parsedBody, syncOpfs: syncOpfsFromWasm,
      setProjectName: (n) => { activeWorkspaceLabel = n; }, getProjectName: () => activeWorkspaceLabel,
    });
    return v19 || jsonResp({ ok: true, mode: "browser_os" });
  };
}

export async function runWasmTool(
  tool: string,
  args: Record<string, unknown> = {},
): Promise<any> {
  const mod = await ensureWasm();
  const res = JSON.parse(mod.ws_run_tool(tool, JSON.stringify(args)));
  await syncOpfsFromWasm();
  return res;
}

// Pure-TS uncompressed PKZIP builder with IEEE 802.3 CRC32 (strict CSP safe, zero deps).
function crc32(bytes: Uint8Array): number {
  let crc = 0xffffffff;
  for (let i = 0; i < bytes.length; i++) {
    crc ^= bytes[i];
    for (let b = 0; b < 8; b++) {
      crc = (crc >>> 1) ^ (crc & 1 ? 0xedb88320 : 0);
    }
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function buildZipBytes(entries: { name: string; data: Uint8Array }[]): Uint8Array {
  const enc = new TextEncoder();
  const localParts: Uint8Array[] = [];
  const centralParts: Uint8Array[] = [];
  let offset = 0;

  for (const entry of entries) {
    const nameBytes = enc.encode(entry.name);
    const data = entry.data;
    const sum = crc32(data);

    const lh = new Uint8Array(30 + nameBytes.length);
    const lv = new DataView(lh.buffer);
    lv.setUint32(0, 0x04034b50, true);
    lv.setUint16(4, 20, true);
    lv.setUint16(6, 0x0800, true); // UTF-8 filename flag
    lv.setUint16(8, 0, true); // Store method
    lv.setUint32(14, sum, true);
    lv.setUint32(18, data.length, true);
    lv.setUint32(22, data.length, true);
    lv.setUint16(26, nameBytes.length, true);
    lh.set(nameBytes, 30);

    const ch = new Uint8Array(46 + nameBytes.length);
    const cv = new DataView(ch.buffer);
    cv.setUint32(0, 0x02014b50, true);
    cv.setUint16(4, 20, true);
    cv.setUint16(6, 20, true);
    cv.setUint16(8, 0x0800, true);
    cv.setUint16(10, 0, true);
    cv.setUint32(16, sum, true);
    cv.setUint32(20, data.length, true);
    cv.setUint32(24, data.length, true);
    cv.setUint16(28, nameBytes.length, true);
    cv.setUint32(42, offset, true);
    ch.set(nameBytes, 46);

    localParts.push(lh, data);
    centralParts.push(ch);
    offset += lh.length + data.length;
  }

  const centralSize = centralParts.reduce((s, p) => s + p.length, 0);
  const eocd = new Uint8Array(22);
  const ev = new DataView(eocd.buffer);
  ev.setUint32(0, 0x06054b50, true);
  ev.setUint16(8, entries.length, true);
  ev.setUint16(10, entries.length, true);
  ev.setUint32(12, centralSize, true);
  ev.setUint32(16, offset, true);

  const totalLen = offset + centralSize + eocd.length;
  const out = new Uint8Array(totalLen);
  let pos = 0;
  for (const p of localParts) {
    out.set(p, pos);
    pos += p.length;
  }
  for (const p of centralParts) {
    out.set(p, pos);
    pos += p.length;
  }
  out.set(eocd, pos);
  return out;
}

export async function exportWorkspaceZip(): Promise<{
  ok: boolean;
  filesCount: number;
  bytes: number;
}> {
  const mod = await ensureWasm();
  const files: string[] = JSON.parse(mod.ws_list_files());
  const enc = new TextEncoder();
  const entries = files.map((path) => {
    const read = JSON.parse(mod.ws_read_file(path));
    return {
      name: path,
      data: enc.encode(String(read?.content || "")),
    };
  });
  const zipBytes = buildZipBytes(entries);
  const blob = new Blob([zipBytes as unknown as BlobPart], { type: "application/zip" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = "recodeing-workspace.zip";
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
  return { ok: true, filesCount: entries.length, bytes: zipBytes.length };
}

const recodeBrowserOs: RecodeBrowserOsApi = {
  ensureWasm,
  getStatus,
  isStandalone,
  shouldBootStandalone,
  installStandaloneFetch,
  syncOpfsFromWasm,
  runWasmTool,
  exportWorkspaceZip,
  importLocalFolder,
  importGithubRepo,
  importZipFile,
};

globalThis.RecodeBrowserOS = recodeBrowserOs;

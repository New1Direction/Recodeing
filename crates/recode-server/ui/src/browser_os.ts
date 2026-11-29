/**
 * Recodeing Standalone Browser OS Runtime (`recode-wasm` + OPFS + Unkernel Linux + ZIP export).
 * Compiled to ../browser_os.js via scripts/build-ui.sh (`bun build`).
 * Zero innerHTML, zero eval, strict CSP compliant.
 */

export interface BrowserOsStatus {
  readonly wasmLoaded: boolean;
  readonly wasmVersion: string;
  readonly opfsSupported: boolean;
  readonly standaloneActive: boolean;
  readonly workspaceFiles: readonly string[];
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

export async function syncOpfsFromWasm(): Promise<void> {
  try {
    if (!wasmApi || !navigator.storage?.getDirectory) return;
    const root = await navigator.storage.getDirectory();
    const dir = await root.getDirectoryHandle("recode-workspace", {
      create: true,
    });
    const files: string[] = JSON.parse(wasmApi.ws_list_files());
    for (const rel of files) {
      if (rel.includes("/")) continue;
      const read = JSON.parse(wasmApi.ws_read_file(rel));
      if (!read?.ok) continue;
      const fh = await dir.getFileHandle(rel, { create: true });
      const writable = await fh.createWritable();
      await writable.write(String(read.content || ""));
      await writable.close();
    }
  } catch {
    // OPFS is optional in restricted/private browser contexts.
  }
}

async function restoreOpfsIntoWasm(): Promise<void> {
  try {
    if (!wasmApi || !navigator.storage?.getDirectory) return;
    const root = await navigator.storage.getDirectory();
    const dir = await root.getDirectoryHandle("recode-workspace", {
      create: true,
    });
    for await (const [name, handle] of (dir as any).entries()) {
      if (handle?.kind === "file") {
        const f = await handle.getFile();
        const text = await f.text();
        wasmApi.ws_write_file(name, text);
      }
    }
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
    files: changed.map((f: any) => ({
      path: String(f.path || ""),
      status: f.status === "added" ? "A" : f.status === "deleted" ? "D" : "M",
      added: Number(f.additions || 0),
      removed: Number(f.deletions || 0),
      untracked: f.status === "added",
      diff: String(f.diff || ""),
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

export async function installStandaloneFetch(): Promise<void> {
  if (standaloneInstalled) return;
  const mod = await ensureWasm();
  await restoreOpfsIntoWasm();
  nativeFetch = window.fetch.bind(window);
  standaloneInstalled = true;

  window.fetch = async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    const urlStr = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
    let pathname = urlStr;
    try {
      pathname = new URL(urlStr, window.location.href).pathname;
    } catch {
      // Keep raw string.
    }
    if (!pathname.startsWith("/api/")) {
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
    if (pathname === "/api/changes/rewind") {
      mod.ws_rewind(String(parsedBody.id || ""));
      await syncOpfsFromWasm();
      return jsonResp(formatWasmChanges(JSON.parse(mod.ws_diff_json())));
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
    if (pathname === "/api/takes/new") {
      return jsonResp({ ok: true });
    }
    return jsonResp({ ok: true, mode: "browser_os" });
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
};

globalThis.RecodeBrowserOS = recodeBrowserOs;

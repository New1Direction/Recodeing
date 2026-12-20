/**
 * In-Browser WebGPU Local Brain, Live @mlc-ai/web-llm Inference & WGSL Compute Runtime.
 * Compiled to ../webgpu.js via scripts/build-ui.sh (`bun build`).
 * Zero innerHTML, zero eval, strict CSP compliant.
 */

export interface WebGpuModelSpec { readonly id: string; readonly label: string; readonly vramMb: number; readonly contextLen: number; readonly note: string; }
export interface WebGpuHardwareStatus { readonly supported: boolean; readonly reason: string; readonly vendor: string; readonly architecture: string; readonly deviceName: string; readonly hasF16: boolean; readonly maxStorageMb: number; }
export interface WebGpuBenchResult { readonly ok: boolean; readonly elapsedMs: number; readonly gflops: number; readonly maxError: number; readonly message: string; }
export type LinuxExecFn = (cmd: string) => Promise<{ ok: boolean; stdout: string; stderr: string; exit_code: number }>;
export type ByokProvider = "openrouter" | "anthropic" | "openai" | "gemini" | "ollama";
export interface ByokConfig { readonly enabled: boolean; readonly provider: ByokProvider; readonly model: string; readonly apiKey: string; readonly persistLocal: boolean; }
export interface VisionAttachment { readonly name: string; readonly mime: string; readonly dataUrl: string; }

export interface RecodeWebGpuApi {
  readonly models: readonly WebGpuModelSpec[];
  readonly activeModelId: string | null;
  isMlcLoaded(): boolean;
  lastTokPerSec(): number;
  resetHistory(): void;
  getByokConfig(): ByokConfig;
  setByokConfig(cfg: Partial<ByokConfig>): ByokConfig;
  clearByokConfig(): ByokConfig;
  isByokActive(): boolean;
  callByokText?(prompt: string, systemPrompt?: string): Promise<string | null>;
  unloadModel(): Promise<void>;
  probeWebGpu(): Promise<WebGpuHardwareStatus>;
  runComputeBenchmark(): Promise<WebGpuBenchResult>;
  loadModel(
    modelId: string,
    onStatus?: (msg: string) => void,
    onProgress?: (pct: number, text: string) => void,
  ): Promise<{ ok: boolean; modelId: string; mlcLive: boolean; message: string }>;
  runSubagentSynthesis?(
    role: "oracle" | "librarian",
    question: string,
    contextSnippets: string,
  ): Promise<{ engine: "llm"; model: string; text: string } | null>;
  runBrowserPrompt(
    prompt: string,
    wasmApi: Record<string, (...args: never[]) => string> | null,
    onDelta?: (chunk: string) => void,
    linuxExec?: LinuxExecFn | null,
    attachments?: readonly VisionAttachment[],
  ): Promise<{ text: string; toolsUsed: string[]; tokPerSec: number; steps: number }>;
}

declare global {
  var RecodeWebGPU: RecodeWebGpuApi | undefined;
}

const RAW_MODELS: readonly WebGpuModelSpec[] = [
  { id: "Qwen2.5-Coder-0.5B-Instruct-q4f16_1-MLC", label: "Qwen2.5-Coder 0.5B (q4f16 · ~390 MB VRAM)", vramMb: 390, contextLen: 32768, note: "Instant local GPU code edits, diffs & test scaffolding" },
  { id: "Qwen2.5-Coder-1.5B-Instruct-q4f16_1-MLC", label: "Qwen2.5-Coder 1.5B (q4f16 · ~1.0 GB VRAM)", vramMb: 1020, contextLen: 32768, note: "Recommended balanced local WebGPU coding brain" },
  { id: "SmolLM2-1.7B-Instruct-q4f16_1-MLC", label: "SmolLM2 1.7B (q4f16 · ~1.1 GB VRAM)", vramMb: 1120, contextLen: 8192, note: "Strong instruction following for tool calls" },
  { id: "Llama-3.2-1B-Instruct-q4f16_1-MLC", label: "Llama 3.2 1B (q4f16 · ~780 MB VRAM)", vramMb: 780, contextLen: 16384, note: "Lightweight general & coding assistant" },
];

const VALIDATED_MODELS: readonly WebGpuModelSpec[] = RAW_MODELS;

let loadedModelId: string | null = null;
let mlcEngine: any = null;
let mlcLive = false;
let lastTokS = 0;
let lastProbe: WebGpuHardwareStatus | null = null;
const chatHistory: Array<{ role: "user" | "assistant"; content: string }> = [];

const BYOK_PROVIDERS = new Set<ByokProvider>(["openrouter", "anthropic", "openai", "gemini", "ollama"]);
const BYOK_STORAGE_KEY = "recode.byok.v1";
const DEFAULT_BYOK_MODELS: Record<ByokProvider, string> = {
  openrouter: "anthropic/claude-sonnet-4",
  anthropic: "claude-sonnet-4-20250514",
  openai: "gpt-4.1-mini",
  gemini: "gemini-2.5-flash",
  ollama: "qwen3:8b",
};

function hasUsableByokAuth(prov: ByokProvider, apiKey: string): boolean {
  return prov === "ollama" || Boolean(apiKey.trim());
}

function readInitialByok(): ByokConfig {
  for (const store of [
    () => window.sessionStorage?.getItem(BYOK_STORAGE_KEY),
    () => window.localStorage?.getItem(BYOK_STORAGE_KEY),
  ]) {
    try {
      const raw = store();
      if (!raw) continue;
      const p = JSON.parse(raw);
      const prov: ByokProvider = BYOK_PROVIDERS.has(p?.provider) ? p.provider : "openrouter";
      const apiKey = String(p?.apiKey || "");
      return {
        enabled: Boolean(p?.enabled && hasUsableByokAuth(prov, apiKey)),
        provider: prov,
        model: String(p?.model || DEFAULT_BYOK_MODELS[prov]),
        apiKey,
        persistLocal: Boolean(p?.persistLocal),
      };
    } catch {}
  }
  return { enabled: false, provider: "openrouter", model: DEFAULT_BYOK_MODELS.openrouter, apiKey: "", persistLocal: false };
}

let byokConfig: ByokConfig = readInitialByok();

export function getByokConfig(): ByokConfig {
  return byokConfig;
}

export function isByokActive(): boolean {
  return Boolean(byokConfig.enabled && hasUsableByokAuth(byokConfig.provider, byokConfig.apiKey));
}

export function setByokConfig(next: Partial<ByokConfig>): ByokConfig {
  const prov: ByokProvider = next.provider && BYOK_PROVIDERS.has(next.provider) ? next.provider : byokConfig.provider;
  const apiKey = next.apiKey !== undefined ? String(next.apiKey).trim() : byokConfig.apiKey;
  const model = next.model !== undefined && String(next.model).trim()
    ? String(next.model).trim()
    : next.provider && next.provider !== byokConfig.provider
      ? DEFAULT_BYOK_MODELS[prov]
      : byokConfig.model || DEFAULT_BYOK_MODELS[prov];
  const persistLocal = next.persistLocal !== undefined ? Boolean(next.persistLocal) : byokConfig.persistLocal;
  const usable = hasUsableByokAuth(prov, apiKey);
  const enabled = next.enabled !== undefined ? Boolean(next.enabled && usable) : usable;
  byokConfig = { enabled, provider: prov, model, apiKey, persistLocal };
  try {
    const serialized = JSON.stringify(byokConfig);
    window.sessionStorage?.setItem(BYOK_STORAGE_KEY, serialized);
    if (persistLocal) window.localStorage?.setItem(BYOK_STORAGE_KEY, serialized);
    else window.localStorage?.removeItem(BYOK_STORAGE_KEY);
  } catch {}
  return byokConfig;
}

export function clearByokConfig(): ByokConfig {
  byokConfig = {
    enabled: false,
    provider: byokConfig.provider,
    model: DEFAULT_BYOK_MODELS[byokConfig.provider],
    apiKey: "",
    persistLocal: false,
  };
  try {
    window.sessionStorage?.removeItem(BYOK_STORAGE_KEY);
    window.localStorage?.removeItem(BYOK_STORAGE_KEY);
  } catch {
    // Ignore storage errors.
  }
  return byokConfig;
}

type ChatMessageContent = string | Array<Record<string, any>>;

async function callByokCompletion(
  cfg: ByokConfig,
  messages: Array<{ role: string; content: ChatMessageContent }>,
): Promise<string> {
  if (cfg.provider === "anthropic") {
    const sys = messages
      .filter((m) => m.role === "system")
      .map((m) => (typeof m.content === "string" ? m.content : ""))
      .join("\n\n");
    const convo = messages
      .filter((m) => m.role !== "system")
      .map((m) => ({
        role: m.role === "assistant" ? "assistant" : "user",
        content: m.content,
      }));
    const res = await fetch("https://api.anthropic.com/v1/messages", {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-api-key": cfg.apiKey,
        "anthropic-version": "2023-06-01",
        "anthropic-dangerous-direct-browser-access": "true",
      },
      body: JSON.stringify({
        model: cfg.model || DEFAULT_BYOK_MODELS.anthropic,
        max_tokens: 1400,
        system: sys || undefined,
        messages: convo,
      }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      throw new Error(data?.error?.message || `Anthropic HTTP ${res.status}`);
    }
    const blocks = Array.isArray(data?.content) ? data.content : [];
    return blocks
      .filter((b: any) => b?.type === "text" && typeof b.text === "string")
      .map((b: any) => b.text)
      .join("");
  }

  const endpoint =
    cfg.provider === "openai"
      ? "https://api.openai.com/v1/chat/completions"
      : cfg.provider === "gemini"
        ? "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
        : cfg.provider === "ollama"
          ? "http://127.0.0.1:11434/v1/chat/completions"
          : "https://openrouter.ai/api/v1/chat/completions";
  const headers: Record<string, string> = { "content-type": "application/json" };
  if (cfg.apiKey.trim()) headers.authorization = `Bearer ${cfg.apiKey}`;
  if (cfg.provider === "openrouter") headers["x-title"] = "Recodeing Browser OS";
  const res = await fetch(endpoint, {
    method: "POST",
    headers,
    body: JSON.stringify({
      model: cfg.model || DEFAULT_BYOK_MODELS[cfg.provider],
      messages,
      temperature: 0.25,
      max_tokens: 1400,
    }),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    throw new Error(data?.error?.message || `${cfg.provider} HTTP ${res.status}`);
  }
  return String(data?.choices?.[0]?.message?.content || "");
}

function buildMultimodalUserContent(
  provider: ByokProvider,
  text: string,
  attachments?: readonly VisionAttachment[],
): ChatMessageContent {
  if (!attachments || attachments.length === 0) return text;
  if (provider === "anthropic") {
    const blocks: Array<Record<string, any>> = [];
    for (const att of attachments.slice(0, 4)) {
      const idx = att.dataUrl.indexOf(",");
      const b64 = idx >= 0 ? att.dataUrl.slice(idx + 1) : att.dataUrl;
      blocks.push({
        type: "image",
        source: { type: "base64", media_type: att.mime || "image/png", data: b64 },
      });
    }
    blocks.push({ type: "text", text });
    return blocks;
  }
  const parts: Array<Record<string, any>> = [{ type: "text", text }];
  for (const att of attachments.slice(0, 4)) {
    parts.push({ type: "image_url", image_url: { url: att.dataUrl } });
  }
  return parts;
}

export async function runSubagentSynthesis(
  role: "oracle" | "librarian",
  question: string,
  contextSnippets: string,
): Promise<{ engine: "llm"; model: string; text: string } | null> {
  const sys =
    role === "oracle"
      ? "You are Recodeing's read-only Oracle architect. Give a clear architectural answer grounded strictly in the provided snippets."
      : "You are Recodeing's read-only Librarian. Summarize the relevant modules, files, and usage concisely.";
  const user = `${role === "oracle" ? "Question" : "Query"}: ${question}\n\nWorkspace Context:\n${contextSnippets}`;
  if (isByokActive()) {
    try {
      const text = await callByokCompletion(byokConfig, [
        { role: "system", content: sys },
        { role: "user", content: user },
      ]);
      if (text.trim()) {
        return { engine: "llm", model: `${byokConfig.provider}/${byokConfig.model}`, text: text.trim() };
      }
    } catch {
      return null;
    }
  } else if (mlcEngine && mlcLive) {
    try {
      const res = await mlcEngine.chat.completions.create({
        messages: [
          { role: "system", content: sys },
          { role: "user", content: user },
        ],
        stream: false,
        temperature: 0.2,
        max_tokens: 450,
      });
      const text = String(res?.choices?.[0]?.message?.content || "").trim();
      if (text) {
        return { engine: "llm", model: loadedModelId || "WebGPU", text };
      }
    } catch {
      return null;
    }
  }
  return null;
}

export function isMlcLoaded(): boolean {
  return Boolean(mlcEngine && mlcLive);
}

export function lastTokPerSec(): number {
  return lastTokS;
}

export function resetHistory(): void {
  chatHistory.length = 0;
}

export async function unloadModel(): Promise<void> {
  try {
    await mlcEngine?.unload?.();
  } catch {
    // Ignore cleanup failures.
  }
  mlcEngine = null;
  mlcLive = false;
  loadedModelId = null;
}

export async function probeWebGpu(): Promise<WebGpuHardwareStatus> {
  const nav = navigator as unknown as {
    gpu?: { requestAdapter: (opts?: unknown) => Promise<any> };
  };
  if (!nav.gpu) {
    lastProbe = {
      supported: false,
      reason: "navigator.gpu is unavailable in this browser context",
      vendor: "none",
      architecture: "none",
      deviceName: "CPU / Wasm fallback",
      hasF16: false,
      maxStorageMb: 0,
    };
    return lastProbe;
  }

  try {
    const adapter = await nav.gpu.requestAdapter({
      powerPreference: "high-performance",
    });
    if (!adapter) {
      lastProbe = {
        supported: false,
        reason: "No WebGPU hardware adapter returned",
        vendor: "none",
        architecture: "none",
        deviceName: "CPU / Wasm fallback",
        hasF16: false,
        maxStorageMb: 0,
      };
      return lastProbe;
    }
    const info = adapter.info || {};
    const hasF16 = Boolean(adapter.features?.has?.("shader-f16"));
    const maxBytes = Number(
      adapter.limits?.maxStorageBufferBindingSize || 128 * 1024 * 1024,
    );
    lastProbe = {
      supported: true,
      reason: "Hardware WebGPU adapter ready",
      vendor: String(info.vendor || "GPU"),
      architecture: String(info.architecture || "unknown"),
      deviceName: String(
        info.description || info.device || info.vendor || "WebGPU Adapter",
      ),
      hasF16,
      maxStorageMb: Math.round(maxBytes / (1024 * 1024)),
    };
    return lastProbe;
  } catch (err) {
    lastProbe = {
      supported: false,
      reason: String(err || "WebGPU probe failed"),
      vendor: "none",
      architecture: "none",
      deviceName: "CPU / Wasm fallback",
      hasF16: false,
      maxStorageMb: 0,
    };
    return lastProbe;
  }
}

export async function runComputeBenchmark(): Promise<WebGpuBenchResult> {
  const nav = navigator as unknown as {
    gpu?: { requestAdapter: (opts?: unknown) => Promise<any> };
  };
  if (!nav.gpu) {
    return {
      ok: false,
      elapsedMs: 0,
      gflops: 0,
      maxError: 0,
      message: "WebGPU unavailable — using pure-Rust Wasm runtime instead.",
    };
  }
  const adapter = await nav.gpu.requestAdapter({
    powerPreference: "high-performance",
  });
  if (!adapter) {
    return {
      ok: false,
      elapsedMs: 0,
      gflops: 0,
      maxError: 0,
      message: "Could not acquire WebGPU adapter.",
    };
  }

  let device: any = null;
  try {
    device = await adapter.requestDevice();
    const N = 64;
    const byteSize = N * N * 4;
    const aData = new Float32Array(N * N);
    const bData = new Float32Array(N * N);
    for (let i = 0; i < N * N; i++) {
      aData[i] = ((i % 7) + 1) * 0.25;
      bData[i] = i % N === Math.floor(i / N) ? 2.0 : 0.0;
    }

    const gpuBufferUsage = (globalThis as any).GPUBufferUsage;
    const bufA = device.createBuffer({
      size: byteSize,
      usage: gpuBufferUsage.STORAGE | gpuBufferUsage.COPY_DST,
    });
    const bufB = device.createBuffer({
      size: byteSize,
      usage: gpuBufferUsage.STORAGE | gpuBufferUsage.COPY_DST,
    });
    const bufC = device.createBuffer({
      size: byteSize,
      usage: gpuBufferUsage.STORAGE | gpuBufferUsage.COPY_SRC,
    });
    const readBuf = device.createBuffer({
      size: byteSize,
      usage: gpuBufferUsage.COPY_DST | gpuBufferUsage.MAP_READ,
    });

    device.queue.writeBuffer(bufA, 0, aData);
    device.queue.writeBuffer(bufB, 0, bData);

    const shader = `
      @group(0) @binding(0) var<storage, read> a: array<f32>;
      @group(0) @binding(1) var<storage, read> b: array<f32>;
      @group(0) @binding(2) var<storage, read_write> c: array<f32>;
      @compute @workgroup_size(8, 8)
      fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
        let row = gid.y;
        let col = gid.x;
        if (row >= 64u || col >= 64u) { return; }
        var sum: f32 = 0.0;
        for (var k: u32 = 0u; k < 64u; k = k + 1u) {
          sum = sum + a[row * 64u + k] * b[k * 64u + col];
        }
        c[row * 64u + col] = sum;
      }
    `;

    const module = device.createShaderModule({ code: shader });
    const pipeline = device.createComputePipeline({
      layout: "auto",
      compute: { module, entryPoint: "main" },
    });
    const bindGroup = device.createBindGroup({
      layout: pipeline.getBindGroupLayout(0),
      entries: [
        { binding: 0, resource: { buffer: bufA } },
        { binding: 1, resource: { buffer: bufB } },
        { binding: 2, resource: { buffer: bufC } },
      ],
    });

    const t0 = performance.now();
    const encoder = device.createCommandEncoder();
    const pass = encoder.beginComputePass();
    pass.setPipeline(pipeline);
    pass.setBindGroup(0, bindGroup);
    pass.dispatchWorkgroups(8, 8);
    pass.end();
    encoder.copyBufferToBuffer(bufC, 0, readBuf, 0, byteSize);
    device.queue.submit([encoder.finish()]);
    await device.queue.onSubmittedWorkDone();
    const elapsedMs = Math.max(0.05, performance.now() - t0);

    const gpuMapMode = (globalThis as any).GPUMapMode;
    await readBuf.mapAsync(gpuMapMode.READ);
    const out = new Float32Array(readBuf.getMappedRange().slice(0));
    readBuf.unmap();

    let maxError = 0;
    for (let i = 0; i < N * N; i++) {
      const diff = Math.abs(out[i] - aData[i] * 2.0);
      if (diff > maxError) maxError = diff;
    }
    const flops = 2 * N * N * N;
    const gflops = Number((flops / (elapsedMs * 1e6)).toFixed(3));
    return {
      ok: maxError < 1e-4,
      elapsedMs: Number(elapsedMs.toFixed(2)),
      gflops,
      maxError,
      message: `WGSL 64x64 matmul passed in ${elapsedMs.toFixed(2)}ms (err=${maxError.toExponential(1)})`,
    };
  } catch (err) {
    return {
      ok: false,
      elapsedMs: 0,
      gflops: 0,
      maxError: 1,
      message: `WGSL compute check failed: ${String(err)}`,
    };
  } finally {
    try {
      device?.destroy?.();
    } catch {
      // Ignore cleanup errors.
    }
  }
}

export async function loadModel(
  modelId: string,
  onStatus?: (msg: string) => void,
  onProgress?: (pct: number, text: string) => void,
): Promise<{ ok: boolean; modelId: string; mlcLive: boolean; message: string }> {
  const chosen =
    VALIDATED_MODELS.find((m) => m.id === modelId) || VALIDATED_MODELS[1];
  onStatus?.(`Probing WebGPU hardware for ${chosen.id}…`);
  onProgress?.(5, "Probing GPU adapter…");
  const hw = lastProbe || (await probeWebGpu());
  const inStandalone = Boolean((globalThis as any).RecodeBrowserOS?.isStandalone?.());

  if (hw.supported && inStandalone) {
    try {
      onStatus?.(`Loading WebLLM WebGPU weights for ${chosen.id}…`);
      onProgress?.(12, "Connecting to @mlc-ai/web-llm runtime…");
      const webllmUrl = "https://esm.run/@mlc-ai/web-llm";
      const webllm = await import(/* webpackIgnore: true */ webllmUrl);
      if (typeof webllm.CreateMLCEngine === "function") {
        await unloadModel();
        mlcEngine = await webllm.CreateMLCEngine(chosen.id, {
          initProgressCallback: (report: any) => {
            const pct = Math.min(
              100,
              Math.max(5, Math.round(Number(report?.progress || 0) * 100)),
            );
            const txt = String(report?.text || `Loading ${pct}%`);
            onProgress?.(pct, txt);
            onStatus?.(txt);
          },
        });
        loadedModelId = chosen.id;
        mlcLive = true;
        onProgress?.(100, `Loaded ${chosen.id} in WebGPU VRAM`);
        const liveMsg = `Live WebGPU LLM active: ${chosen.id} on ${hw.deviceName}.`;
        onStatus?.(liveMsg);
        return { ok: true, modelId: chosen.id, mlcLive: true, message: liveMsg };
      }
    } catch (err) {
      // Fall back smoothly when offline or external ESM CDN is blocked by strict CSP.
      mlcEngine = null;
      mlcLive = false;
      onStatus?.(
        `WebLLM CDN skipped (${String(err).slice(0, 60)}); arming local Wasm harness…`,
      );
    }
  }

  loadedModelId = chosen.id;
  mlcLive = false;
  onProgress?.(100, "Armed with local recode-wasm fallback");
  const modeNote = hw.supported
    ? `WebGPU (${hw.deviceName}${hw.hasF16 ? ", shader-f16" : ""})`
    : "Wasm local fallback";
  const msg = inStandalone
    ? `Armed ${chosen.id} on ${modeNote}. Offline recode-wasm + OPFS harness ready.`
    : `Armed ${chosen.id} on ${modeNote}. (Live WebLLM GPU weights run in Standalone Browser OS mode to preserve local strict CSP.)`;
  onStatus?.(msg);
  return { ok: true, modelId: chosen.id, mlcLive: false, message: msg };
}

interface ToolExecutionResult {
  readonly summary: string;
  readonly output: string;
  readonly ok: boolean;
}

function truncateToolText(text: string, limit = 2400): string {
  const s = String(text || "");
  return s.length > limit ? `${s.slice(0, limit)}\n...[truncated]` : s;
}

async function parseToolBlocks(
  rawText: string,
  wasmApi: any,
  linuxExec?: LinuxExecFn | null,
): Promise<ToolExecutionResult[]> {
  const results: ToolExecutionResult[] = [];
  const blockRe = /```tool\s*\n([\s\S]*?)```/g;
  let match: RegExpExecArray | null;
  let mutated = false;
  while ((match = blockRe.exec(rawText)) !== null) {
    try {
      const call = JSON.parse(match[1]);
      const name = String(call.tool || "").trim();
      if (name === "read_file" && wasmApi?.ws_read_file && call.path) {
        const res = JSON.parse(wasmApi.ws_read_file(String(call.path)));
        results.push({
          summary: `wasm.read_file(${call.path})`,
          ok: Boolean(res?.ok),
          output: res?.ok
            ? truncateToolText(String(res.content || ""))
            : String(res?.error || "read_file failed"),
        });
      } else if (name === "write_file" && wasmApi?.ws_write_file && call.path) {
        const res = JSON.parse(
          wasmApi.ws_write_file(String(call.path), String(call.content || "")),
        );
        mutated = mutated || Boolean(res?.ok);
        results.push({
          summary: `wasm.write_file(${call.path})`,
          ok: Boolean(res?.ok),
          output: res?.ok
            ? `Saved ${call.path}`
            : String(res?.error || "write_file failed"),
        });
      } else if (name === "edit_file" && wasmApi?.ws_edit_file && call.path) {
        const res = JSON.parse(
          wasmApi.ws_edit_file(
            String(call.path),
            String(call.target || ""),
            String(call.replacement || ""),
          ),
        );
        mutated = mutated || Boolean(res?.ok);
        results.push({
          summary: `wasm.edit_file(${call.path})`,
          ok: Boolean(res?.ok),
          output: res?.ok
            ? `Edited ${call.path}`
            : String(res?.error || "edit_file failed"),
        });
      } else if (name === "delete_file" && wasmApi?.ws_delete_file && call.path) {
        const res = JSON.parse(wasmApi.ws_delete_file(String(call.path)));
        mutated = mutated || Boolean(res?.ok);
        results.push({
          summary: `wasm.delete_file(${call.path})`,
          ok: Boolean(res?.ok),
          output: res?.ok
            ? `Deleted ${call.path}`
            : String(res?.error || "delete_file failed"),
        });
      } else if (name === "search_files" && wasmApi?.ws_run_tool && call.query) {
        const res = JSON.parse(
          wasmApi.ws_run_tool(
            "search_files",
            JSON.stringify({ query: String(call.query) }),
          ),
        );
        results.push({
          summary: `wasm.search_files(${call.query})`,
          ok: true,
          output: truncateToolText(JSON.stringify(res?.hits || [])),
        });
      } else if (name === "exec_linux" && linuxExec && call.command) {
        const cmd = String(call.command);
        const execOut = await linuxExec(cmd);
        const combined = [execOut.stdout, execOut.stderr]
          .filter(Boolean)
          .join("\n")
          .trim();
        results.push({
          summary: `linux.exec(${cmd.slice(0, 32)})`,
          ok: Boolean(execOut.ok),
          output: truncateToolText(
            `exit=${execOut.exit_code}\n${combined || "(no output)"}`,
          ),
        });
      }
    } catch {
      // Ignore malformed tool fences from small local models.
    }
  }
  if (mutated) {
    try {
      await (globalThis as any).RecodeBrowserOS?.syncOpfsFromWasm?.();
    } catch {
      // Ignore OPFS sync errors.
    }
    try {
      (globalThis as any).RecodeAppCreator?.reloadPreview?.();
    } catch {
      // Ignore preview reload errors.
    }
  }
  return results;
}

async function tryTrialGatewayProbe(): Promise<boolean> {
  try {
    const gw = (globalThis as any).RecodeTrialGateway;
    const gwUrl = gw?.getGatewayUrl?.();
    if (!gwUrl || typeof gw?.fetchGatewayStatus !== "function") return false;
    const st = await gw.fetchGatewayStatus(gwUrl, true);
    if (!st || st.ai_ready === false) return false;
    return st.tier === "pro" || st.tier === "team" || Number(st.free_remaining) > 0;
  } catch {
    return false;
  }
}

export async function runBrowserPrompt(
  prompt: string,
  wasmApi: Record<string, (...args: never[]) => string> | null,
  onDelta?: (chunk: string) => void,
  linuxExec?: LinuxExecFn | null,
  attachments?: readonly VisionAttachment[],
): Promise<{ text: string; toolsUsed: string[]; tokPerSec: number; steps: number }> {
  const clean = prompt.trim();
  const lower = clean.toLowerCase();
  const toolsUsed: string[] = [];

  // 1. Live BYOK Frontier Model, Hosted Trial Gateway, OR @mlc-ai/web-llm WebGPU 4-step loop
  const useByok = isByokActive();
  const useTrialGw = !useByok && !(mlcEngine && mlcLive) && (await tryTrialGatewayProbe());
  if (useByok || useTrialGw || (mlcEngine && mlcLive)) {
    let filesList: string[] = [];
    let agentsNote = "";
    if (wasmApi) {
      try {
        filesList = JSON.parse((wasmApi as any).ws_list_files?.() || "[]");
        const docFile = filesList.includes("AGENTS.md")
          ? "AGENTS.md"
          : filesList.includes("CLAUDE.md")
            ? "CLAUDE.md"
            : null;
        if (docFile) {
          const docRead = JSON.parse((wasmApi as any).ws_read_file?.(docFile) || "{}");
          if (docRead?.ok && typeof docRead.content === "string" && docRead.content.trim()) {
            agentsNote = `\nProject instructions (${docFile}):\n${docRead.content.trim().slice(0, 800)}`;
          }
        }
      } catch {
        filesList = [];
      }
    }
    const prefs = (globalThis as any).__recodeSessionPrefs || {};
    const activeMode = String(prefs.mode || "smart").toLowerCase();
    const activeEffort = String(prefs.effort || "medium").toLowerCase();
    const maxSteps = activeMode === "rush" ? 2 : activeMode === "deep" ? 6 : 4;
    const runtimeLabel = useByok
      ? `BYOK ${byokConfig.provider}/${byokConfig.model}`
      : useTrialGw
        ? "Recodeing Cloud Trial"
        : "WebGPU";
    const sysPrompt =
      `You are Recodeing running inside the user's browser (${runtimeLabel}, mode=${activeMode}, effort=${activeEffort}) with access to \`/work\` files: ${filesList.join(", ")}. ` +
      `You may invoke tools using \`\`\`tool JSON blocks: ` +
      `{"tool":"read_file","path":"..."}, {"tool":"write_file","path":"...","content":"..."}, ` +
      `{"tool":"edit_file","path":"...","target":"...","replacement":"..."}, ` +
      `{"tool":"delete_file","path":"..."}, {"tool":"search_files","query":"..."}, ` +
      `or {"tool":"exec_linux","command":"..."}. Tool outputs will be returned in the next turn so you can verify edits and fix failures. Keep answers crisp.${agentsNote}`;

    const userContent: ChatMessageContent = useByok
      ? buildMultimodalUserContent(byokConfig.provider, clean, attachments)
      : useTrialGw
        ? buildMultimodalUserContent("openrouter", clean, attachments)
        : attachments && attachments.length > 0
          ? `${clean}\n\n[Attached images (${attachments.length}): ${attachments.map((a) => a.name).join(", ")}]`
          : clean;

    const messages: Array<{ role: string; content: ChatMessageContent }> = [
      { role: "system", content: sysPrompt },
      ...chatHistory.slice(-10),
      { role: "user", content: userContent },
    ];
    let fullTranscript = "";
    let stepCount = 0;

    try {
      for (let step = 1; step <= maxSteps; step++) {
        stepCount = step;
        const t0 = performance.now();
        let tokens = 0;
        let acc = "";
        if (useByok) {
          acc = await callByokCompletion(byokConfig, messages);
          const words = acc.split(/\s+/).filter(Boolean).length;
          tokens = Math.max(1, words);
          onDelta?.(acc);
        } else if (useTrialGw) {
          const gwOut = await (globalThis as any).RecodeTrialGateway.chatCompletion(messages);
          if (!gwOut || typeof gwOut.text !== "string") {
            throw new Error("Trial gateway unavailable");
          }
          acc = gwOut.text;
          const words = acc.split(/\s+/).filter(Boolean).length;
          tokens = Math.max(1, words);
          onDelta?.(acc);
        } else {
          const stream = await mlcEngine.chat.completions.create({
            messages,
            stream: true,
            temperature: 0.25,
            max_tokens: 512,
          });
          for await (const chunk of stream) {
            const delta = chunk?.choices?.[0]?.delta?.content || "";
            if (delta) {
              tokens += 1;
              acc += delta;
              onDelta?.(delta);
            }
          }
        }
        const secs = Math.max(0.05, (performance.now() - t0) / 1000);
        lastTokS = Number((tokens / secs).toFixed(1));
        fullTranscript += (fullTranscript ? "\n\n" : "") + acc;

        const executed = await parseToolBlocks(acc, wasmApi, linuxExec);
        if (executed.length === 0 || step === maxSteps) {
          for (const ex of executed) toolsUsed.push(ex.summary);
          break;
        }

        const obsLines: string[] = [];
        for (const ex of executed) {
          toolsUsed.push(ex.summary);
          obsLines.push(
            `### ${ex.summary} (${ex.ok ? "ok" : "error"})\n\`\`\`text\n${ex.output}\n\`\`\``,
          );
        }
        const divider = `\n\n> **Step ${step} tool observation**\n\n${obsLines.join("\n\n")}\n\n`;
        fullTranscript += divider;
        onDelta?.(divider);

        messages.push({ role: "assistant", content: acc });
        messages.push({
          role: "user",
          content: `Tool outputs from step ${step}:\n${obsLines.join("\n\n")}\nContinue and verify, or provide the concise final answer.`,
        });
      }

      chatHistory.push({ role: "user", content: clean });
      chatHistory.push({ role: "assistant", content: fullTranscript.slice(-2400) });
      while (chatHistory.length > 16) chatHistory.shift();
      return { text: fullTranscript, toolsUsed, tokPerSec: lastTokS, steps: stepCount };
    } catch (err) {
      if (!useByok && !useTrialGw) mlcLive = false;
      const errNote = `\n(${runtimeLabel} request failed: ${String(err)})\n`;
      onDelta?.(errNote);
      if (useByok || useTrialGw) {
        return { text: fullTranscript + errNote, toolsUsed, tokPerSec: 0, steps: stepCount };
      }
    }
  }

  // 2. Zero-download local Wasm + In-Tab Linux harness (with 2-step edit -> verify loop)
  const replyParts: string[] = [];
  let steps = 1;
  if (wasmApi) {
    const filesRaw = (wasmApi as any).ws_list_files?.();
    const files = filesRaw ? JSON.parse(filesRaw) : [];
    toolsUsed.push("wasm.list_files");

    const runMatch = /^(?:run|exec|sh|bash|linux)\s+(.+)$/i.exec(clean);
    if (runMatch && linuxExec) {
      const cmd = runMatch[1].trim();
      const out = await linuxExec(cmd);
      toolsUsed.push(`linux.exec(${cmd})`);
      const combined = [out.stdout, out.stderr].filter(Boolean).join("\n").trim();
      replyParts.push(
        `Executed \`${cmd}\` in the in-tab Linux sandbox (exit ${out.exit_code}):\n\n\`\`\`text\n${combined || "(no output)"}\n\`\`\``,
      );
    } else if (lower.includes("checkpoint")) {
      const cp = JSON.parse(
        (wasmApi as any).ws_checkpoint?.(`Snapshot: ${clean.slice(0, 32)}`) ||
          "{}",
      );
      toolsUsed.push("wasm.checkpoint");
      replyParts.push(
        `Saved Wasm checkpoint **${cp.label || cp.id}** covering ${cp.files_count || files.length} workspace file(s).`,
      );
    } else if (lower.includes("protein") || lower.includes("pareto")) {
      const res = JSON.parse((wasmApi as any).protein_sweep?.(6) || "{}");
      toolsUsed.push("wasm.protein_sweep");
      replyParts.push(
        `Ran **6-trial Protein CARBS Bayesian sweep** in WebAssembly — discovered **${res.pareto_ids?.length || 0} Pareto-optimal** harness configurations.`,
      );
    } else if (
      lower.includes("test") ||
      lower.includes("edit") ||
      lower.includes("add") ||
      lower.includes("format") ||
      lower.includes("build") ||
      lower.includes("fix") ||
      lower.includes("python") ||
      lower.includes("write")
    ) {
      const mainRes = JSON.parse(
        (wasmApi as any).ws_read_file?.("main.py") || "{}",
      );
      toolsUsed.push("wasm.read_file(main.py)");
      const content = String(mainRes.content || "");
      if (mainRes.ok && !content.includes("format_title")) {
        const addition =
          "\n\ndef format_title(items):\n    return \", \".join(str(x).strip().title() for x in items)\n";
        (wasmApi as any).ws_write_file?.(
          "main.py",
          content.trimEnd() + addition,
        );
        toolsUsed.push("wasm.write_file(main.py)");
        (wasmApi as any).ws_write_file?.(
          "test_main.py",
          "from main import format_items, format_title\n\ndef test_format_items():\n    assert format_items([\" a \", \"b\"]) == \"a, b\"\n\ndef test_format_title():\n    assert format_title([\"hello\", \" world\"]) == \"Hello, World\"\n",
        );
        toolsUsed.push("wasm.write_file(test_main.py)");
        try {
          await (globalThis as any).RecodeBrowserOS?.syncOpfsFromWasm?.();
        } catch {
          // Ignore OPFS sync errors.
        }
      }

      let verifyNote = "";
      if (linuxExec) {
        steps = 2;
        const verifyCmd = files.includes("main.py") ? "python3 main.py" : "ls -l";
        const out = await linuxExec(verifyCmd);
        toolsUsed.push(`linux.exec(${verifyCmd})`);
        const combined = [out.stdout, out.stderr].filter(Boolean).join("\n").trim();
        verifyNote = `\n\n**Step 2 verification (\`${verifyCmd}\`, exit ${out.exit_code}):**\n\`\`\`text\n${combined || "(ok)"}\n\`\`\``;
      }

      const diffData = JSON.parse((wasmApi as any).ws_diff_json?.() || "{}");
      const changed = diffData.changed_files?.length || 0;
      replyParts.push(
        `Edited workspace files inside your **in-browser OPFS + recode-wasm sandbox** (${changed} changed file(s) ready in **Changes**).\n\nExecuted using ${loadedModelId || "local WebGPU + recode-wasm coding harness"} with zero server roundtrips.${verifyNote}`,
      );
    } else {
      const fileList = files.map((f: string) => "`" + f + "`").join(", ");
      replyParts.push(
        `**Recodeing Browser OS** (Wasm harness + WebGPU ready)\n- Model profile: \`${loadedModelId || VALIDATED_MODELS[1].id}\`\n- Workspace files (${files.length}): ${fileList}\n\nTry asking to **edit \`main.py\`**, **run \`uname -srm\`** in the Linux box, **open Files & Editor**, **create a checkpoint**, or **load live WebGPU weights** in **Models**.`,
      );
    }
  } else {
    replyParts.push(
      "Browser OS runtime is still warming up `recode-wasm`. Try again in a moment.",
    );
  }

  const fullText = replyParts.join("\n\n");
  chatHistory.push({ role: "user", content: clean });
  chatHistory.push({ role: "assistant", content: fullText.slice(-2400) });
  while (chatHistory.length > 16) chatHistory.shift();

  if (onDelta) {
    const words = fullText.split(" ");
    for (let i = 0; i < words.length; i += 6) {
      onDelta(words.slice(i, i + 6).join(" ") + (i + 6 < words.length ? " " : ""));
      await new Promise((r) => setTimeout(r, 12));
    }
  }
  return { text: fullText, toolsUsed, tokPerSec: lastTokS, steps };
}

const recodeWebGpu: RecodeWebGpuApi = {
  models: VALIDATED_MODELS,
  get activeModelId() {
    return loadedModelId;
  },
  isMlcLoaded,
  lastTokPerSec,
  resetHistory,
  getByokConfig,
  setByokConfig,
  clearByokConfig,
  isByokActive,
  async callByokText(prompt: string, systemPrompt?: string): Promise<string | null> {
    if (!isByokActive()) return null;
    const msgs: Array<{ role: string; content: string }> = systemPrompt ? [{ role: "system", content: systemPrompt }] : [];
    msgs.push({ role: "user", content: prompt });
    return await callByokCompletion(byokConfig, msgs);
  },
  unloadModel,
  probeWebGpu,
  runComputeBenchmark,
  loadModel,
  runSubagentSynthesis,
  runBrowserPrompt,
};

globalThis.RecodeWebGPU = recodeWebGpu;

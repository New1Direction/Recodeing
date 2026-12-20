/**
 * Live Real-Folder Mount (File System Access API `readwrite`) & BYOK / Local Ollama Control
 * for zero-install Browser Studio (`/Recodeing/app/`). Pure DOM APIs, strict CSP safe.
 */

const SKIP_DIRS = new Set([
  ".git",
  "node_modules",
  "target",
  "dist",
  "build",
  ".next",
  ".turbo",
  ".cache",
  "__pycache__",
  ".venv",
]);

let mountedHandle: any = null;
let mountedName = "";
let mountedFilesCount = 0;
let lastDiskSyncAt: string | null = null;

function isSafeRelPath(relPath: string): string[] | null {
  const clean = String(relPath || "").trim().replace(/^\/+/, "");
  if (!clean || clean.length > 512) return null;
  const parts = clean.split("/").filter(Boolean);
  if (parts.length === 0 || parts.some((p) => p === "." || p === ".." || p.includes("\\"))) {
    return null;
  }
  return parts;
}

function isLikelyText(buf: Uint8Array): boolean {
  const limit = Math.min(buf.length, 4096);
  for (let i = 0; i < limit; i++) {
    if (buf[i] === 0) return false;
  }
  return true;
}

export function getMountedFolderInfo() {
  return {
    mounted: Boolean(mountedHandle),
    name: mountedName || null,
    files_count: mountedFilesCount,
    last_synced_at: lastDiskSyncAt,
    supported: typeof (globalThis as any).showDirectoryPicker === "function",
  };
}

export function unmountLocalFolder(): void {
  mountedHandle = null;
  mountedName = "";
  mountedFilesCount = 0;
  lastDiskSyncAt = null;
  refreshToolbarBadge();
}

export async function writeMountedDiskFile(relPath: string, content: string): Promise<boolean> {
  if (!mountedHandle) return false;
  const parts = isSafeRelPath(relPath);
  if (!parts) return false;
  try {
    let dir = mountedHandle;
    for (let i = 0; i < parts.length - 1; i++) {
      dir = await dir.getDirectoryHandle(parts[i], { create: true });
    }
    const fh = await dir.getFileHandle(parts[parts.length - 1], { create: true });
    const writable = await fh.createWritable();
    await writable.write(content);
    await writable.close();
    lastDiskSyncAt = new Date().toISOString();
    refreshToolbarBadge();
    return true;
  } catch {
    return false;
  }
}

export async function deleteMountedDiskFile(relPath: string): Promise<boolean> {
  if (!mountedHandle) return false;
  const parts = isSafeRelPath(relPath);
  if (!parts) return false;
  try {
    let dir = mountedHandle;
    for (let i = 0; i < parts.length - 1; i++) {
      dir = await dir.getDirectoryHandle(parts[i], { create: false });
    }
    await dir.removeEntry(parts[parts.length - 1]);
    lastDiskSyncAt = new Date().toISOString();
    refreshToolbarBadge();
    return true;
  } catch {
    return false;
  }
}

export async function syncAllWasmToMountedDisk(mod: any): Promise<number> {
  if (!mountedHandle || !mod) return 0;
  let paths: string[] = [];
  try {
    paths = JSON.parse(mod.ws_list_files());
  } catch {
    return 0;
  }
  let written = 0;
  for (const p of paths) {
    try {
      const read = JSON.parse(mod.ws_read_file(p));
      if (read?.ok && typeof read.content === "string") {
        if (await writeMountedDiskFile(p, read.content)) written += 1;
      }
    } catch {}
  }
  mountedFilesCount = written;
  refreshToolbarBadge();
  return written;
}

export async function mountRealLocalFolder(
  mod: any,
  syncOpfs: () => Promise<void>,
  setProjectName: (name: string) => void,
): Promise<{ ok: boolean; name?: string; filesCount: number; error?: string }> {
  const picker = (globalThis as any).showDirectoryPicker;
  if (typeof picker !== "function") {
    return {
      ok: false,
      filesCount: 0,
      error: "File System Access API (showDirectoryPicker) requires Chrome, Edge, or Arc.",
    };
  }
  try {
    const handle = await picker({ mode: "readwrite" });
    const collected: Record<string, string> = {};
    let count = 0;
    const walk = async (dir: any, prefix: string): Promise<void> => {
      for await (const [entryName, child] of dir.entries()) {
        if (count >= 200) break;
        if (child.kind === "directory") {
          if (!SKIP_DIRS.has(entryName)) {
            await walk(child, prefix ? `${prefix}/${entryName}` : entryName);
          }
        } else if (child.kind === "file") {
          const f = await child.getFile();
          if (f.size > 256 * 1024) continue;
          const bytes = new Uint8Array(await f.arrayBuffer());
          if (!isLikelyText(bytes)) continue;
          const rel = prefix ? `${prefix}/${entryName}` : entryName;
          collected[rel] = new TextDecoder("utf-8", { fatal: false }).decode(bytes);
          count += 1;
        }
      }
    };
    await walk(handle, "");
    const loaded = JSON.parse(mod.ws_import_files_json(JSON.stringify(collected)));
    if (!loaded?.ok) {
      return { ok: false, filesCount: 0, error: loaded?.error || "Could not load folder into Wasm workspace." };
    }
    mountedHandle = handle;
    mountedName = String(handle.name || "local-folder");
    mountedFilesCount = count;
    lastDiskSyncAt = new Date().toISOString();
    setProjectName(`disk:${mountedName}`);
    await syncOpfs();
    refreshToolbarBadge();
    return { ok: true, name: mountedName, filesCount: count };
  } catch (err: any) {
    return { ok: false, filesCount: 0, error: String(err?.message || err || "Folder mount cancelled.") };
  }
}

export async function trySynthesizeByokAppHtml(title: string, description: string): Promise<string | null> {
  const gpu = (globalThis as any).RecodeWebGPU;
  if (!gpu?.isByokActive?.() || typeof gpu.callByokText !== "function") return null;
  const sys = [
    "You are Recodeing App Studio. Output ONLY a complete, self-contained HTML5 document (<!doctype html>...</html>) with embedded <style> and <script>.",
    "Use dark modern styling, responsive layout, zero external CDN dependencies, and persist state via `window.RecodeDB.collection('items').list()/insert(doc)/update(id, patch)/remove(id)`.",
    "Include `<script src=\"/recode-app-sdk.js\"></script>` in <head>. Do not wrap output in markdown fences.",
  ].join(" ");
  try {
    const raw = await gpu.callByokText(`App Title: ${title}\nGoal: ${description || title}`, sys);
    if (!raw) return null;
    const cleaned = raw.replace(/^```html?\s*/i, "").replace(/```\s*$/i, "").trim();
    return cleaned.toLowerCase().includes("<html") ? cleaned : null;
  } catch {
    return null;
  }
}

let toolbarBtn: HTMLButtonElement | null = null;

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  attrs?: Record<string, string>,
  text?: string,
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (attrs) {
    for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, v);
  }
  if (text !== undefined) node.textContent = text;
  return node;
}

function refreshToolbarBadge(): void {
  if (!toolbarBtn) return;
  const gpu = (globalThis as any).RecodeWebGPU;
  const byok = gpu?.getByokConfig?.();
  const aiActive = Boolean(gpu?.isByokActive?.());
  const folderLabel = mountedHandle ? `${mountedName} (Live Disk)` : "Open Local Folder";
  const aiLabel = aiActive ? `${byok.provider}` : "Connect AI";
  const rcIcon = (globalThis as any).rcIcon;
  if (typeof rcIcon === "function" && typeof toolbarBtn.replaceChildren === "function") {
    const sep = document.createTextNode(" · ");
    const s1 = document.createElement("span");
    s1.textContent = folderLabel;
    const s2 = document.createElement("span");
    s2.textContent = aiLabel;
    toolbarBtn.replaceChildren(rcIcon("folder", 13), s1, sep, rcIcon(aiActive ? "bolt" : "key", 13), s2);
    toolbarBtn.style.display = "inline-flex";
    toolbarBtn.style.alignItems = "center";
    toolbarBtn.style.gap = "6px";
  } else {
    toolbarBtn.textContent = `${folderLabel} · ${aiLabel}`;
  }
}

function openLiveBridgeModal(): void {
  document.getElementById("recode-browser-live-modal")?.remove();
  const backdrop = el("div", {
    id: "recode-browser-live-modal",
    style:
      "position:fixed;inset:0;z-index:9999;background:rgba(4,8,6,0.72);backdrop-filter:blur(6px);display:flex;align-items:center;justify-content:center;padding:16px;",
  });
  const card = el("div", {
    style:
      "width:min(540px,100%);background:#0f1512;border:1px solid rgba(110,231,183,0.28);border-radius:14px;padding:20px;color:#ecfdf5;font-family:system-ui,-apple-system,sans-serif;box-shadow:0 24px 60px rgba(0,0,0,0.55);",
  });

  const head = el("div", { style: "display:flex;justify-content:space-between;align-items:center;margin-bottom:10px;" });
  head.append(
    el("strong", { style: "font-size:16px;" }, "Zero-Install Real Folder & Live BYOK AI"),
  );
  const closeBtn = el("button", {
    type: "button",
    style: "background:transparent;border:1px solid rgba(255,255,255,0.18);color:#d1fae5;border-radius:8px;padding:4px 10px;cursor:pointer;",
  }, "Close");
  closeBtn.onclick = () => backdrop.remove();
  head.append(closeBtn);
  card.append(head);

  card.append(
    el(
      "p",
      { style: "margin:0 0 14px;font-size:12.5px;color:#a7f3d0;opacity:0.86;line-height:1.45;" },
      "Mount a real folder on your laptop (read/write) and connect your own API key or local Ollama (127.0.0.1:11434). Keys stay in browser sessionStorage and never touch a Recodeing server.",
    ),
  );

  // Section 1: Real Local Folder
  const folderBox = el("div", {
    style: "border:1px solid rgba(255,255,255,0.12);border-radius:10px;padding:12px;margin-bottom:14px;background:rgba(255,255,255,0.03);",
  });
  const folderStatus = el("div", { style: "font-size:12.5px;margin-bottom:8px;" });
  const renderFolderStatus = () => {
    const info = getMountedFolderInfo();
    folderStatus.textContent = info.mounted
      ? `Mounted read/write folder: ${info.name} (${info.files_count} files · edits write directly to disk)`
      : info.supported
        ? "No local disk folder mounted yet (currently using sandboxed browser OPFS)."
        : "Your browser hides showDirectoryPicker — use Chrome, Edge, or Arc for direct disk write-back.";
  };
  renderFolderStatus();

  const folderBtns = el("div", { style: "display:flex;gap:8px;flex-wrap:wrap;" });
  const mountBtn = el("button", {
    type: "button",
    style: "background:#10b981;color:#04130c;border:none;border-radius:8px;padding:7px 12px;font-weight:600;font-size:12.5px;cursor:pointer;display:inline-flex;align-items:center;gap:6px;",
  }, "Mount Local Folder (Read/Write)");
  const rcIconFn = (globalThis as any).rcIcon;
  if (typeof rcIconFn === "function") {
    const lbl = el("span", undefined, "Mount Local Folder (Read/Write)");
    mountBtn.replaceChildren(rcIconFn("folder", 14), lbl);
  }
  mountBtn.onclick = async () => {
    const res = await fetch("/api/browser/disk-folder", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ action: "mount" }),
    }).then((r) => r.json());
    if (!res?.ok && res?.error) folderStatus.textContent = `Error: ${res.error}`;
    else renderFolderStatus();
  };
  const syncBtn = el("button", {
    type: "button",
    style: "background:rgba(255,255,255,0.08);color:#ecfdf5;border:1px solid rgba(255,255,255,0.16);border-radius:8px;padding:7px 12px;font-size:12.5px;cursor:pointer;",
  }, "Sync Workspace → Disk");
  syncBtn.onclick = async () => {
    const res = await fetch("/api/browser/disk-folder", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ action: "sync" }),
    }).then((r) => r.json());
    folderStatus.textContent = res?.ok
      ? `Synced ${res.written} file(s) back to ${mountedName}.`
      : "Mount a local folder first.";
  };
  folderBtns.append(mountBtn, syncBtn);
  folderBox.append(folderStatus, folderBtns);
  card.append(folderBox);

  // Section 2: BYOK / Local Ollama
  const gpu = (globalThis as any).RecodeWebGPU;
  const cur = gpu?.getByokConfig?.() || { provider: "gemini", model: "gemini-2.5-flash", apiKey: "", persistLocal: false };
  const aiBox = el("div", {
    style: "border:1px solid rgba(255,255,255,0.12);border-radius:10px;padding:12px;background:rgba(255,255,255,0.03);display:flex;flex-direction:column;gap:8px;",
  });
  const provSel = el("select", {
    style: "background:#09100d;color:#ecfdf5;border:1px solid rgba(255,255,255,0.2);border-radius:7px;padding:7px;font-size:12.5px;",
  });
  const presets: Array<[string, string, string]> = [
    ["gemini", "Google Gemini (Direct Browser CORS)", "gemini-2.5-flash"],
    ["openrouter", "OpenRouter (Claude / GPT / DeepSeek / Qwen)", "anthropic/claude-sonnet-4"],
    ["anthropic", "Anthropic Claude (Direct Browser Access)", "claude-sonnet-4-20250514"],
    ["openai", "OpenAI API", "gpt-4.1-mini"],
    ["ollama", "Local Ollama (http://127.0.0.1:11434 · No API Key)", "qwen3:8b"],
  ];
  for (const [val, label] of presets) {
    const opt = el("option", { value: val }, label);
    if (cur.provider === val) opt.selected = true;
    provSel.append(opt);
  }
  const modelIn = el("input", {
    type: "text",
    value: cur.model || "gemini-2.5-flash",
    placeholder: "Model ID (e.g. gemini-2.5-flash, qwen3:8b)",
    style: "background:#09100d;color:#ecfdf5;border:1px solid rgba(255,255,255,0.2);border-radius:7px;padding:7px;font-size:12.5px;",
  });
  provSel.onchange = () => {
    const found = presets.find((p) => p[0] === provSel.value);
    if (found) modelIn.value = found[2];
  };
  const keyIn = el("input", {
    type: "password",
    value: cur.apiKey || "",
    placeholder: "API key (stored in sessionStorage only; leave blank for Local Ollama)",
    style: "background:#09100d;color:#ecfdf5;border:1px solid rgba(255,255,255,0.2);border-radius:7px;padding:7px;font-size:12.5px;",
  });
  const aiMsg = el("div", { style: "font-size:12px;color:#6ee7b7;" });
  const aiBtns = el("div", { style: "display:flex;gap:8px;" });
  const saveAiBtn = el("button", {
    type: "button",
    style: "background:#10b981;color:#04130c;border:none;border-radius:8px;padding:7px 14px;font-weight:600;font-size:12.5px;cursor:pointer;",
  }, "Connect Live Model");
  saveAiBtn.onclick = () => {
    if (!gpu?.setByokConfig) return;
    const saved = gpu.setByokConfig({
      enabled: true,
      provider: provSel.value,
      model: modelIn.value.trim(),
      apiKey: keyIn.value.trim(),
      persistLocal: false,
    });
    refreshToolbarBadge();
    aiMsg.textContent = saved.enabled
      ? `Connected ${saved.provider} (${saved.model}) in sessionStorage.`
      : "Enter an API key (or choose Local Ollama).";
  };
  const clearAiBtn = el("button", {
    type: "button",
    style: "background:transparent;color:#fca5a5;border:1px solid rgba(252,165,165,0.3);border-radius:8px;padding:7px 12px;font-size:12.5px;cursor:pointer;",
  }, "Disconnect");
  clearAiBtn.onclick = () => {
    gpu?.clearByokConfig?.();
    keyIn.value = "";
    refreshToolbarBadge();
    aiMsg.textContent = "Cleared sessionStorage credentials.";
  };
  aiBtns.append(saveAiBtn, clearAiBtn);
  aiBox.append(provSel, modelIn, keyIn, aiBtns, aiMsg);
  card.append(aiBox);

  backdrop.append(card);
  backdrop.addEventListener("click", (ev) => {
    if (ev.target === backdrop) backdrop.remove();
  });
  document.body.append(backdrop);
}

export function mountBrowserStudioLiveToolbar(): void {
  if (typeof document === "undefined") return;
  const attach = () => {
    if (document.getElementById("recode-browser-live-btn")) return;
    const btn = el("button", {
      id: "recode-browser-live-btn",
      type: "button",
      title: "Mount a real local folder (read/write) or connect BYOK / Local Ollama",
      style:
        "position:fixed;bottom:14px;right:14px;z-index:900;background:rgba(15,23,19,0.92);color:#a7f3d0;border:1px solid rgba(16,185,129,0.42);border-radius:999px;padding:6px 13px;font-size:12px;font-weight:600;cursor:pointer;box-shadow:0 8px 24px rgba(0,0,0,0.38);backdrop-filter:blur(8px);",
    });
    btn.onclick = openLiveBridgeModal;
    toolbarBtn = btn;
    refreshToolbarBadge();
    document.body.append(btn);
  };
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", attach, { once: true });
  } else {
    attach();
  }
}

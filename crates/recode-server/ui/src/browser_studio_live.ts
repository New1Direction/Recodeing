/**
 * The browser version of the page (`/Recodeing/app/`) works in a folder of the computer when somebody opens one (File
 * System Access API), and answers with a model when somebody gives it a key. Both are set in one sheet.
 */

import { FIRST_MODELS } from "./browser_key";
import type { ByokProvider } from "./browser_key";

// The sheet and its parts come from dashboard.js, which is there by the time somebody presses the button.
declare function openSheet(title: string, content: Node): void;
declare function closeSheet(): void;
declare function sheetForm(fields: Node[], action: string, work: () => Promise<void>): HTMLFormElement;
declare function sheetField(name: string, field: Node, note?: string): HTMLElement;
declare function textField(more?: Record<string, unknown>): HTMLInputElement;
declare function choiceField(choices: ReadonlyArray<readonly [string, string]>, chosen?: string): HTMLSelectElement;
declare function partOf(tag: string, className: string, ...content: Array<Node | string>): HTMLElement;
declare function showMagicToast(title: string, detail: string, tone?: string): void;

const MOST_FILES = 200;
const LARGEST_FILE = 256 * 1024;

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
/** Files that are not in the folder as they are here, because the browser did not let the page write them. */
const notWritten = new Set<string>();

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
  notWritten.clear();
  nameButton();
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
    notWritten.delete(relPath);
    return true;
  } catch {
    notWritten.add(relPath);
    return false;
  } finally {
    nameButton();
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
    notWritten.delete(relPath);
    return true;
  } catch (err: any) {
    // A file that never was in the folder is gone from it as well.
    if (err?.name === "NotFoundError") notWritten.delete(relPath);
    else notWritten.add(relPath);
    return false;
  } finally {
    nameButton();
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
  return written;
}

export async function mountRealLocalFolder(
  mod: any,
  syncOpfs: () => Promise<void>,
  setProjectName: (name: string) => void,
): Promise<{ ok: boolean; name?: string; filesCount: number; error?: string; cancelled?: boolean }> {
  const picker = (globalThis as any).showDirectoryPicker;
  if (typeof picker !== "function") {
    return { ok: false, filesCount: 0, error: CANNOT_OPEN };
  }
  try {
    const handle = await picker({ mode: "readwrite" });
    const collected: Record<string, string> = {};
    let count = 0;
    const walk = async (dir: any, prefix: string): Promise<void> => {
      for await (const [entryName, child] of dir.entries()) {
        if (count >= MOST_FILES) break;
        if (child.kind === "directory") {
          if (!SKIP_DIRS.has(entryName)) {
            await walk(child, prefix ? `${prefix}/${entryName}` : entryName);
          }
        } else if (child.kind === "file") {
          const f = await child.getFile();
          if (f.size > LARGEST_FILE) continue;
          const bytes = new Uint8Array(await f.arrayBuffer());
          if (!isLikelyText(bytes)) continue;
          const rel = prefix ? `${prefix}/${entryName}` : entryName;
          collected[rel] = new TextDecoder("utf-8", { fatal: false }).decode(bytes);
          count += 1;
        }
      }
    };
    await walk(handle, "");
    const loaded = JSON.parse(mod.ws_replace_workspace(JSON.stringify(collected)));
    if (!loaded?.ok) {
      return { ok: false, filesCount: 0, error: loaded?.error || "The files of the folder could not be read." };
    }
    mountedHandle = handle;
    mountedName = String(handle.name || "local-folder");
    mountedFilesCount = count;
    lastDiskSyncAt = new Date().toISOString();
    notWritten.clear();
    setProjectName(`disk:${mountedName}`);
    await syncOpfs();
    nameButton();
    return { ok: true, name: mountedName, filesCount: count };
  } catch (err: any) {
    const cancelled = err?.name === "AbortError";
    return { ok: false, filesCount: 0, cancelled, error: cancelled ? "No folder was chosen." : `The folder was not opened. ${err?.message || err}` };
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

const CANNOT_OPEN = "This browser cannot open a folder of the computer. Chrome, Edge and Arc can.";

const COMPANIES: ReadonlyArray<readonly [ByokProvider, string]> = [
  ["gemini", "Google Gemini"],
  ["openrouter", "OpenRouter, for the models of many companies"],
  ["anthropic", "Anthropic"],
  ["openai", "OpenAI"],
  ["ollama", "Ollama on this computer"],
];

let corner: HTMLButtonElement | null = null;

/** The button at the bottom says what is open and connected, and when the folder does not have all that was written. */
function nameButton(): void {
  if (!corner) return;
  const gpu = (globalThis as any).RecodeWebGPU;
  const company = gpu?.isByokActive?.() ? COMPANIES.find(([id]) => id === gpu.getByokConfig().provider)?.[1].split(",")[0] : "";
  const count = notWritten.size;
  const missing = count === 0 ? "" : count === 1 ? "1 file is not written" : `${count} files are not written`;
  const state = [mountedName, company, missing].filter(Boolean).join(", ");
  corner.textContent = state ? `Folder and model: ${state}` : "Folder and model";
}

/** The folder: what is open, and what the page may do with it. `form` shows what went wrong. */
function folderPart(form: () => HTMLFormElement): HTMLElement {
  const about = partOf("p", "");
  const act = (name: string, action: string) => {
    const button = partOf("button", "button btn-xs", name) as HTMLButtonElement;
    button.type = "button";
    button.addEventListener("click", async () => {
      const wrong = form().querySelector("[role=alert]") as HTMLElement;
      wrong.hidden = true;
      button.disabled = true;
      try {
        const reply = await fetch("/api/browser/disk-folder", {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ action }),
        });
        const said = await reply.json();
        if (!reply.ok && !said.cancelled) throw new Error(said.error);
      } catch (error: any) {
        wrong.textContent = error.message;
        wrong.hidden = false;
      } finally {
        button.disabled = false;
        show();
      }
    });
    return button;
  };
  const open = act("Open a folder", "mount");
  const again = act("Write all files again", "sync");
  const show = () => {
    const info = getMountedFolderInfo();
    open.hidden = !info.supported;
    open.textContent = info.mounted ? "Open another folder" : "Open a folder";
    again.hidden = !info.mounted;
    const lost = [...notWritten].join(", ");
    about.textContent = info.mounted
      ? `${info.name} is open, with ${info.files_count} files. What changes here is written into the folder at once.${lost ? ` Not written to the folder: ${lost}.` : ""}`
      : info.supported
        ? "What you make stays in this browser. In a folder of the computer, it is written into its files at once."
        : `${CANNOT_OPEN} What you make stays in this one.`;
  };
  show();
  const limits = partOf("small", "", `Up to ${MOST_FILES} text files are opened, each up to ${LARGEST_FILE / 1024} KB. Folders like node_modules and .git are left out.`);
  return partOf("div", "orch-field", partOf("span", "", "Folder"), about, limits, partOf("div", "rebot-card-actions", open, again));
}

function openFolderAndModel(): void {
  const gpu = (globalThis as any).RecodeWebGPU;
  const now = gpu?.getByokConfig?.() || { provider: "gemini", model: FIRST_MODELS.gemini, apiKey: "" };
  const company = choiceField(COMPANIES, now.provider);
  const model = textField({ value: now.model || FIRST_MODELS.gemini });
  const key = textField({ type: "password", value: now.apiKey || "", autocomplete: "off" });
  const keyField = sheetField("Key", key, "It stays in this tab and is gone when you close it. It goes only to this company, which charges you for what you use.");
  const local = partOf("small", "", `No key is needed. Ollama refuses this page until it is started with OLLAMA_ORIGINS=${location.origin}`);
  const show = () => {
    keyField.hidden = company.value === "ollama";
    local.hidden = !keyField.hidden;
  };
  company.addEventListener("change", () => {
    const isSame = company.value === now.provider;
    model.value = isSame && now.model ? now.model : FIRST_MODELS[company.value as ByokProvider];
    // The key of one company is not for another.
    key.value = isSame ? now.apiKey || "" : "";
    show();
  });
  show();

  const form = sheetForm(
    [folderPart(() => form), sheetField("Company", company), sheetField("Model", model), keyField, local],
    "Connect the model",
    async () => {
      if (!gpu?.setByokConfig) throw new Error("The part of the page that talks to models did not load. Reload the page.");
      if (company.value !== "ollama" && !key.value.trim()) throw new Error("Paste the key of this company first.");
      const saved = gpu.setByokConfig({
        enabled: true,
        provider: company.value,
        model: model.value.trim(),
        apiKey: key.value.trim(),
        persistLocal: false,
      });
      nameButton();
      closeSheet();
      showMagicToast("Model connected", `${saved.model} answers in the chat now.`, "ok");
    },
  );
  if (gpu?.isByokActive?.()) {
    const end = partOf("button", "button", "Disconnect") as HTMLButtonElement;
    end.type = "button";
    end.addEventListener("click", () => {
      gpu.clearByokConfig();
      nameButton();
      closeSheet();
      showMagicToast("Model disconnected", "Its key is gone from this tab.", "ok");
    });
    form.lastElementChild!.prepend(end);
  }
  openSheet("Folder and model", form);
}

export function mountBrowserStudioLiveToolbar(): void {
  if (typeof document === "undefined") return;
  const attach = () => {
    if (document.getElementById("recode-browser-live-btn")) return;
    corner = document.createElement("button");
    corner.id = "recode-browser-live-btn";
    corner.type = "button";
    corner.className = "button browser-setup";
    corner.title = "Work in a folder of this computer, and connect a model with your key";
    corner.addEventListener("click", openFolderAndModel);
    nameButton();
    document.body.append(corner);
  };
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", attach, { once: true });
  } else {
    attach();
  }
}

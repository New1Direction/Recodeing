
// ---------- WebGPU Local Brain & recode-wasm Runtime ----------
async function refreshWebGpuAndWasmUi() {
  const sel = ui["webgpu-model-select"];
  if (sel && window.RecodeWebGPU?.models && sel.options.length === 0) {
    for (const m of window.RecodeWebGPU.models) {
      const opt = document.createElement("option");
      opt.value = m.id;
      opt.textContent = m.label;
      sel.append(opt);
    }
    sel.value = "Qwen2.5-Coder-1.5B-Instruct-q4f16_1-MLC";
  }

  if (window.RecodeWebGPU) {
    const hw = await window.RecodeWebGPU.probeWebGpu();
    if (ui["webgpu-status-badge"]) {
      ui["webgpu-status-badge"].textContent = hw.supported ? "Possible here" : "Not possible here";
    }
    if (ui["webgpu-adapter-info"]) {
      ui["webgpu-adapter-info"].textContent = hw.supported
        ? `It runs on the graphics card of this computer, ${safe(hw.deviceName)}. No provider is asked.`
        : `${safe(hw.reason)}.`;
    }
  }

  if (window.RecodeBrowserOS) {
    const st = await window.RecodeBrowserOS.getStatus();
    if (ui["wasm-runtime-badge"]) {
      ui["wasm-runtime-badge"].textContent = st.wasmLoaded
        ? filesHere(st.workspaceFiles.length)
        : "Not started";
    }
  }
  refreshByokUi();
}

const filesHere = (count) => `${count} ${count === 1 ? "file" : "files"} in this browser`;

const COMPANIES = { openrouter: "OpenRouter", anthropic: "Anthropic", openai: "OpenAI", gemini: "Google", ollama: "Ollama" };
const companyName = (id) => COMPANIES[id] ?? safe(id);

function refreshByokUi() {
  const cfg = window.RecodeWebGPU?.getByokConfig?.();
  if (!cfg) return;
  if (ui["byok-provider"]) ui["byok-provider"].value = cfg.provider || "openrouter";
  if (ui["byok-model"] && !ui["byok-model"].matches(":focus")) {
    ui["byok-model"].value = cfg.model || "";
  }
  if (ui["byok-key"] && !ui["byok-key"].matches(":focus")) {
    ui["byok-key"].value = cfg.apiKey || "";
  }
  if (ui["byok-persist"]) ui["byok-persist"].checked = Boolean(cfg.persistLocal);
  if (ui["byok-status-badge"]) {
    ui["byok-status-badge"].textContent = cfg.enabled ? companyName(cfg.provider) : "Off";
  }
}

ui["byok-provider"]?.addEventListener("change", () => {
  const prov = ui["byok-provider"]?.value || "openrouter";
  const kept = window.RecodeWebGPU?.getByokConfig?.();
  const isKept = kept?.provider === prov;
  // A key is for one company, and must not go to another one.
  if (ui["byok-key"]) ui["byok-key"].value = isKept ? kept.apiKey || "" : "";
  if (ui["byok-model"]) ui["byok-model"].value = (isKept && kept.model) || window.RecodeWebGPU?.firstByokModel?.(prov) || "";
});

ui["byok-save-btn"]?.addEventListener("click", () => {
  if (!window.RecodeWebGPU?.setByokConfig) return;
  const prov = ui["byok-provider"]?.value || "openrouter";
  const model = safe(ui["byok-model"]?.value || "").trim();
  const apiKey = String(ui["byok-key"]?.value || "").trim();
  const persistLocal = Boolean(ui["byok-persist"]?.checked);
  if (!apiKey) {
    setBanner(ui["webgpu-feedback"], `Write the key for ${companyName(prov)} first.`, "error");
    return;
  }
  const saved = window.RecodeWebGPU.setByokConfig({
    enabled: true,
    provider: prov,
    model,
    apiKey,
    persistLocal,
  });
  refreshByokUi();
  setBanner(
    ui["webgpu-feedback"],
    `${safe(saved.model)} from ${companyName(saved.provider)} answers from now on. The key is ${persistLocal ? "kept in this browser" : "forgotten when you close the browser"}.`,
    "ok",
  );
});

ui["byok-clear-btn"]?.addEventListener("click", () => {
  window.RecodeWebGPU?.clearByokConfig?.();
  if (ui["byok-key"]) ui["byok-key"].value = "";
  refreshByokUi();
  setBanner(ui["webgpu-feedback"], "The key is forgotten.", "ok");
});

async function runWebGpuBenchUi() {
  if (!window.RecodeWebGPU) return;
  setBanner(ui["webgpu-feedback"], "The graphics card calculates something as a test…");
  const res = await window.RecodeWebGPU.runComputeBenchmark();
  setBanner(ui["webgpu-feedback"], safe(res.message), res.ok ? "ok" : "error");
}

async function loadWebGpuModelUi() {
  if (!window.RecodeWebGPU) return;
  const modelId = ui["webgpu-model-select"]?.value || "Qwen2.5-Coder-1.5B-Instruct-q4f16_1-MLC";
  if (ui["webgpu-progress-wrap"]) ui["webgpu-progress-wrap"].hidden = false;
  if (ui["webgpu-progress-bar"]) ui["webgpu-progress-bar"].style.width = "4%";
  if (ui["webgpu-load-btn"]) ui["webgpu-load-btn"].disabled = true;
  try {
    const res = await window.RecodeWebGPU.loadModel(
      modelId,
      (msg) => {
        setBanner(ui["webgpu-feedback"], safe(msg));
      },
      (pct, _txt) => {
        if (ui["webgpu-progress-bar"]) {
          ui["webgpu-progress-bar"].style.width = `${Math.max(4, Math.min(100, pct))}%`;
        }
      },
    );
    setBanner(ui["webgpu-feedback"], safe(res.message), res.ok ? "ok" : "error");
    if (ui["webgpu-status-badge"] && res.mlcLive) {
      ui["webgpu-status-badge"].textContent = "Loaded";
    }
  } finally {
    if (ui["webgpu-load-btn"]) ui["webgpu-load-btn"].disabled = false;
  }
}

async function exportBrowserZipUi() {
  if (!window.RecodeBrowserOS) return;
  try {
    const res = await window.RecodeBrowserOS.exportWorkspaceZip();
    setBanner(ui["workspace-feedback"], `recodeing-workspace.zip is in your downloads, with ${res.filesCount} ${res.filesCount === 1 ? "file" : "files"}.`, "ok");
  } catch (err) {
    setBanner(ui["workspace-feedback"], safe(err?.message || "The files could not be packed."), "error");
  }
}

async function verifyWasmUi() {
  if (!window.RecodeBrowserOS) return;
  const st = await window.RecodeBrowserOS.getStatus();
  if (ui["wasm-runtime-badge"]) {
    ui["wasm-runtime-badge"].textContent = st.wasmLoaded
      ? filesHere(st.workspaceFiles.length)
      : "Did not start";
  }
  setBanner(
    ui["webgpu-feedback"],
    st.wasmLoaded
      ? `Recodeing's own code runs in this browser (${safe(st.wasmVersion)}). ${st.opfsSupported ? "Your files stay here when you close the page." : "This browser cannot keep your files: download them before you close the page."}`
      : "Recodeing's own code did not start in this browser: recode_wasm_bg.wasm could not be loaded.",
    st.wasmLoaded ? "ok" : "error",
  );
}

ui["webgpu-bench-btn"]?.addEventListener("click", () => void runWebGpuBenchUi());
ui["webgpu-load-btn"]?.addEventListener("click", () => void loadWebGpuModelUi());
ui["wasm-check-btn"]?.addEventListener("click", () => void verifyWasmUi());
ui["export-zip-btn"]?.addEventListener("click", () => void exportBrowserZipUi());

// ---------- Native CLI Install Copy & Sandbox Advanced Settings Hydration ----------
try {
  const savedDistro = window.localStorage?.getItem("recode.unkernel.distroUrl") || "";
  const savedWisp = window.localStorage?.getItem("recode.unkernel.wispUrl") || "";
  if (ui["sandbox-distro-url"] && savedDistro) ui["sandbox-distro-url"].value = savedDistro;
  if (ui["sandbox-wisp-url"] && savedWisp) ui["sandbox-wisp-url"].value = savedWisp;
} catch {
  // Ignore localStorage restrictions.
}

ui["copy-install-cmd-btn"]?.addEventListener("click", async () => {
  const cmd = ui["native-install-cmd"]?.textContent?.trim() ||
    "curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh";
  try {
    await navigator.clipboard?.writeText(cmd);
    if (ui["copy-install-cmd-btn"]) {
      ui["copy-install-cmd-btn"].textContent = "Copied";
      setTimeout(() => {
        if (ui["copy-install-cmd-btn"]) ui["copy-install-cmd-btn"].textContent = "Copy";
      }, 1600);
    }
  } catch {
    setBanner(ui["webgpu-feedback"], cmd, "ok");
  }
});

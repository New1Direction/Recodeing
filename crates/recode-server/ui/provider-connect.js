"use strict";
// 1-Click Provider Connection Check (live latency ping), Browser CLI Sign-In Launcher,
// and Local Ollama Model Pull bar inside the Models modal. Pure DOM construction only.
(() => {
  const token = () => {
    try { return sessionStorage.getItem("recode-session-token") || ""; } catch { return ""; }
  };

  async function api(method, path, body) {
    const headers = {};
    const tok = token();
    if (tok) headers.Authorization = `Bearer ${tok}`;
    if (body !== undefined) headers["Content-Type"] = "application/json";
    const res = await fetch(path, {
      method,
      credentials: "same-origin",
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.message || data.error || `HTTP ${res.status}`);
    return data;
  }

  function make(tag, cls, text) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text !== undefined && text !== null) el.textContent = String(text);
    return el;
  }

  function icoBtn(iconName, label, cls, onClick, title) {
    const b = make("button", cls || "mp-btn", label);
    b.type = "button";
    if (title) b.title = title;
    if (typeof globalThis.rcSetIconText === "function") {
      globalThis.rcSetIconText(b, iconName, label, 13);
    }
    if (onClick) b.addEventListener("click", () => onClick(b));
    return b;
  }

  function setIco(el, iconName, label, size = 13) {
    if (typeof globalThis.rcSetIconText === "function") {
      return globalThis.rcSetIconText(el, iconName, label, size);
    }
    el.textContent = label;
    return el;
  }

  let panelDeps = null;
  let barEl = null;
  let pingBadgeEl = null;
  let ollamaSelEl = null;
  let ollamaStatusEl = null;

  function selectedLeadProvider() {
    const sel = document.getElementById("orch-lead-select");
    const raw = String(sel?.value || "");
    if (raw.includes("::")) return raw.split("::")[0];
    return "";
  }

  async function runConnectionPing(btn) {
    if (!pingBadgeEl) return;
    if (btn) btn.disabled = true;
    pingBadgeEl.className = "rc-mcp-pill";
    pingBadgeEl.textContent = "Checking...";
    try {
      const provider = selectedLeadProvider();
      const res = await api("POST", "/api/providers/ping", provider ? { provider } : {});
      if (res.ok) {
        pingBadgeEl.className = "rc-mcp-pill ok";
        pingBadgeEl.textContent = `${res.latency_ms} ms · ${res.detail || "Ready"}`;
      } else {
        pingBadgeEl.className = "rc-mcp-pill warn";
        pingBadgeEl.textContent = res.detail || "Not connected";
      }
    } catch (e) {
      pingBadgeEl.className = "rc-mcp-pill warn";
      pingBadgeEl.textContent = e.message;
    } finally {
      if (btn) btn.disabled = false;
    }
  }

  async function launchCliSignIn(providerId, btn) {
    if (btn) btn.disabled = true;
    try {
      const res = await api("POST", "/api/providers/cli-auth/launch", { provider: providerId });
      panelDeps?.feedback?.(res.message || "Opened browser sign-in.", "ok");
      const row = document.querySelector(`#providers-list details[data-provider="${providerId}"]`);
      if (row) row.open = true;
    } catch (e) {
      panelDeps?.feedback?.(e.message, "error");
    } finally {
      if (btn) btn.disabled = false;
    }
  }

  async function pullOllamaModel(btn) {
    if (!ollamaSelEl) return;
    const model = String(ollamaSelEl.value || "").trim();
    if (!model) return;
    if (btn) {
      btn.disabled = true;
      setIco(btn, "refresh", "Pulling...", 12);
    }
    try {
      await api("POST", "/api/providers/ollama-pull", { model });
      panelDeps?.feedback?.(`Local model ${model} is ready in Lead Model.`, "ok");
      await refreshReadiness();
      await panelDeps?.reload?.();
    } catch (e) {
      panelDeps?.feedback?.(e.message, "error");
    } finally {
      if (btn) {
        btn.disabled = false;
        setIco(btn, "plug", "Pull Local", 12);
      }
    }
  }

  async function refreshReadiness() {
    if (globalThis.RecodeBrowserOS?.isStandalone?.()) return;
    mountConnectBar();
    try {
      const info = await api("GET", "/api/providers/readiness");
      if (ollamaStatusEl) {
        ollamaStatusEl.className = info.ollama_running ? "rc-mcp-pill ok" : "rc-mcp-pill";
        ollamaStatusEl.textContent = info.ollama_running
          ? `Ollama live (${(info.ollama_models || []).length})`
          : "Ollama offline";
      }
      if (ollamaSelEl) {
        const current = ollamaSelEl.value;
        ollamaSelEl.replaceChildren();
        const tags = [
          ...(Array.isArray(info.ollama_models) ? info.ollama_models : []),
          ...(Array.isArray(info.recommended_ollama_models) ? info.recommended_ollama_models : []),
        ];
        const seen = new Set();
        for (const tag of tags) {
          if (!tag || seen.has(tag)) continue;
          seen.add(tag);
          const installed = Array.isArray(info.ollama_models) && info.ollama_models.includes(tag);
          const opt = make("option", null, installed ? `${tag} (installed)` : tag);
          opt.value = tag;
          ollamaSelEl.append(opt);
        }
        if (current && seen.has(current)) ollamaSelEl.value = current;
      }
    } catch {}
  }

  function mountConnectBar() {
    if (barEl) return;
    const modal = document.getElementById("models-modal");
    const accountsHeading = document.getElementById("mp-accounts-label");
    const accountsSection = accountsHeading?.closest("section");
    if (!modal || !accountsSection) return;

    barEl = make("section", "mp-section rc-provider-connect-bar");
    barEl.id = "rc-provider-connect-bar";
    barEl.dataset.mode = "server";

    const headRow = make("div", "rc-conn-head-row");
    const leftTitle = make("span", "mp-field-label", "Connection & 1-Click Setup");
    pingBadgeEl = make("span", "rc-mcp-pill", "Untested");
    pingBadgeEl.id = "rc-conn-ping-status";
    const testBtn = icoBtn("bolt", "Test Connection", "mp-btn", (b) => {
      void runConnectionPing(b);
    }, "Verify live credentials and measure latency to the active Lead model provider");
    testBtn.id = "rc-conn-ping-btn";
    headRow.append(leftTitle, pingBadgeEl, testBtn);

    const quickRow = make("div", "rc-conn-quick-row");
    const claudeBtn = icoBtn("key", "Claude Sign-In", "mp-btn", (b) => {
      void launchCliSignIn("claude-agent", b);
    }, "Open Claude Code browser sign-in in one click");
    const geminiBtn = icoBtn("key", "Gemini Sign-In", "mp-btn", (b) => {
      void launchCliSignIn("gemini-agent", b);
    }, "Open Gemini Google sign-in in one click");

    ollamaStatusEl = make("span", "rc-mcp-pill", "Ollama");
    ollamaSelEl = make("select", "mp-input rc-ollama-select");
    ollamaSelEl.setAttribute("data-native", "true");
    ollamaSelEl.setAttribute("aria-label", "Local Ollama model to pull or register");
    for (const tag of ["qwen2.5-coder:7b", "qwen3:8b", "llama3.2:3b"]) {
      const opt = make("option", null, tag);
      opt.value = tag;
      ollamaSelEl.append(opt);
    }
    const pullBtn = icoBtn("plug", "Pull Local", "mp-btn", (b) => {
      void pullOllamaModel(b);
    }, "Pull or register this Ollama model on 127.0.0.1:11434 and add it to Lead Model");
    pullBtn.id = "rc-ollama-pull-btn";

    quickRow.append(claudeBtn, geminiBtn, ollamaStatusEl, ollamaSelEl, pullBtn);
    barEl.append(headRow, quickRow);
    modal.insertBefore(barEl, accountsSection);
  }

  function hookModelsPanel() {
    const mp = globalThis.RecodeModelsPanel;
    if (!mp || mp.__rcConnectHooked) return;
    mp.__rcConnectHooked = true;
    const origInit = mp.init.bind(mp);
    const origOpened = mp.opened.bind(mp);
    mp.init = (options) => {
      panelDeps = options;
      origInit(options);
      mountConnectBar();
    };
    mp.opened = () => {
      origOpened();
      void refreshReadiness();
    };
  }

  hookModelsPanel();
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", () => {
      hookModelsPanel();
      mountConnectBar();
    }, { once: true });
  } else {
    mountConnectBar();
  }

  globalThis.RecodeProviderConnect = {
    ping: () => runConnectionPing(null),
    refresh: refreshReadiness,
  };
})();

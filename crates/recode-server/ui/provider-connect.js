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
  let leadHeadMounted = false;
  let listObserver = null;
  let lastReadiness = null;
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
    pingBadgeEl.hidden = false;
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

  function applyReadinessToDom(info) {
    if (!info) return;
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
  }

  async function refreshReadiness() {
    if (globalThis.RecodeBrowserOS?.isStandalone?.()) return;
    mountUnifiedControls();
    try {
      lastReadiness = await api("GET", "/api/providers/readiness");
      applyReadinessToDom(lastReadiness);
    } catch {}
  }

  function enhanceAccountRows() {
    const list = document.getElementById("providers-list");
    if (!list) return;

    for (const [providerId, label] of [
      ["claude-agent", "Open Claude Browser Login"],
      ["gemini-agent", "Open Gemini Google Login"],
    ]) {
      const row = list.querySelector(`details[data-provider="${providerId}"]`);
      const body = row?.querySelector(".mp-row-body");
      if (!row || !body || row.classList.contains("is-on") || body.querySelector("[data-rc-cli-launch]")) continue;
      const wrap = make("div", "mp-actions");
      wrap.dataset.rcCliLaunch = "1";
      const btn = icoBtn("key", label, "mp-btn", (b) => {
        void launchCliSignIn(providerId, b);
      }, "Launch the CLI browser sign-in flow");
      wrap.append(btn);
      const firstHint = body.querySelector(".mp-hint");
      if (firstHint) body.insertBefore(wrap, firstHint);
      else body.append(wrap);
    }

    const localRow = list.querySelector('details[data-provider="local"]');
    const localBody = localRow?.querySelector(".mp-row-body");
    if (localBody && !localBody.querySelector("[data-rc-ollama-box]")) {
      const quickRow = make("div", "rc-conn-quick-row rc-local-ollama-row");
      quickRow.dataset.rcOllamaBox = "1";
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
      quickRow.append(ollamaStatusEl, ollamaSelEl, pullBtn);
      localBody.append(quickRow);
      if (lastReadiness) applyReadinessToDom(lastReadiness);
    }
  }

  function mountUnifiedControls() {
    const leadLabel = document.getElementById("orch-lead-label");
    const leadField = leadLabel?.parentElement;
    if (leadLabel && leadField && !leadHeadMounted) {
      leadHeadMounted = true;
      const headRow = make("div", "rc-lead-head-row");
      leadField.insertBefore(headRow, leadLabel);
      pingBadgeEl = make("span", "rc-mcp-pill", "");
      pingBadgeEl.id = "rc-conn-ping-status";
      pingBadgeEl.hidden = true;
      const testBtn = icoBtn("bolt", "Test", "mp-btn rc-lead-ping-btn", (b) => {
        void runConnectionPing(b);
      }, "Verify live credentials and measure latency to the active Lead model provider");
      testBtn.id = "rc-conn-ping-btn";
      headRow.append(leadLabel, pingBadgeEl, testBtn);
      document.getElementById("orch-lead-select")?.addEventListener("change", () => {
        if (pingBadgeEl) pingBadgeEl.hidden = true;
      });
    }

    const list = document.getElementById("providers-list");
    if (list) {
      enhanceAccountRows();
      if (!listObserver && typeof MutationObserver !== "undefined") {
        listObserver = new MutationObserver(() => enhanceAccountRows());
        listObserver.observe(list, { childList: true });
      }
    }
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
      mountUnifiedControls();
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
      mountUnifiedControls();
    }, { once: true });
  } else {
    mountUnifiedControls();
  }

  globalThis.RecodeProviderConnect = {
    ping: () => runConnectionPing(null),
    refresh: refreshReadiness,
  };
})();

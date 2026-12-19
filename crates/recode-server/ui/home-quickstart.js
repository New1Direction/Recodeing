"use strict";
// <15-Second Zero-Config First-Run Quick Connect (1-click ChatGPT / Claude / Gemini plan sign-in,
// 1-click Local Ollama auto-setup, and inline API key connect when 0 providers are connected)
// + 4 Curated Starter Blueprints right on the Home canvas. Pure DOM construction only.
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
    const b = make("button", cls || "button secondary btn-xs", label);
    b.type = "button";
    if (title) b.title = title;
    if (typeof globalThis.rcSetIconText === "function") {
      globalThis.rcSetIconText(b, iconName, label, 13);
    }
    if (onClick) b.addEventListener("click", () => onClick(b));
    return b;
  }

  const BLUEPRINTS = [
    {
      id: "fullstack-app",
      icon: "database",
      title: "Full-Stack App + DB",
      meta: "Zero-repo app with live preview & RecodeDB",
      run(area) {
        if (globalThis.RecodeAppCreator?.openNewApp) {
          globalThis.RecodeAppCreator.openNewApp();
          return;
        }
        fillHomeArea(area, "Build an interactive full-stack task & notes board with live search, filters, and persisted RecodeDB collections.");
      },
    },
    {
      id: "landing-page",
      icon: "desktop",
      title: "Landing Page + Waitlist",
      meta: "Responsive desktop & mobile UI verified visually",
      run(area) {
        fillHomeArea(
          area,
          "Create a clean, responsive product landing page with an interactive pricing toggle, waitlist signup persisted in RecodeDB, and verify desktop + mobile layouts with verify_ui.",
        );
      },
    },
    {
      id: "fix-tests",
      icon: "check",
      title: "Audit & Fix Failing Tests",
      meta: "Run test suite, diagnose root cause & prove green",
      run(area) {
        fillHomeArea(
          area,
          "Run the workspace test suite, diagnose any failing tests or build warnings from first principles, fix the root cause, and verify everything passes.",
        );
      },
    },
    {
      id: "codebase-tour",
      icon: "compass",
      title: "5-Chapter Codebase Tour",
      meta: "Understand architecture & active working-tree diffs",
      run(area) {
        if (globalThis.RecodeFileTour?.open) {
          globalThis.RecodeFileTour.open("working");
          return;
        }
        fillHomeArea(area, "Give me a concise 5-chapter architectural tour of this repository with exact file:line citations.");
      },
    },
  ];

  function fillHomeArea(area, promptText) {
    if (!area) return;
    area.value = promptText;
    area.dispatchEvent(new Event("input", { bubbles: true }));
    area.focus();
  }

  function buildQuickConnectCard() {
    const card = make("section", "rebot-connect-banner rc-home-quick-connect");
    card.dataset.rcEnhanced = "1";

    const top = make("div", "rc-qc-head");
    const titleWrap = make("div");
    titleWrap.append(
      make("strong", null, "Connect a model in one click"),
      make("span", null, "Use an existing ChatGPT, Claude, or Gemini plan, run free local Ollama, or paste an API key."),
    );
    const statusMsg = make("span", "rc-mcp-pill", "Keys stay local (0600)");
    top.append(titleWrap, statusMsg);

    const planRow = make("div", "rc-qc-actions");
    planRow.append(
      icoBtn("key", "ChatGPT Plan", "button primary btn-xs", async (b) => {
        b.disabled = true;
        try {
          const res = await api("POST", "/api/providers/chatgpt/start", {});
          if (res.authorize_url) window.open(res.authorize_url, "_blank", "noopener,noreferrer");
          statusMsg.textContent = "Finish sign-in in browser...";
          document.getElementById("models-trigger")?.click();
        } catch (e) {
          statusMsg.textContent = e.message;
        } finally { b.disabled = false; }
      }),
      icoBtn("key", "Claude Plan", "button secondary btn-xs", async (b) => {
        b.disabled = true;
        try {
          await api("POST", "/api/providers/claude-agent/connect", {});
          statusMsg.className = "rc-mcp-pill ok";
          statusMsg.textContent = "Claude plan connected";
          globalThis.RecodeRebotHome?.refresh?.();
        } catch {
          await api("POST", "/api/providers/cli-auth/launch", { provider: "claude-agent" }).catch(() => {});
          document.getElementById("models-trigger")?.click();
        } finally { b.disabled = false; }
      }),
      icoBtn("key", "Gemini Plan", "button secondary btn-xs", async (b) => {
        b.disabled = true;
        try {
          await api("POST", "/api/providers/gemini-agent/connect", {});
          statusMsg.className = "rc-mcp-pill ok";
          statusMsg.textContent = "Gemini plan connected";
          globalThis.RecodeRebotHome?.refresh?.();
        } catch {
          await api("POST", "/api/providers/cli-auth/launch", { provider: "gemini-agent" }).catch(() => {});
          document.getElementById("models-trigger")?.click();
        } finally { b.disabled = false; }
      }),
      icoBtn("plug", "Local Ollama", "button secondary btn-xs", async (b) => {
        b.disabled = true;
        statusMsg.textContent = "Connecting local Ollama...";
        try {
          await api("POST", "/api/providers/connect", {
            provider: "local",
            base_url: "http://127.0.0.1:11434/v1",
          });
          statusMsg.className = "rc-mcp-pill ok";
          statusMsg.textContent = "Local Ollama connected";
          globalThis.RecodeRebotHome?.refresh?.();
        } catch (e) {
          statusMsg.textContent = e.message;
        } finally { b.disabled = false; }
      }),
    );

    const keyForm = make("form", "rc-qc-key-form");
    const provSel = make("select", "rebot-input rc-qc-prov-sel");
    for (const [id, label] of [
      ["anthropic", "Anthropic API"],
      ["openai", "OpenAI API"],
      ["gemini", "Gemini API"],
      ["openrouter", "OpenRouter"],
      ["deepseek", "DeepSeek"],
    ]) {
      const opt = make("option", null, label);
      opt.value = id;
      provSel.append(opt);
    }
    const keyInput = make("input", "rebot-input rc-qc-key-input");
    keyInput.type = "password";
    keyInput.autocomplete = "off";
    keyInput.placeholder = "Or paste an API key here...";
    keyInput.setAttribute("aria-label", "Provider API key");
    const saveBtn = make("button", "button secondary btn-xs", "Connect Key");
    saveBtn.type = "submit";

    keyForm.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      const tok = keyInput.value.trim();
      if (!tok) { keyInput.focus(); return; }
      saveBtn.disabled = true;
      try {
        await api("POST", "/api/providers/connect", {
          provider: provSel.value,
          token: tok,
        });
        keyInput.value = "";
        statusMsg.className = "rc-mcp-pill ok";
        statusMsg.textContent = "Connected";
        globalThis.RecodeRebotHome?.refresh?.();
      } catch (e) {
        statusMsg.className = "rc-mcp-pill warn";
        statusMsg.textContent = e.message;
      } finally {
        saveBtn.disabled = false;
      }
    });

    keyForm.append(provSel, keyInput, saveBtn);
    card.append(top, planRow, keyForm);
    return card;
  }

  function buildBlueprintsRow(area) {
    const row = make("section", "rc-home-blueprints");
    row.setAttribute("aria-label", "Starter blueprints");
    for (const bp of BLUEPRINTS) {
      const card = make("button", "rc-blueprint-card");
      card.type = "button";
      const top = make("div", "rc-blueprint-top");
      if (typeof globalThis.rcIcon === "function") {
        top.append(globalThis.rcIcon(bp.icon, 14));
      }
      top.append(make("strong", null, bp.title));
      card.append(top, make("span", "rc-blueprint-meta", bp.meta));
      card.addEventListener("click", () => bp.run(area));
      row.append(card);
    }
    return row;
  }

  function enhanceHomeShell(view) {
    const shell = view?.querySelector(".rebot-shell");
    if (!shell) return;
    const composer = shell.querySelector(".rebot-composer-card");
    const area = shell.querySelector(".rebot-prompt-area");
    if (composer && !shell.querySelector(".rc-home-blueprints")) {
      const bpRow = buildBlueprintsRow(area);
      composer.after(bpRow);
    }
    const oldBanner = shell.querySelector(".rebot-connect-banner:not([data-rc-enhanced])");
    if (oldBanner && !globalThis.RecodeBrowserOS?.isStandalone?.()) {
      oldBanner.replaceWith(buildQuickConnectCard());
    }
  }

  function boot() {
    const view = document.getElementById("home-view");
    if (!view) return;
    enhanceHomeShell(view);
    if (typeof MutationObserver !== "undefined") {
      const obs = new MutationObserver(() => enhanceHomeShell(view));
      obs.observe(view, { childList: true });
    }
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", boot, { once: true });
  } else {
    boot();
  }

  globalThis.RecodeHomeQuickstart = {
    BLUEPRINTS,
    enhanceHomeShell,
  };
})();

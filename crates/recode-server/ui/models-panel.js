"use strict";
// Models panel pieces.
// RecodeDropdown: a listbox that drives a hidden native <select>, so code that reads or sets
//   `select.value` and listens for `change` keeps working.
// RecodeModelsPanel: the accounts list, including the ChatGPT plan sign-in.
(() => {
  const TYPEAHEAD_RESET_MS = 600;
  const LIST_GAP_PX = 4;
  const LIST_MAX_HEIGHT_PX = 288;
  const LIST_MIN_HEIGHT_PX = 120;
  const LIST_MIN_WIDTH_PX = 264;
  const VIEWPORT_MARGIN_PX = 8;
  const SIGN_IN_POLL_MS = 1500;
  const SELECT_QUERY = "select:not([multiple]):not([data-native])";

  const make = (tag, className, text) => {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  };

  // ---- Dropdown ---------------------------------------------------------------------------

  const enhanced = new WeakMap();
  let listCounter = 0;
  let openDropdown = null;

  function enhance(select) {
    if (!select) return null;
    const existing = enhanced.get(select);
    if (existing) return existing;

    const wrap = make("div", "dd");
    const button = make("button", "dd-btn");
    button.type = "button";
    button.setAttribute("aria-haspopup", "listbox");
    button.setAttribute("aria-expanded", "false");
    const labelledBy = select.getAttribute("aria-labelledby");
    const ariaLabel = select.getAttribute("aria-label");
    if (labelledBy) button.setAttribute("aria-labelledby", labelledBy);
    else if (ariaLabel) button.setAttribute("aria-label", ariaLabel);
    const label = make("span", "dd-label");
    const note = make("span", "dd-note");
    button.append(label, note, make("span", "dd-chev"));
    wrap.append(button);
    select.after(wrap);
    select.classList.add("dd-native");
    select.tabIndex = -1;
    select.setAttribute("aria-hidden", "true");

    const listId = `dd-list-${++listCounter}`;
    let list = null;
    let activeIndex = -1;
    let typed = "";
    let typedAt = 0;

    const options = () => Array.from(select.options);

    const refresh = () => {
      const all = options();
      const chosen = all[select.selectedIndex];
      label.textContent = chosen
        ? chosen.textContent
        : select.dataset.placeholder || "Nothing to choose yet";
      note.textContent = chosen?.dataset.note || "";
      button.disabled = select.disabled || all.length === 0;
      wrap.hidden = select.hidden;
    };

    const optionNodes = () => (list ? Array.from(list.querySelectorAll(".dd-opt")) : []);

    const setActive = (index) => {
      activeIndex = index;
      for (const node of optionNodes()) {
        const isActive = Number(node.dataset.index) === index;
        node.dataset.active = isActive ? "true" : "false";
        if (isActive) {
          button.setAttribute("aria-activedescendant", node.id);
          node.scrollIntoView({ block: "nearest" });
        }
      }
    };

    const step = (from, direction) => {
      const all = options();
      let index = from;
      for (let i = 0; i < all.length; i += 1) {
        index = (index + direction + all.length) % all.length;
        if (!all[index].disabled) return index;
      }
      return from;
    };

    const place = () => {
      const rect = button.getBoundingClientRect();
      const width = Math.min(
        Math.max(rect.width, LIST_MIN_WIDTH_PX),
        window.innerWidth - 2 * VIEWPORT_MARGIN_PX,
      );
      const left = Math.min(
        Math.max(VIEWPORT_MARGIN_PX, rect.left),
        window.innerWidth - width - VIEWPORT_MARGIN_PX,
      );
      // Width first: it decides how the rows wrap, and so how tall the list is.
      list.style.width = `${width}px`;
      list.style.left = `${left}px`;
      const height = Math.min(list.scrollHeight + 2, LIST_MAX_HEIGHT_PX);
      const below = window.innerHeight - rect.bottom - VIEWPORT_MARGIN_PX - LIST_GAP_PX;
      const above = rect.top - VIEWPORT_MARGIN_PX - LIST_GAP_PX;
      const goesUp = below < height && above > below;
      list.dataset.side = goesUp ? "top" : "bottom";
      list.style.maxHeight = `${Math.max(LIST_MIN_HEIGHT_PX, Math.min(height, goesUp ? above : below))}px`;
      if (goesUp) {
        list.style.top = "";
        list.style.bottom = `${window.innerHeight - rect.top + LIST_GAP_PX}px`;
      } else {
        list.style.bottom = "";
        list.style.top = `${rect.bottom + LIST_GAP_PX}px`;
      }
    };

    const addOption = (option) => {
      const node = make("div", "dd-opt");
      node.id = `${listId}-o${option.index}`;
      node.setAttribute("role", "option");
      node.dataset.index = String(option.index);
      node.setAttribute("aria-selected", option.index === select.selectedIndex ? "true" : "false");
      if (option.disabled) node.setAttribute("aria-disabled", "true");
      node.append(make("span", "dd-opt-label", option.textContent));
      if (option.dataset.note) node.append(make("span", "dd-note", option.dataset.note));
      node.append(make("span", "dd-check"));
      list.append(node);
    };

    const onOutsidePointer = (event) => {
      if (!list || list.contains(event.target) || wrap.contains(event.target)) return;
      close(false);
    };
    const onViewportChange = (event) => {
      if (list && event.target instanceof Node && list.contains(event.target)) return;
      close(false);
    };

    function close(returnFocus) {
      if (!list) return;
      list.remove();
      list = null;
      activeIndex = -1;
      openDropdown = null;
      button.setAttribute("aria-expanded", "false");
      button.removeAttribute("aria-activedescendant");
      button.removeAttribute("aria-controls");
      document.removeEventListener("pointerdown", onOutsidePointer, true);
      window.removeEventListener("resize", onViewportChange);
      window.removeEventListener("scroll", onViewportChange, true);
      if (returnFocus) button.focus();
    }

    function open() {
      if (list || button.disabled) return;
      if (openDropdown) openDropdown(false);
      list = make("div", "dd-list");
      list.id = listId;
      list.setAttribute("role", "listbox");
      for (const child of select.children) {
        if (child.tagName === "OPTGROUP") {
          list.append(make("div", "dd-group", child.label));
          for (const option of child.children) addOption(option);
        } else if (child.tagName === "OPTION") {
          addOption(child);
        }
      }
      if (!list.querySelector(".dd-opt")) {
        list.append(make("div", "dd-empty", select.dataset.placeholder || "Nothing to choose yet"));
      }
      // The panel closes on any click outside it, and this list lives outside it.
      list.addEventListener("click", (event) => {
        event.stopPropagation();
        const node = event.target.closest?.(".dd-opt");
        if (node && node.getAttribute("aria-disabled") !== "true") choose(Number(node.dataset.index));
      });
      list.addEventListener("pointermove", (event) => {
        const node = event.target.closest?.(".dd-opt");
        if (node && node.getAttribute("aria-disabled") !== "true") {
          const index = Number(node.dataset.index);
          if (index !== activeIndex) setActive(index);
        }
      });
      document.body.append(list);
      place();
      button.setAttribute("aria-expanded", "true");
      button.setAttribute("aria-controls", listId);
      openDropdown = close;
      setActive(select.selectedIndex >= 0 ? select.selectedIndex : step(-1, 1));
      document.addEventListener("pointerdown", onOutsidePointer, true);
      window.addEventListener("resize", onViewportChange);
      window.addEventListener("scroll", onViewportChange, true);
    }

    function choose(index) {
      const changed = index !== select.selectedIndex;
      select.selectedIndex = index;
      refresh();
      close(true);
      if (changed) select.dispatchEvent(new Event("change", { bubbles: true }));
    }

    const typeahead = (char) => {
      const now = Date.now();
      typed = now - typedAt > TYPEAHEAD_RESET_MS ? char : typed + char;
      typedAt = now;
      const match = options().find(
        (option) => !option.disabled && option.textContent.toLowerCase().startsWith(typed),
      );
      if (!match) return;
      if (list) setActive(match.index);
      else choose(match.index);
    };

    button.addEventListener("click", (event) => {
      event.stopPropagation();
      if (list) close(false);
      else open();
    });

    button.addEventListener("keydown", (event) => {
      const { key } = event;
      if (key === "Escape") {
        if (!list) return;
        event.preventDefault();
        event.stopPropagation();
        close(true);
        return;
      }
      if (key === "Tab") {
        close(false);
        return;
      }
      if (key === "ArrowDown" || key === "ArrowUp") {
        event.preventDefault();
        if (!list) open();
        else setActive(step(activeIndex, key === "ArrowDown" ? 1 : -1));
        return;
      }
      if (key === "Home" || key === "End") {
        if (!list) return;
        event.preventDefault();
        setActive(key === "Home" ? step(-1, 1) : step(options().length, -1));
        return;
      }
      if (key === "Enter" || key === " ") {
        event.preventDefault();
        if (!list) open();
        else if (activeIndex >= 0) choose(activeIndex);
        return;
      }
      if (key.length === 1 && !event.metaKey && !event.ctrlKey && !event.altKey) {
        typeahead(key.toLowerCase());
      }
    });

    // Code elsewhere sets `select.value` directly, which fires no event.
    const nativeValue = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value");
    if (nativeValue?.get && nativeValue.set) {
      Object.defineProperty(select, "value", {
        configurable: true,
        get() {
          return nativeValue.get.call(select);
        },
        set(next) {
          nativeValue.set.call(select, next);
          refresh();
        },
      });
    }
    select.addEventListener("change", refresh);
    new MutationObserver(() => {
      close(false);
      refresh();
    }).observe(select, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ["disabled", "label", "hidden"],
    });

    refresh();
    const api = { refresh, open, close: () => close(false), button };
    enhanced.set(select, api);
    return api;
  }

  globalThis.RecodeDropdown = {
    enhance,
    // Every single-choice <select> in the app, now and when one is added later.
    enhanceEverywhere() {
      const each = (r) => {
        if (r.tagName === "SELECT") { if (r.matches?.(SELECT_QUERY)) enhance(r); return; }
        for (const s of r.getElementsByTagName?.("select") || []) if (s.matches?.(SELECT_QUERY)) enhance(s);
      };
      each(document);
      new MutationObserver((rs) => {
        for (const r of rs) for (const n of r.addedNodes) if (n.nodeType === 1 && (n.tagName === "SELECT" || n.firstElementChild)) each(n);
      }).observe(document.body, { childList: true, subtree: true });
    },
    closeAll() {
      if (openDropdown) openDropdown(false);
    },
  };

  // ---- Accounts ---------------------------------------------------------------------------

  const PROVIDER_COPY = {
    anthropic: {
      mark: "Cl",
      idle: "API key",
      placeholder: "sk-ant-…",
      hint: "Paste a key from console.anthropic.com. To use a Claude Pro/Max/Ultra subscription, connect Claude plan below instead.",
    },
    "claude-agent": {
      mark: "Cp",
      idle: "Pro, Max or Ultra via Claude Code",
      hint: "Uses your local Claude Code login (`claude auth login`) through the Claude Code harness. No API key needed.",
    },
    chatgpt: {
      mark: "Ch",
      idle: "Plus or Pro plan, no key needed",
      hint: "Uses the plan you already pay for. Your browser opens so you can sign in to ChatGPT and approve Recodeing.",
    },
    openai: { mark: "Op", idle: "API key, billed per use", placeholder: "sk-…", hint: "Paste a key from platform.openai.com. This is billed per use and is separate from a ChatGPT plan." },
    deepseek: { mark: "Ds", idle: "API key (V4.1 Flash 1214)", placeholder: "sk-…", hint: "Paste a key from platform.deepseek.com. Uses api.deepseek.com/v1 (`deepseek-flash`)." },
    openrouter: { mark: "Or", idle: "One key for many models", placeholder: "sk-or-…", hint: "Paste a key from openrouter.ai/keys." },
    gemini: {
      mark: "Ge",
      idle: "API key",
      placeholder: "AIza…",
      hint: "Paste a key from aistudio.google.com. To use your Google account via Gemini CLI without a key, connect Gemini plan below instead.",
    },
    "gemini-agent": {
      mark: "Gp",
      idle: "Google account via Gemini CLI",
      hint: "Uses your local Gemini CLI Google sign-in (`gemini`) through the Gemini CLI harness. No API key needed.",
    },
    local: {
      mark: "Lo",
      idle: "Ollama, LM Studio or any compatible server",
      placeholder: "http://127.0.0.1:11434/v1",
      hint: "The address of a server on this computer or your network that speaks the OpenAI chat format.",
    },
  };

  let deps = null;
  let listEl = null;
  let providers = [];
  let openId = null;
  let signIn = { state: "idle", message: null, url: null };
  let claudeCli = { state: "idle", errorState: null, errorCode: null, message: null };
  let geminiCli = { state: "idle", errorState: null, errorCode: null, message: null };
  let pollTimer = null;
  let planModelsError = null;

  const copyFor = (provider) =>
    PROVIDER_COPY[provider.id] || { mark: "··", idle: "", placeholder: "", hint: "" };

  function subText(provider) {
    const copy = copyFor(provider);
    if (!provider.connected) return copy.idle;
    if (provider.method === "sign_in") return provider.account || "Signed in";
    if (provider.method === "claude_cli") return provider.account || "Claude Code connected";
    if (provider.method === "gemini_cli") return provider.account || "Gemini CLI connected";
    if (provider.method === "endpoint") return provider.base_url || copy.idle;
    return provider.masked ? `Key ${provider.masked}` : "Key saved";
  }

  function stateBadge(provider) {
    if (provider.method === "sign_in" && (signIn.state === "waiting" || signIn.state === "starting")) {
      return make("span", "acct-state is-wait", "Waiting…");
    }
    if (provider.method === "claude_cli" && claudeCli.state === "checking") {
      return make("span", "acct-state is-wait", "Checking…");
    }
    if (provider.method === "gemini_cli" && geminiCli.state === "checking") {
      return make("span", "acct-state is-wait", "Checking…");
    }
    if (provider.connected) return make("span", "acct-state is-on", "Connected");
    return make("span", "acct-state is-off", provider.method === "endpoint" ? "Set up" : "Connect");
  }

  function keyBody(provider) {
    const copy = copyFor(provider);
    const body = make("div", "mp-row-body");
    const form = make("form", "mp-form");
    const input = make("input", "mp-input");
    input.type = "password";
    input.autocomplete = "off";
    input.spellcheck = false;
    input.placeholder = provider.connected ? "Paste a new key to replace it" : copy.placeholder;
    input.setAttribute("aria-label", `${provider.name} API key`);
    const save = make("button", "mp-btn is-primary", provider.connected ? "Replace" : "Connect");
    save.type = "submit";
    form.append(input, save);
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      const token = input.value.trim();
      if (!token) {
        input.focus();
        return;
      }
      deps.connect({ provider: provider.id, auth_mode: "api_key", token });
    });
    body.append(form, make("p", "mp-hint", copy.hint));
    if (provider.connected) body.append(removeAction(provider, "Remove key"));
    return body;
  }

  function endpointBody(provider) {
    const copy = copyFor(provider);
    const body = make("div", "mp-row-body");
    const form = make("form", "mp-form");
    const input = make("input", "mp-input");
    input.type = "url";
    input.spellcheck = false;
    input.value = provider.base_url || copy.placeholder;
    input.placeholder = copy.placeholder;
    input.setAttribute("aria-label", "Server address");
    const save = make("button", "mp-btn is-primary", "Save");
    save.type = "submit";
    form.append(input, save);
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      const url = input.value.trim();
      if (!url) {
        input.focus();
        return;
      }
      deps.connect({ provider: provider.id, base_url: url });
    });
    body.append(form, make("p", "mp-hint", copy.hint));
    return body;
  }

  function removeAction(provider, text) {
    const actions = make("div", "mp-actions");
    const remove = make("button", "mp-btn is-danger", text);
    remove.type = "button";
    remove.addEventListener("click", () => deps.connect({ provider: provider.id, clear: true }));
    actions.append(remove);
    return actions;
  }

  function signInBody(provider) {
    const copy = copyFor(provider);
    const body = make("div", "mp-row-body");
    if (provider.connected && signIn.state !== "waiting" && signIn.state !== "starting") {
      body.append(
        make(
          "p",
          "mp-hint",
          "Requests use your ChatGPT plan. You can set a limit for Recodeing in ChatGPT settings, under Usage.",
        ),
      );
      if (planModelsError) {
        body.append(
          make("p", "mp-hint is-error", `The plan's model list could not be read: ${planModelsError}`),
        );
      }
      body.append(removeAction(provider, "Sign out"));
      return body;
    }
    if (signIn.state === "waiting" || signIn.state === "starting") {
      body.append(make("p", "mp-hint", "Finish signing in in your browser. This updates by itself."));
      const actions = make("div", "mp-actions");
      if (signIn.url) {
        const again = make("button", "mp-btn", "Open the sign-in page again");
        again.type = "button";
        again.addEventListener("click", () => openSignInPage(signIn.url));
        actions.append(again);
      }
      const cancel = make("button", "mp-btn", "Cancel");
      cancel.type = "button";
      cancel.addEventListener("click", () => void cancelSignIn());
      actions.append(cancel);
      body.append(actions);
      return body;
    }
    const start = make("button", "mp-btn is-primary is-wide", "Continue with ChatGPT");
    start.type = "button";
    start.addEventListener("click", () => void startSignIn());
    body.append(start);
    if (signIn.state === "failed" && signIn.message) {
      body.append(make("p", "mp-hint is-error", signIn.message));
    }
    body.append(make("p", "mp-hint", copy.hint));
    return body;
  }

  function cliRecoverySteps(providerId, errorState) {
    if (providerId === "gemini-agent") {
      if (errorState === "missing") {
        return [
          { label: "1. Install Gemini CLI", cmd: "npm install -g @google/gemini-cli" },
          { label: "2. Sign in with Google", cmd: "gemini" },
        ];
      }
      if (errorState === "logged_out" || errorState === "api_key_only") {
        return [{ label: "Run in terminal, then pick Login with Google (/auth)", cmd: "gemini" }];
      }
      return [];
    }
    if (providerId === "claude-agent") {
      if (errorState === "missing") {
        return [
          { label: "1. Install Claude Code", cmd: "curl -fsSL https://claude.ai/install.sh | bash" },
          { label: "2. Sign in", cmd: "claude auth login" },
        ];
      }
      if (errorState === "outdated") {
        return [{ label: "Update Claude Code CLI", cmd: "claude update" }];
      }
      if (errorState === "logged_out") {
        return [{ label: "Sign in via terminal", cmd: "claude auth login" }];
      }
    }
    return [];
  }

  function cliRecoveryCard(providerId, cliState, onRetry) {
    const box = make("div", "mp-recovery");
    box.append(make("p", "mp-hint is-error", cliState.message));
    const steps = cliRecoverySteps(providerId, cliState.errorState);
    if (steps.length > 0) {
      const list = make("div", "mp-cmd-list");
      for (const step of steps) {
        const row = make("div", "mp-cmd-row");
        const meta = make("div", "mp-cmd-meta");
        meta.append(make("span", "mp-cmd-label", step.label));
        const code = make("code", "mp-cmd-code", step.cmd);
        meta.append(code);
        const copyBtn = make("button", "mp-btn mp-copy-btn", "Copy");
        copyBtn.type = "button";
        copyBtn.addEventListener("click", async () => {
          try {
            await navigator.clipboard?.writeText(step.cmd);
            copyBtn.textContent = "Copied!";
            setTimeout(() => {
              copyBtn.textContent = "Copy";
            }, 1400);
          } catch {
            copyBtn.textContent = "Select text";
          }
        });
        row.append(meta, copyBtn);
        list.append(row);
      }
      box.append(list);
    }
    const footer = make("div", "mp-actions");
    const retry = make("button", "mp-btn", "Check again");
    retry.type = "button";
    retry.addEventListener("click", () => void onRetry());
    footer.append(retry);
    box.append(footer);
    return box;
  }

  function claudeCliBody(provider) {
    const copy = copyFor(provider);
    const body = make("div", "mp-row-body");
    if (provider.connected && claudeCli.state !== "checking") {
      body.append(
        make(
          "p",
          "mp-hint",
          "Requests run locally through your Claude Code login (`claude auth login`) with Recodeing's tools and permissions.",
        ),
      );
      const actions = make("div", "mp-actions");
      const refresh = make("button", "mp-btn", "Refresh models");
      refresh.type = "button";
      refresh.addEventListener("click", () => void connectClaudeCli());
      const disconnect = make("button", "mp-btn is-danger", "Disconnect");
      disconnect.type = "button";
      disconnect.addEventListener("click", () => {
        claudeCli = { state: "idle", errorState: null, errorCode: null, message: null };
        deps.connect({ provider: provider.id, clear: true });
      });
      actions.append(refresh, disconnect);
      body.append(actions);
      if (claudeCli.state === "failed" && claudeCli.message) {
        body.append(cliRecoveryCard(provider.id, claudeCli, connectClaudeCli));
      }
      return body;
    }
    if (claudeCli.state === "checking") {
      body.append(make("p", "mp-hint", "Checking local `claude` CLI login and model list…"));
      return body;
    }
    const start = make("button", "mp-btn is-primary is-wide", "Connect Claude Code");
    start.type = "button";
    start.addEventListener("click", () => void connectClaudeCli());
    body.append(start);
    if (claudeCli.state === "failed" && claudeCli.message) {
      body.append(cliRecoveryCard(provider.id, claudeCli, connectClaudeCli));
    }
    body.append(make("p", "mp-hint", copy.hint));
    return body;
  }

  async function connectClaudeCli() {
    claudeCli = { state: "checking", errorState: null, errorCode: null, message: null };
    openId = "claude-agent";
    draw();
    try {
      const res = await fetch("/api/providers/claude-agent/connect", {
        method: "POST",
        credentials: "same-origin",
        headers: deps.apiHeaders(true),
        body: "{}",
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok || data.state !== "connected") {
        claudeCli = {
          state: "failed",
          errorState: typeof data.state === "string" ? data.state : "failed",
          errorCode: typeof data.error === "string" ? data.error : null,
          message: data.message || `Could not connect Claude Code (${res.status}).`,
        };
        draw();
        return;
      }
      claudeCli = { state: "idle", errorState: null, errorCode: null, message: null };
      deps.feedback("Claude plan connected via Claude Code.", "ok");
      await deps.reload();
      await deps.onConnected?.("claude-agent");
    } catch {
      claudeCli = {
        state: "failed",
        errorState: "failed",
        errorCode: "network_error",
        message: "Could not reach Recodeing to probe Claude Code.",
      };
      draw();
    }
  }

  function geminiCliBody(provider) {
    const copy = copyFor(provider);
    const body = make("div", "mp-row-body");
    if (provider.connected && geminiCli.state !== "checking") {
      body.append(
        make(
          "p",
          "mp-hint",
          "Requests run locally through your Gemini CLI Google login (`gemini`) with Recodeing's tools and permissions.",
        ),
      );
      const actions = make("div", "mp-actions");
      const refresh = make("button", "mp-btn", "Refresh check");
      refresh.type = "button";
      refresh.addEventListener("click", () => void connectGeminiCli());
      const disconnect = make("button", "mp-btn is-danger", "Disconnect");
      disconnect.type = "button";
      disconnect.addEventListener("click", () => {
        geminiCli = { state: "idle", errorState: null, errorCode: null, message: null };
        deps.connect({ provider: provider.id, clear: true });
      });
      actions.append(refresh, disconnect);
      body.append(actions);
      if (geminiCli.state === "failed" && geminiCli.message) {
        body.append(cliRecoveryCard(provider.id, geminiCli, connectGeminiCli));
      }
      return body;
    }
    if (geminiCli.state === "checking") {
      body.append(make("p", "mp-hint", "Checking local `gemini` CLI sign-in…"));
      return body;
    }
    const start = make("button", "mp-btn is-primary is-wide", "Connect Gemini CLI");
    start.type = "button";
    start.addEventListener("click", () => void connectGeminiCli());
    body.append(start);
    if (geminiCli.state === "failed" && geminiCli.message) {
      body.append(cliRecoveryCard(provider.id, geminiCli, connectGeminiCli));
    }
    body.append(make("p", "mp-hint", copy.hint));
    return body;
  }

  async function connectGeminiCli() {
    geminiCli = { state: "checking", errorState: null, errorCode: null, message: null };
    openId = "gemini-agent";
    draw();
    try {
      const res = await fetch("/api/providers/gemini-agent/connect", {
        method: "POST",
        credentials: "same-origin",
        headers: deps.apiHeaders(true),
        body: "{}",
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok || data.state !== "connected") {
        geminiCli = {
          state: "failed",
          errorState: typeof data.state === "string" ? data.state : "failed",
          errorCode: typeof data.error === "string" ? data.error : null,
          message: data.message || `Could not connect Gemini CLI (${res.status}).`,
        };
        draw();
        return;
      }
      geminiCli = { state: "idle", errorState: null, errorCode: null, message: null };
      deps.feedback("Gemini plan connected via Gemini CLI.", "ok");
      await deps.reload();
      await deps.onConnected?.("gemini-agent");
    } catch {
      geminiCli = {
        state: "failed",
        errorState: "failed",
        errorCode: "network_error",
        message: "Could not reach Recodeing to probe Gemini CLI.",
      };
      draw();
    }
  }

  function accountRow(provider) {
    const row = make("details", provider.connected ? "mp-row acct is-on" : "mp-row acct");
    row.name = "models-acc";
    row.dataset.provider = provider.id;
    row.open = openId === provider.id;
    const summary = make("summary");
    const title = make("span", "acct-title");
    title.append(make("span", "mp-row-name", provider.name || provider.id));
    title.append(make("span", "acct-sub", subText(provider)));
    summary.append(make("span", "acct-mark", copyFor(provider).mark), title, stateBadge(provider));
    row.append(summary);
    if (provider.method === "sign_in") row.append(signInBody(provider));
    else if (provider.method === "claude_cli") row.append(claudeCliBody(provider));
    else if (provider.method === "gemini_cli") row.append(geminiCliBody(provider));
    else if (provider.method === "endpoint") row.append(endpointBody(provider));
    else row.append(keyBody(provider));
    row.addEventListener("toggle", () => {
      if (row.open) openId = provider.id;
      else if (openId === provider.id) openId = null;
    });
    return row;
  }

  function draw() {
    if (!listEl) return;
    listEl.replaceChildren(...providers.map(accountRow));
  }

  // ---- ChatGPT plan sign-in ---------------------------------------------------------------

  function openSignInPage(url) {
    let parsed = null;
    try {
      parsed = new URL(url);
    } catch {
      parsed = null;
    }
    if (!parsed || (parsed.protocol !== "https:" && parsed.protocol !== "http:")) {
      signIn = { state: "failed", message: "The sign-in address was not valid.", url: null };
      draw();
      return;
    }
    window.open(parsed.href, "_blank", "noopener,noreferrer");
  }

  async function signInRequest(path, method) {
    const res = await fetch(`/api/providers/chatgpt/${path}`, {
      method,
      credentials: "same-origin",
      headers: deps.apiHeaders(method !== "GET"),
      body: method === "GET" ? undefined : "{}",
    });
    const data = await res.json().catch(() => ({}));
    return { ok: res.ok, status: res.status, data };
  }

  function stopPolling() {
    if (pollTimer) clearTimeout(pollTimer);
    pollTimer = null;
  }

  function applyStatus(data) {
    const state = typeof data.state === "string" ? data.state : "idle";
    if (state === "waiting") {
      signIn = { ...signIn, state: "waiting", message: null };
      schedulePoll();
    } else if (state === "connected") {
      const wasWaiting = signIn.state === "waiting" || signIn.state === "starting";
      signIn = { state: "idle", message: null, url: null };
      stopPolling();
      if (wasWaiting) {
        deps.feedback("ChatGPT plan connected.", "ok");
        void (async () => {
          await deps.reload();
          await deps.onConnected?.("chatgpt");
        })();
        return;
      }
    } else if (state === "failed") {
      signIn = {
        state: "failed",
        message: data.message || "The sign-in did not finish.",
        url: null,
      };
      stopPolling();
    } else {
      signIn = { state: "idle", message: null, url: null };
      stopPolling();
    }
    draw();
  }

  function schedulePoll() {
    stopPolling();
    pollTimer = setTimeout(async () => {
      pollTimer = null;
      try {
        const { ok, data } = await signInRequest("status", "GET");
        if (ok) applyStatus(data);
        else schedulePoll();
      } catch {
        schedulePoll();
      }
    }, SIGN_IN_POLL_MS);
  }

  async function startSignIn() {
    signIn = { state: "starting", message: null, url: null };
    openId = "chatgpt";
    draw();
    try {
      const { ok, status, data } = await signInRequest("start", "POST");
      if (!ok || typeof data.authorize_url !== "string") {
        signIn = {
          state: "failed",
          message: data.message || `The sign-in could not start (${status}).`,
          url: null,
        };
        draw();
        return;
      }
      signIn = { state: "waiting", message: null, url: data.authorize_url };
      draw();
      openSignInPage(data.authorize_url);
      schedulePoll();
    } catch {
      signIn = { state: "failed", message: "Could not reach Recodeing to start the sign-in.", url: null };
      draw();
    }
  }

  async function cancelSignIn() {
    stopPolling();
    try {
      await signInRequest("cancel", "POST");
    } catch {
      // The listener times out by itself; the row still returns to idle.
    }
    signIn = { state: "idle", message: null, url: null };
    draw();
  }

  async function syncSignIn() {
    if (!providers.some((provider) => provider.method === "sign_in")) return;
    try {
      const { ok, data } = await signInRequest("status", "GET");
      if (ok && (data.state === "waiting" || data.state === "failed")) applyStatus(data);
    } catch {
      // Status is a convenience on open; the row still works without it.
    }
  }

  globalThis.RecodeModelsPanel = {
    init(options) {
      deps = options;
      listEl = options.list;
    },
    render(nextProviders, notes) {
      providers = Array.isArray(nextProviders) ? nextProviders : [];
      planModelsError =
        typeof notes?.chatgptModelsError === "string" ? notes.chatgptModelsError : null;
      draw();
    },
    opened() {
      void syncSignIn();
    },
  };
})();

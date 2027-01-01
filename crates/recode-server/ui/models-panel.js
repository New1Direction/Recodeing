"use strict";
// RecodeModelsPanel: the accounts list, including the ChatGPT plan sign-in, and the line that says when
// the models were asked for.
(() => {
  const SIGN_IN_POLL_MS = 1500;

  const make = (tag, className, text) => {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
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
  /** The row of each account and what it shows. */
  const drawn = new Map();
  /** The line that says when the models were asked for. */
  let checked = null;
  let isRefreshing = false;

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
      void drawAgainWhenSaved(provider.id, deps.connect({ provider: provider.id, auth_mode: "api_key", token }));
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

  /** What a row shows. Its list of models is not in it: that is asked for again and again. */
  function rowState(provider) {
    const state = { sign_in: [signIn, planModelsError], claude_cli: claudeCli, gemini_cli: geminiCli };
    return JSON.stringify([{ ...provider, list: null }, state[provider.method]]);
  }

  /** Draws the rows that changed. The others stay as they are, with what is being typed in them. */
  function draw() {
    if (!listEl) return;
    const nodes = providers.map((provider) => {
      const state = rowState(provider);
      if (drawn.get(provider.id)?.state !== state) drawn.set(provider.id, { state, node: accountRow(provider) });
      return drawn.get(provider.id).node;
    });
    const before = Array.from(listEl.children);
    if (before.length !== nodes.length) listEl.replaceChildren(...nodes);
    else nodes.forEach((node, at) => { if (before[at] !== node) before[at].replaceWith(node); });
  }

  /** A key that was saved does not stay in its box. One that could not be saved does. */
  async function drawAgainWhenSaved(id, saving) {
    if (!(await saving)) return;
    drawn.delete(id);
    draw();
  }

  // ---- When the models were asked for -------------------------------------------------------

  /** `just now`, `5 min ago`, `3 h ago` or `2 days ago`, for a time in seconds since 1970. */
  function ago(seconds) {
    const minutes = Math.floor((Date.now() / 1000 - seconds) / 60);
    if (minutes < 1) return "just now";
    if (minutes < 60) return `${minutes} min ago`;
    if (minutes < 24 * 60) return `${Math.floor(minutes / 60)} h ago`;
    const days = Math.floor(minutes / (24 * 60));
    return days === 1 ? "yesterday" : `${days} days ago`;
  }

  function drawChecked() {
    if (!checked) return;
    const lists = providers.filter((provider) => provider.connected && provider.list);
    const times = lists.map(({ list }) => list.answered_at).filter(Boolean);
    const isAsking = isRefreshing || lists.some(({ list }) => list.asking);
    checked.box.hidden = lists.length === 0;
    checked.refresh.disabled = isAsking;
    const known = times.length > 0 ? `Checked ${ago(Math.max(...times))}` : "Not checked yet";
    checked.when.textContent = isAsking ? "Checking for new models…" : known;
    const failed = lists.filter(({ list }) => list.problem && !list.asking);
    checked.why.replaceChildren(
      ...failed.map(({ name, id, list }) => make("p", "mp-hint", `Could not check ${name || id}: ${list.problem.message}`)),
    );
  }

  /** Puts the line under the models in use. */
  function addChecked(above) {
    if (!above) return;
    const [box, line, when, refresh, why] = [
      make("div", "mp-checked"), make("div", "mp-checked-line"), make("span"), make("button", "mp-link", "Refresh"), make("div"),
    ];
    Object.entries({ "": box, "-when": when, "-refresh": refresh, "-why": why }).forEach(([part, node]) => {
      node.id = `models-checked${part}`;
    });
    box.hidden = true;
    when.setAttribute("role", "status");
    refresh.type = "button";
    refresh.addEventListener("click", () => void refreshLists());
    line.append(when, refresh);
    box.append(line, why);
    above.after(box);
    checked = { box, when, refresh, why };
  }

  async function refreshLists() {
    isRefreshing = true;
    drawChecked();
    try {
      await deps.refresh();
    } finally {
      isRefreshing = false;
      drawChecked();
    }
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
      addChecked(document.getElementById("mp-pairings"));
    },
    render(nextProviders, notes) {
      providers = Array.isArray(nextProviders) ? nextProviders : [];
      planModelsError =
        typeof notes?.chatgptModelsError === "string" ? notes.chatgptModelsError : null;
      draw();
      drawChecked();
    },
    opened() {
      void syncSignIn();
    },
    /** Connects the plan with this id, as the button in its row does. */
    connect: (id) => (id === "chatgpt" ? startSignIn() : connectClaudeCli()),
  };
})();

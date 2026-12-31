"use strict";
// New app: a sheet that asks for an idea and makes a folder for it. Preview: the app beside the chat, with the errors in
// it, what its server says and the data it keeps. A click on a part of the app begins a message about that part.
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

  function btn(label, cls, onClick, title) {
    const b = make("button", cls, label);
    b.type = "button";
    if (title) b.title = title;
    if (onClick) b.addEventListener("click", () => onClick(b));
    return b;
  }

  function iconBtn(icon, name, onClick, title = name) {
    const b = btn(globalThis.rcIcon ? null : name.slice(0, 1), "button icon-btn", onClick, title);
    b.setAttribute("aria-label", name);
    if (globalThis.rcIcon) b.append(globalThis.rcIcon(icon, 15));
    return b;
  }

  const FOLDER = "/app-preview/";
  const ERRORS = {
    network_error: "Something did not load",
    console_error: "The app wrote an error",
    uncaught_error: "A script stopped",
    unhandled_rejection: "A script stopped",
  };

  let dock = null;
  let previewFrame = null;
  let previewNote = null;
  let saidEl = null;
  let sourceSel = null;
  let serverBtn = null;
  let errorsBtn = null;
  let errorsEl = null;
  let outputBtn = null;
  let outputEl = null;
  let dataEl = null;
  let partBtn = null;
  let activePreviewUrl = FOLDER;
  let customPorts = [];
  let runtimeErrors = [];
  let isNarrow = false;

  // ---- a new app ----------------------------------------------------------------------------------------------------

  function openNewAppModal(prefillIdea = "") {
    const idea = textField({ rows: 4, required: true, value: prefillIdea, placeholder: "A board for our team, with one habit for each of us and how many days in a row we kept it" });
    const name = textField({ value: "" });
    const kind = choiceField([["interactive_web", "An app"], ["tool_dashboard", "A tool or an overview"], ["landing_page", "A page about a product"]]);
    const page = textField({ value: "", inputMode: "url", placeholder: "https://example.com" });
    const said = make("p", null);
    said.setAttribute("role", "status");
    said.hidden = true;
    let taken = "";
    const take = btn("Take its look", "button", async (b) => {
      if (!page.value.trim()) return page.focus();
      b.disabled = true;
      said.hidden = true;
      try {
        const look = await globalThis.RecodeVisualIntake.extractUrlBlueprint(page.value.trim(), true);
        // What the person wrote stays, and what an earlier page gave does not.
        const own = taken && idea.value.endsWith(taken) ? idea.value.slice(0, -taken.length) : idea.value;
        taken = look.blueprint_prompt || "";
        idea.value = [own.trim(), taken].filter(Boolean).join("\n\n");
        said.textContent = `Colors, fonts and headings of ${look.title || page.value.trim()} are in the text above.`;
      } catch (error) {
        said.textContent = `The page could not be read. ${error.message}`;
      } finally {
        said.hidden = false;
        b.disabled = false;
      }
    });
    openSheet("New app", sheetForm([
      sheetField("What it should do", idea),
      partOf("div", "field-with-button", sheetField("Look like this web page", page), take),
      said,
      partOf("div", "orch-field-pair", sheetField("Name", name, "Empty, it is the first words of the text."), sheetField("Kind", kind)),
      make("p", null, "It gets a folder of its own in RecodeingApps in your home folder, and opens beside the chat. The agent starts at once."),
    ], "Create app", async () => {
      const made = await api("POST", "/api/apps/create", {
        idea: idea.value.trim(),
        name: name.value.trim() || undefined,
        template: kind.value,
      });
      closeSheet();
      globalThis.recodeProjectSwitched?.();
      showErrors([]);
      const folder = document.getElementById("workspace-name");
      if (folder && made.project_name) folder.textContent = made.project_name;
      document.getElementById("nav-session")?.click();
      openLivePreviewDock(made.preview_url || FOLDER);
      // What was not sent in the chats of the other project stays in the box.
      if (made.kickoff_prompt) void submitPromptText(made.kickoff_prompt);
    }));
  }

  // ---- the preview --------------------------------------------------------------------------------------------------

  // Points the frame at `url` on the preview origin (ui/preview-origin.js), with a fresh copy of
  // a served page. When the address cannot be loaded, the reason is shown in place of the frame.
  function loadPreviewFrame(url) {
    if (!previewFrame) return;
    const builtHere = /^(blob|data):/i.test(url);
    const fresh = builtHere ? url : `${url}${url.includes("?") ? "&" : "?"}t=${Date.now()}`;
    const target = globalThis.RecodePreviewOrigin.frameTarget(fresh, location, { hasSession: Boolean(token()) });
    previewFrame.hidden = Boolean(target.error);
    previewNote.hidden = !target.error;
    previewNote.textContent = target.error || "";
    if (target.error) return;
    previewFrame.setAttribute("sandbox", target.sandbox);
    previewFrame.src = target.src;
  }

  function setPreviewUrl(url) {
    activePreviewUrl = url || FOLDER;
    if (sourceSel && Array.from(sourceSel.options).some((o) => o.value === activePreviewUrl)) sourceSel.value = activePreviewUrl;
    loadPreviewFrame(activePreviewUrl);
  }

  /** What came of a press, under the bar. Without words the line is gone. */
  function say(text = "") {
    saidEl.textContent = text;
    saidEl.hidden = !text;
  }

  /** Does `work` for a press on `b`: it waits meanwhile, and what went wrong is said under the bar. */
  const act = (work) => async (b) => {
    b.disabled = true;
    say();
    try { await work(b); } catch (error) { say(error.message); } finally { b.disabled = false; }
  };

  async function refreshDevServers({ showsFirst = false, mayShowFirst = false } = {}) {
    if (!sourceSel || globalThis.RecodeBrowserOS?.isStandalone?.()) return;
    // Asked again with every reload: until then the bar stays as it is.
    const info = await api("GET", "/api/dev-servers").catch(() => null);
    if (!info) return;
    const servers = (Array.isArray(info.servers) ? info.servers : []).filter((one) => one?.proxy_url);
    const sources = new Map([[FOLDER, "This folder"]]);
    for (const one of servers) sources.set(one.proxy_url, one.hint ? one.hint.replace(/ \(:(\d+)\)$/, ", port $1") : `Port ${one.port}`);
    for (const port of customPorts) if (!sources.has(`/dev-proxy/${port}/`)) sources.set(`/dev-proxy/${port}/`, `Port ${port}`);
    sourceSel.replaceChildren(...[...sources, ["__custom__", "Another port…"]].map(([value, name]) => Object.assign(make("option", null, name), { value })));
    sourceSel.value = sources.has(activePreviewUrl) ? activePreviewUrl : FOLDER;

    const isRunning = Boolean(info.managed_running);
    serverBtn.hidden = !(isRunning || info.can_start_dev);
    serverBtn.dataset.running = isRunning ? "1" : "0";
    serverBtn.textContent = isRunning ? "Stop the app" : "Start the app";
    serverBtn.title = `${isRunning ? "Stops" : "Runs"} ${(isRunning ? info.managed_command : info.dev_command) || "the program that package.json names"}`;

    const wrong = Number(info.error_log_count || 0);
    outputBtn.hidden = !(isRunning || Number(info.log_count || 0) > 0);
    outputBtn.classList.toggle("danger", wrong > 0);
    outputBtn.textContent = wrong > 0 ? `Output, ${wrong} error${wrong === 1 ? "" : "s"}` : "Output";

    const isFolderWithout = mayShowFirst && activePreviewUrl === FOLDER && (info.can_start_dev || !info.has_static_index);
    if (servers.length > 0 && (showsFirst || isFolderWithout)) setPreviewUrl(servers[0].proxy_url);
  }

  const toggleServer = act(async (b) => {
    if (b.dataset.running === "1") {
      await api("POST", "/api/dev-servers/stop", {});
      return refreshDevServers();
    }
    const name = b.textContent;
    b.textContent = "Starting…";
    try {
      const started = await api("POST", "/api/dev-servers/start", {});
      await refreshDevServers({ showsFirst: Boolean(started?.servers?.[0]?.proxy_url) });
    } finally {
      if (b.textContent === "Starting…") b.textContent = name;
    }
  });

  function askForPort() {
    const port = textField({ value: "5173", inputMode: "numeric" });
    openSheet("Another port", sheetForm([
      sheetField("Port", port, "Of a program that runs on this computer, from 1024 to 65535."),
    ], "Show", async () => {
      const number = Number(port.value.trim());
      if (!Number.isInteger(number) || number < 1024 || number > 65535) throw new Error("A port is a number from 1024 to 65535.");
      if (!customPorts.includes(number)) customPorts.push(number);
      closeSheet();
      setPreviewUrl(`/dev-proxy/${number}/`);
      await refreshDevServers();
    }));
  }

  // ---- errors in the app --------------------------------------------------------------------------------------------

  function formatFixPrompt(errors) {
    const lines = errors.slice(-6).map((e, idx) => {
      const loc = e.source ? ` (${e.source}${e.line ? `:${e.line}` : ""})` : "";
      const stackLine = e.stack ? `\n   Stack: ${String(e.stack).split("\n").slice(0, 3).join(" | ")}` : "";
      return `${idx + 1}. [${e.kind}] ${e.message}${loc}${stackLine}`;
    });
    return `Fix the following live runtime error(s) detected in the app preview and verify the app runs cleanly with zero console or network errors:\n\n${lines.join("\n")}`;
  }

  /** The file of this folder that `source`, an address in the preview, is served from. Empty when it is none. */
  const fileOf = (source) => {
    const file = String(source || "").replace(/^https?:\/\/[^/]+/, "").replace(/^\/(?:app-preview|dev-proxy\/\d+)\//, "").replace(/[?#].*$/, "");
    return file.startsWith("/") ? "" : file;
  };

  function showErrors(errors) {
    runtimeErrors = errors;
    if (!dock) return;
    const count = `${errors.length} error${errors.length === 1 ? "" : "s"}`;
    errorsBtn.hidden = errors.length === 0;
    errorsBtn.textContent = count;
    if (errors.length === 0) errorsEl.hidden = true;
    errorsEl.replaceChildren(panelHead(`${count} in the app`,
      btn("Fix all", "button btn-xs", () => void submitPromptText(formatFixPrompt(runtimeErrors)), "Asks the agent in this chat"),
      btn("Clear", "button btn-xs", act(async () => {
        await api("DELETE", "/api/runtime/telemetry");
        showErrors([]);
      }))));
    for (const one of errors.slice(-8).reverse()) errorsEl.append(errorRow(one));
  }

  function errorRow(one) {
    const file = fileOf(one.source);
    const where = one.source ? `, in ${file || one.source}${one.line ? `, line ${one.line}` : ""}` : "";
    const acts = make("div", "rebot-card-actions");
    acts.append(btn("Fix", "button btn-xs", () => void submitPromptText(formatFixPrompt([one])), "Asks the agent in this chat"));
    if (file) acts.append(btn("Open the file", "button btn-xs", () => globalThis.RecodeStudioHub?.openInEditor?.(file, one.line || 1), "In your editor, at this line"));
    return partOf("article", "rebot-card", make("code", null, one.message || ""), make("div", "rebot-card-meta", `${ERRORS[one.kind] ?? "An error"}${where}`), acts);
  }

  async function loadErrors() {
    const data = await api("GET", "/api/runtime/telemetry").catch(() => null);
    if (Array.isArray(data?.errors)) showErrors(data.errors);
  }

  // ---- the preview's own panels: errors, output and data --------------------------------------------------------------

  const panelHead = (name, ...actions) => partOf("div", "rebot-card-top", make("strong", null, name), partOf("div", "rebot-card-actions", ...actions));

  /** Opens `panel`, or closes it when it is open. `load` fills it. */
  const toggle = (panel, load) => async () => {
    panel.hidden = !panel.hidden;
    if (!panel.hidden) await load?.();
  };

  async function fillPanel(panel, fill) {
    if (panel.children.length === 0) panel.replaceChildren(make("p", null, "Loading…"));
    try { panel.replaceChildren(...await fill()); } catch (error) { panel.replaceChildren(make("p", "app-live-wrong", error.message)); }
  }

  const loadOutput = () => fillPanel(outputEl, async () => {
    const data = await api("GET", "/api/dev-servers/logs");
    const lines = Array.isArray(data.lines) ? data.lines : [];
    const last = lines.slice(-24).map((l) => `[${l.stream}] ${l.line}`).join("\n");
    const actions = [
      btn("Reload", "button btn-xs", () => void loadOutput()),
      btn("Clear", "button btn-xs", act(async () => {
        await api("DELETE", "/api/dev-servers/logs");
        await loadOutput();
        await refreshDevServers();
      })),
    ];
    if (lines.some((l) => l.is_error)) {
      actions.unshift(btn("Fix", "button btn-xs", () => void submitPromptText(
        `Fix the following backend / dev-server error from the live server logs and verify it builds and responds cleanly:\n\n\`\`\`text\n${last}\n\`\`\``,
      ), "Asks the agent in this chat"));
    }
    if (lines.length === 0) return [panelHead("What the app says", ...actions), make("p", null, "It has said nothing yet.")];
    const said = partOf("pre", "app-live-output", ...lines.slice(-60).map((l) => make("span", l.is_error ? "is-error" : null, `${l.line}\n`)));
    return [panelHead("What the app says", ...actions), said];
  });

  /** What the app keeps in this browser, when no server runs. */
  function loadBrowserPortableDb() {
    const active = globalThis.RecodeBusinessStarters?.getCurrentBundle?.();
    const slug = active?.slug || "starter";
    try {
      const kept = JSON.parse(localStorage.getItem(`recode_portable_db_${slug}`) || "null");
      if (kept && typeof kept === "object") return { slug, ...kept };
    } catch {}
    return { slug, kv: active?.seed?.kv || {}, collections: active?.seed?.collections || {} };
  }

  const loadData = () => fillPanel(dataEl, async () => {
    const db = globalThis.RecodeBrowserOS?.isStandalone?.() ? loadBrowserPortableDb() : await api("GET", "/api/app-db/export");
    const kept = db.collections && typeof db.collections === "object" ? db.collections : {};
    const lists = Array.isArray(kept) ? kept.map((one) => [one.name, one.sample || []]) : Object.entries(kept);
    const settings = Object.keys(db.kv || {}).length > 0 ? [make("code", null, `Settings: ${JSON.stringify(db.kv)}`)] : [];
    const head = panelHead("Data of the app", btn("Reload", "button btn-xs", () => void loadData()));
    if (lists.length + settings.length === 0) return [head, make("p", null, "The app has kept nothing yet. What you write into it here is listed, and you can download it as a CSV file.")];
    return [head, ...lists.map(([name, rows]) => dataRow(db.slug, name, Array.isArray(rows) ? rows : [])), ...settings];
  });

  function dataRow(slug, name, rows) {
    const download = btn("Download as CSV", "button btn-xs", () => globalThis.RecodeBusinessStarters?.downloadCsv?.(`${slug}-${name}.csv`, rows));
    return partOf("article", "rebot-card",
      partOf("div", "rebot-card-top", make("div", "rebot-card-title", `${name}, ${rows.length} ${rows.length === 1 ? "entry" : "entries"}`), download),
      make("code", null, JSON.stringify(rows.slice(-2))));
  }

  // ---- the preview's bar --------------------------------------------------------------------------------------------

  /** Whether the next click in the app picks a part of it. The page in the frame forgets it with every reload. */
  function pickPart(on) {
    partBtn?.setAttribute("aria-pressed", String(on));
    previewFrame?.contentWindow?.postMessage({ type: "recode-tap-mode", enabled: on }, "*");
  }
  const picksPart = () => partBtn?.getAttribute("aria-pressed") === "true";

  async function lookAtApp() {
    // The answer belongs to the chat that is open now, whichever is open when it comes.
    const chat = document.getElementById("timeline");
    const seen = await api("POST", "/api/visual/audit", { viewport: isNarrow ? "mobile" : "desktop" });
    globalThis.RecodeWorkReceipt?.appendVisualAuditEntry?.(seen, chat);
  }

  function buildDock() {
    const own = { left: make("div", "app-live-left"), right: make("div", "app-live-right") };
    const panel = () => Object.assign(make("div", "app-live-panel"), { hidden: true });
    [errorsEl, outputEl, dataEl] = [panel(), panel(), panel()];

    sourceSel = choiceField([[FOLDER, "This folder"]]);
    sourceSel.id = "app-dev-source-sel";
    sourceSel.title = "What is shown: the files of this folder, or a program that runs on this computer";
    sourceSel.setAttribute("aria-label", "What is shown");
    sourceSel.addEventListener("change", () => {
      if (sourceSel.value !== "__custom__") return setPreviewUrl(sourceSel.value);
      sourceSel.value = activePreviewUrl;
      askForPort();
    });
    serverBtn = btn("Start the app", "button btn-xs", toggleServer);
    serverBtn.id = "app-dev-server-btn";
    serverBtn.hidden = true;
    errorsBtn = btn("", "button btn-xs danger", toggle(errorsEl), "What went wrong in the app");
    errorsBtn.hidden = true;
    outputBtn = btn("Output", "button btn-xs", toggle(outputEl, () => loadOutput()), "What the app says in a terminal");
    outputBtn.id = "app-server-logs-btn";
    outputBtn.hidden = true;
    own.left.append(iconBtn("refresh", "Reload the preview", () => reloadPreview()), make("span", "app-live-name", "Preview"),
      partOf("span", "rc-dev-source-host", sourceSel), serverBtn, errorsBtn, outputBtn);

    partBtn = btn("Change a part", "button btn-xs", () => pickPart(!picksPart()), "Click a part of the app, then write what should change");
    partBtn.id = "app-tap-edit-btn";
    partBtn.setAttribute("aria-pressed", "false");
    const dataBtn = btn("Data", "button btn-xs", toggle(dataEl, () => loadData()), "What the app has kept, to look at and to download");
    dataBtn.id = "app-records-csv-btn";
    const sizeBtn = iconBtn("phone", "As wide as a phone", (b) => {
      isNarrow = !isNarrow;
      dock.classList.toggle("is-mobile-frame", isNarrow);
      b.setAttribute("aria-pressed", String(isNarrow));
    });
    const checkBtn = iconBtn("pin", "Keep a check of this page", act(async () => {
      await globalThis.RecodePins.pinCurrentState();
      say("What index.html shows now is a standing check. More, Standing checks says whether it still holds.");
    }), "Know later when index.html loses what it shows now");
    const drawBtn = iconBtn("camera", "Draw on a screenshot", () => globalThis.RecodeVisualIntake?.openAnnotator?.(""));
    const lookBtn = iconBtn("eye", "Look for errors", act(lookAtApp), "Takes a picture of the app, lists what is broken and asks a model what to improve. The answer is in the chat");
    for (const one of [checkBtn, drawBtn, lookBtn]) one.classList.add("rc-dev-only-ctrl");
    own.right.append(partBtn, dataBtn, sizeBtn, checkBtn, drawBtn, lookBtn,
      btn("Publish", "button primary btn-xs", () => globalThis.RecodeShip?.openModal?.("app"), "Put this app online"),
      iconBtn("close", "Close the preview", () => closeLivePreviewDock()));

    saidEl = make("p", "app-live-said");
    saidEl.setAttribute("role", "status");
    saidEl.hidden = true;
    previewFrame = make("iframe", "app-live-iframe");
    previewFrame.title = "Preview of the app";
    previewFrame.setAttribute("sandbox", "");
    previewFrame.addEventListener("load", () => { if (picksPart()) pickPart(true); });
    previewNote = make("p", "app-live-note");
    previewNote.hidden = true;

    dock = partOf("aside", "app-live-dock", partOf("div", "app-live-bar", own.left, own.right), saidEl, errorsEl, outputEl, dataEl,
      partOf("div", "app-live-stage", previewFrame, previewNote));
    dock.id = "app-live-dock";
    showErrors(runtimeErrors);
    return dock;
  }

  function openLivePreviewDock(url = FOLDER) {
    const views = document.getElementById("workspace-views");
    if (!views) return;
    views.classList.add("has-live-app-dock");
    if (!dock) views.append(buildDock());
    dock.hidden = false;
    setPreviewUrl(url);
    void refreshDevServers({ mayShowFirst: url === FOLDER });
    void loadErrors();
  }

  function reloadPreview() {
    if (!previewFrame || !dock || dock.hidden) return;
    showErrors([]);
    void api("DELETE", "/api/runtime/telemetry").catch(() => {});
    if (globalThis.RecodeBrowserOS?.isStandalone?.()) {
      void api("GET", "/api/apps/preview").then((r) => { if (r?.preview_url) loadPreviewFrame(r.preview_url); }).catch((error) => say(error.message));
      return;
    }
    loadPreviewFrame((activePreviewUrl || FOLDER).split("?")[0]);
    void refreshDevServers();
  }

  function closeLivePreviewDock() {
    document.getElementById("workspace-views")?.classList.remove("has-live-app-dock");
    if (!dock) return;
    dock.hidden = true;
    pickPart(false);
  }

  function listenPreviewMessages() {
    window.addEventListener("message", (ev) => {
      if (!ev.data || typeof ev.data !== "object") return;
      if (!globalThis.RecodePreviewOrigin.isFromFrame(ev, previewFrame)) return;
      if (ev.data.type === "recode-runtime-error" && ev.data.entry) {
        const entry = ev.data.entry;
        const prev = runtimeErrors.at(-1);
        if (!prev || prev.message !== entry.message || prev.kind !== entry.kind) showErrors([...runtimeErrors, entry].slice(-40));
        return;
      }
      // The app can say this at any time. It counts only while somebody chooses a part of it.
      if (ev.data.type !== "recode-element-picked" || !picksPart()) return;
      pickPart(false);
      const inOneLine = (words) => String(words || "").replace(/\s+/g, " ").trim().slice(0, 200);
      const selector = inOneLine(ev.data.selector) || "element";
      const text = inOneLine(ev.data.text);
      const box = document.getElementById("prompt");
      if (!box) return;
      if (box.value.trimStart().startsWith("!")) {
        say("There is a command in the message box. Run it or clear it, then choose the part again.");
        return;
      }
      // What is in the box already stays before it.
      box.value = [box.value.trim(), `Update ${text ? `\`${selector}\` ("${text}")` : `\`${selector}\``}: `].filter(Boolean).join("\n\n");
      box.dispatchEvent(new Event("input", { bubbles: true }));
      box.focus();
    });
  }

  // After a turn that wrote a web page, the latest-turn bar offers to open it beside the chat.
  function offerPreview(target) {
    const offer = document.getElementById("receipt-preview");
    if (!offer) return;
    offer.hidden = !target;
    if (!target) return;
    offer.dataset.target = target;
    if (offer.dataset.bound) return;
    offer.dataset.bound = "1";
    offer.addEventListener("click", (event) => {
      // The button sits in the bar's <summary>: a plain click would also fold the details open.
      event.preventDefault();
      event.stopPropagation();
      globalThis.RecodeAppCreator.openPreview(offer.dataset.target);
    });
  }

  function mountTopbarPreviewButton() {
    const actions = document.querySelector(".topbar .top-actions");
    if (!actions || document.getElementById("app-new-trigger")) return;
    const newB = btn("New app", "button quiet theme-trigger", () => openNewAppModal(), "From an idea, with a live preview");
    globalThis.rcSetIconText?.(newB, "new-app", "New app", 13);
    newB.id = "app-new-trigger";
    actions.insertBefore(newB, actions.firstChild);
  }

  function boot() {
    mountTopbarPreviewButton();
    listenPreviewMessages();
    globalThis.RecodeAppCreator = {
      openNewApp: openNewAppModal,
      openPreview: openLivePreviewDock,
      offerPreview,
      reloadPreview,
      closePreview: closeLivePreviewDock,
      getRuntimeErrors: () => runtimeErrors.slice(),
    };
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else boot();
})();

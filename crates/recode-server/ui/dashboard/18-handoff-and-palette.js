
function collectHandoffBrief(nextGoal) {
  const project = safe(ui.project?.textContent || "Current workspace");
  const model = safe(ui.model?.textContent || "Default model");
  const perm = safe(ui["perm-label"]?.textContent || currentPermissionMode);
  const changedCount = Array.isArray(changesState?.files) ? changesState.files.length : 0;
  const snippets = [];
  if (ui.timeline) {
    const items = Array.from(ui.timeline.querySelectorAll(".entry"));
    for (const el of items.slice(-6)) {
      const heading = el.querySelector(".entry-head")?.textContent?.trim() || "";
      const body = el.querySelector(".entry-main > :not(.entry-head)")?.textContent?.trim() || "";
      const combined = [heading, body].filter(Boolean).join(": ").replace(/\s+/g, " ").trim();
      if (combined) {
        snippets.push(`- ${combined.slice(0, 220)}`);
      }
    }
  }
  const lines = [
    "Handoff from previous thread:",
    `- Project: ${project} | Model: ${model} | Permissions: ${perm}`,
  ];
  if (changedCount > 0) {
    lines.push(`- Uncommitted workspace changes: ${changedCount} file(s)`);
  }
  if (fieldState?.url && fieldState.url !== "about:blank") {
    lines.push(`- Active Field tab: ${safe(fieldState.url)}`);
  }
  if (snippets.length > 0) {
    lines.push("Recent thread context:", ...snippets);
  }
  lines.push(
    "",
    `Next goal: ${nextGoal || "[Describe the next milestone you want to tackle in this fresh thread]"}`,
  );
  return lines.join("\n").slice(0, 2200);
}

function closeHandoffModal() {
  if (ui["handoff-modal"]) ui["handoff-modal"].hidden = true;
}

function openHandoffPreview(goalText) {
  closeTransientPopovers("handoff-modal");
  const goal = safe(goalText || "").trim();
  const brief = collectHandoffBrief(goal);
  if (!ui["handoff-modal"]) {
    void finalizeHandoffWithBrief(brief);
    return;
  }
  if (ui["handoff-goal-input"]) ui["handoff-goal-input"].value = goal;
  if (ui["handoff-brief-input"]) ui["handoff-brief-input"].value = brief;
  ui["handoff-modal"].hidden = false;
  ui["handoff-brief-input"]?.focus();
}

async function finalizeHandoffWithBrief(briefText) {
  closeHandoffModal();
  const text = String(briefText || "").trim();
  const started = startNewSession();
  // A new chat is on the screen at once. Where there is one agent only, its session starts again first.
  if (sessionMode !== "live") await started;
  if (ui.prompt) {
    ui.prompt.value = text;
    ui.prompt.focus();
    ui.prompt.setSelectionRange(text.length, text.length);
  }
  if (ui["compose-hint"]) {
    ui["compose-hint"].textContent = "Handoff ready — review & press Send";
  }
  setStatus("Handoff ready", "Fresh thread initialized with edited brief");
}

async function performThreadHandoff(goalText) {
  openHandoffPreview(goalText);
}

async function runOracleConsultation(questionText) {
  const q = safe(questionText || "").trim();
  if (!q) {
    switchView("session");
    if (ui.prompt) {
      ui.prompt.value = "/oracle ";
      ui.prompt.focus();
    }
    setStatus("Oracle ready", "Enter a question after /oracle");
    return;
  }
  const here = stayHere();
  switchView("session");
  setStatus("Oracle consulting", "Inspecting codebase read-only");
  try {
    const res = await fetch("/api/agents/oracle", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ question: q }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      here(() => {
        entry("warning", "Oracle", "error", data.message || `HTTP ${res.status}`);
        setStatus("Ready", "Waiting for your next instruction");
      });
      return;
    }
    const engineTag = data.engine === "llm" ? "LLM" : "Local";
    const row = here(() => entry(
      "assistant",
      "Oracle",
      `${data.model || "Oracle"} · ${engineTag} · ${data.mode || "read-only"}`,
      data.summary || "Oracle completed read-only analysis.",
      "",
      { forkable: true },
    ));
    const body = row.querySelector(".entry-main");
    if (body && Array.isArray(data.findings) && data.findings.length > 0) {
      const list = document.createElement("ul");
      list.className = "agent-report-list";
      for (const item of data.findings) {
        const li = document.createElement("li");
        li.className = "agent-report-item";
        const head = document.createElement("div");
        head.className = "agent-report-head";
        const strong = document.createElement("strong");
        strong.textContent = safe(item.title || "Finding");
        head.append(strong);
        if (item.path) {
          const jump = document.createElement("button");
          jump.type = "button";
          jump.className = "button quiet tiny";
          jump.textContent = safe(item.path);
          jump.addEventListener("click", () => {
            switchView("files");
            void openEditorFile(item.path);
          });
          head.append(jump);
        }
        const pre = document.createElement("pre");
        pre.className = "agent-report-code";
        pre.textContent = safe(item.detail || "");
        li.append(head, pre);
        list.append(li);
      }
      body.append(list);
    }
    here(() => setStatus("Ready", "Oracle read-only review complete"));
  } catch {
    here(() => {
      entry("warning", "Oracle", "offline", "Could not reach Oracle endpoint.");
      setStatus("Ready", "Waiting for your next instruction");
    });
  }
}

function attachSplitter({ el, onDrag, onReset, onNudge }) {
  if (!el) return;
  let dragging = false;
  const finishDrag = (event) => {
    if (!dragging) return;
    dragging = false;
    el.classList.remove("is-dragging");
    document.body.classList.remove("is-resizing");
    if (event && el.hasPointerCapture?.(event.pointerId)) {
      el.releasePointerCapture(event.pointerId);
    }
    saveLayoutState();
  };
  el.addEventListener("pointerdown", (event) => {
    if (event.button !== 0) return;
    event.preventDefault();
    dragging = true;
    el.classList.add("is-dragging");
    document.body.classList.add("is-resizing");
    el.setPointerCapture?.(event.pointerId);
  });
  el.addEventListener("pointermove", (event) => {
    if (!dragging) return;
    onDrag(event);
    applyLayoutState();
  });
  el.addEventListener("pointerup", finishDrag);
  el.addEventListener("pointercancel", finishDrag);
  el.addEventListener("dblclick", () => {
    onReset();
    applyLayoutState();
    saveLayoutState();
  });
  el.addEventListener("keydown", (event) => {
    if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
      event.preventDefault();
      onNudge(event.key === "ArrowRight" ? 1 : -1);
      applyLayoutState();
      saveLayoutState();
    }
  });
}

// Search (⌘K): the chats, the files, the screens and what can be done here, in one list.

/** What the screens are for, in the order of the side bar, with the key and other words for them. */
const SCREENS = [
  ["session", "The chat you have open", "⌘1", "conversation thread message"],
  ["files", "Look at and change the files of this folder", "⌘7", "editor code tree explorer"],
  ["swarms", "Several agents on one task", "", "team parallel agents"],
  ["pressings", "Pages that agents published for you", "", "artifacts published versions gallery"],
  ["bots", "Agents that keep working on a project", "", "schedule slack always assistant"],
  ["swarm", "AGENTS.md, skills, tools and which model does what", "⌘3", "toolbox hooks routing orchestration"],
  ["sandbox", "Try commands in a separate copy of your project", "⌘4", "linux vm machine"],
  ["field", "The browser that agents use", "⌘6", "web page webmcp field"],
  ["cli", "Claude Code, Codex or Pi in a terminal", "⌘5", "command line shell"],
  ["labs", "Compare two models, and commands that run at set times", "", "arena automations cron schedule shared phone pairing"],
  ["sessions", "Every chat of this folder", "⌘2", "saved sessions past conversations"],
];

/** All that Search offers except the files, of which there may be thousands. The order is the one of the empty search. */
function searchEntries() {
  const all = [];
  const of = (kind) => (title, detail, words, run, keys = "") => all.push({ kind, title, detail, words, run, keys });
  const [chat, screen, action, command, theme] = ["Chat", "Screen", "Action", "Command", "Theme"].map(of);
  const press = (id) => () => document.getElementById(id)?.click();
  const parts = globalThis;

  for (const { key, title, does, about } of allChats()) {
    if (key !== shown) chat(title, does, about, () => goToChat(key));
  }

  const views = getViewMap();
  screen("Home", "What needs you, what is running and your last chats", "start overview dashboard", () => switchView("home"));
  screen("Board", "Tasks, swarms and background runs, and what waits for you", "kanban coordinator inbox review merge worktree", () => switchView("board"));
  screen("Changes", "What is different in your files", "diff git review undo", () => openChangesModal());
  screen("Background runs", "Work that goes on while you do something else", "walk away parallel worktree spend", () => switchView("walkaway"));
  for (const [view, detail, keys, words] of SCREENS) screen(views[view].label, detail, words, () => switchView(view), keys);
  screen("Plugins", "Small apps, each with only the rights you give it", "extensions apps", () => switchView("plugins"));

  action("New chat", "The others go on", "conversation fresh thread", press("rail-new-chat-btn"));
  action("Open a folder", "Any folder on this computer", "project workspace directory switch", () => parts.RecodeRebotHome?.openFolder());
  action("Clone a project from GitHub", "Give its owner and name, and work on it here", "add project repo repository", () => parts.RecodeCloudOnboard?.openAddProject());
  action("Choose a model", "Your plans, your keys and the models on this computer", "connect chatgpt claude deepseek openai gemini api key provider switch", () => openModelsModal());
  action("What the agent may do", "Ask first, this project or full access", "permissions safety allow auto approve sandbox network internet", press("perm-trigger"));
  action("What needs me?", "A short answer about what waits for you", "status briefing summary voice", () => void askWhatNeedsMe());
  action("Debug this chat", "Every step of the agent, with its time, its cost and what it saw", "debugger timeline trace profile replay time travel fork inspect", () => void toggleDebugger(), "⌘J");
  action("Continue in a new chat", "Takes a short summary of this one along", "handoff compact carry branch", () => void performThreadHandoff(""));
  action("Get a second opinion", "A careful answer that changes nothing", "oracle deep reason architecture debug", () => void runOracleConsultation(""));
  action("Pause or resume the agent", "Nothing is lost in between", "suspend takeover", () => parts.RecodeCoopBrowser?.toggleAgentPause());
  action("Appearance", "Colors, text and pictures behind the page", "theme style font dark light", () => openThemePopover());
  action("Restyle one part of the page", "Pick it, or hold ⌥ and click it", "inspect css element color padding size", () => parts.RecodePick?.start());
  action(`${layoutState.railCollapsed ? "Show" : "Hide"} the side bar`, "", "sidebar left rail collapse toggle", () => toggleRail(), "⌘B");
  action(`${appShell?.classList.contains("inspector-collapsed") ? "Show" : "Hide"} the session details`, "", "inspector right drawer toggle", () => toggleInspector(), "⌘I");
  action("Focus on the chat", "Hides both side panels, or brings them back", "zen fullscreen sidebars", () => toggleFocusMode());
  action("Reset the panel sizes", "", "width resize splitter default", () => resetLayoutSizes());
  const beside = [["field", "Browser", "⌘\\"], ["files", "Files"], ["cli", "CLI"], ["sandbox", "Sandbox"]];
  for (const [view, name, keys] of beside) action(`${name} beside the chat`, "", "split side by side pane", () => setSplitView(view), keys);
  if (layoutState.splitView) {
    action("Close the second pane", "", "split off single", () => setSplitView("off"));
    action("Swap the two panes", "", "split flip left right", () => swapSplitPanes());
  }
  action("Comment on a page in the browser", "Click any part of it to leave a note", "coop annotate pin screenshot", () => {
    setSplitView("field");
    parts.RecodeCoopBrowser?.toggleAnnotate();
  });
  action("Voice, sharing and notifications", "Talk to it, share this session, get told when it is done", "voice orb roam share push multiplayer", () => void parts.RecodeRoamVoice?.open());
  action("Alerts on your phone", "Through ntfy, Discord or Slack", "push notifications ping iphone android", () => {
    switchView("home");
    void parts.RecodeCloudOnboard?.openPhoneAlerts();
  });
  action("Send a test alert", "To see that they reach you", "ping push notification phone verify", () => void sendTestAlert());
  action("Create a preview link", "Share what you are building and collect comments on it", "portal live url dev port tap", () => parts.RecodeRebotHome?.openNewPortal());
  action("Create an always-on app", "A small web app that keeps running on your server", "new box host service dashboard wiki", () => parts.RecodeRebotHome?.openNewBox());
  action("Connect a Mac for builds", "For apps that only a Mac can build", "mini satellite enroll ios xcode runner tailscale", () => parts.RecodeRebotHome?.openEnrollMac());
  action("Import files", "From a folder, a public GitHub project or a .zip", "clone upload", () => {
    switchView("files");
    if (ui["files-import-bar"]) ui["files-import-bar"].hidden = false;
    ui["import-gh-input"]?.focus();
  });
  action("Download the files as a .zip", "Of the version that runs in the browser alone", "export workspace", () => void exportBrowserZipUi());
  action("Project scores", "Exact targets for speed, size and tests", "uphill climb metrics benchmark opportunities", () => openClimb());
  action("Test the graphics chip", "A short measurement, for models that run in the browser", "webgpu gpu shader compute benchmark", () => {
    openModelsModal();
    void runWebGpuBenchUi();
  });
  action("Check the version without a server", "Whether Recodeing can run in this browser alone", "wasm browser os", () => {
    openModelsModal();
    void verifyWasmUi();
  });
  const labels = parts.RecodeAgentReady?.isClearLabelsOn?.();
  action(labels ? "Hide the extra button labels" : "Show a label on every button", "", "clear labels accessibility vision readable text hover", () => parts.RecodeAgentReady?.setClearLabels(!labels, true));
  const tools = document.getElementById("rail-tools-toggle")?.getAttribute("aria-expanded") === "true";
  action(`${tools ? "Hide" : "Show"} the tools in the side bar`, "", "expand collapse folder", press("rail-tools-toggle"));
  action("Keyboard shortcuts", "", "help keys guide quickstart", () => openShortcuts(), "?");
  if (globalThis.location?.protocol === "https:") {
    action("Copy the private link to this page", "To open it on a phone or another computer", "cloud token iphone qr tailscale url", () => void copyPrivateLink());
  }

  for (const cmd of window.RecodeCommands?.commands || []) {
    command(cmd.usage, cmd.description, `${cmd.name} ${cmd.aliases.join(" ")}`, () => {
      if (!cmd.argHint) {
        void executeSlashCommand({ kind: "command", name: cmd.name, args: "", raw: `/${cmd.name}` });
        return;
      }
      switchView("session");
      if (!ui.prompt) return;
      ui.prompt.value = `/${cmd.name} `;
      updateSlashPalette();
      ui.prompt.focus();
    });
  }
  for (const one of loadedThemes) {
    theme(one.name, one.tagline || one.category || "", `theme style ${one.id}`, () => {
      activeThemeId = one.id;
      activeFontOverride = null;
      applyTheme(one, null);
      void persistThemeSelection(one.id, null);
    });
  }
  return all;
}

async function askWhatNeedsMe() {
  switchView("home");
  const body = JSON.stringify({ text: "What needs me?" });
  const res = await fetch("/api/bots/cloud/rebot", { method: "POST", credentials: "same-origin", headers: apiHeaders(true), body }).catch(() => null);
  const data = res?.ok ? await res.json().catch(() => ({})) : {};
  if (data.reply) showMagicToast("What needs you", safe(data.reply), "ok");
}

async function sendTestAlert() {
  try {
    await globalThis.RecodeCloudOnboard?.sendTestPing?.();
  } catch (error) {
    showMagicToast("No alerts yet", safe(error?.message || "Set them up first."), "");
    void globalThis.RecodeCloudOnboard?.openPhoneAlerts?.();
  }
}

async function copyPrivateLink() {
  const token = window.sessionStorage?.getItem("recode-session-token");
  if (!token) return showMagicToast("Nothing to copy", "Open this page with its private link first.", "error");
  const copied = await navigator.clipboard.writeText(`${window.location.origin}/#${token}`).then(() => true, () => false);
  showMagicToast(copied ? "Link copied" : "Not copied", copied ? "Whoever has it can use this page." : "The browser did not allow it.", copied ? "ok" : "error");
}

/** How well an entry fits what was typed: 0 when a word of that is nowhere in it. */
function searchFit({ title, detail, kind, words }, typed) {
  const [name, others] = [title.toLowerCase(), words.toLowerCase()];
  const said = typed.split(/\s+/);
  const everything = `${name} ${detail.toLowerCase()} ${kind.toLowerCase()} ${others}`;
  if (!said.every((word) => everything.includes(word))) return 0;
  const at = name.indexOf(typed);
  const whole = name === typed ? 100 : at === 0 ? 60 : at < 0 ? 0 : /[a-z0-9]/.test(name[at - 1]) ? 30 : 45;
  const fit = said.reduce((sum, word) => sum + (name.includes(word) ? 15 : 0) + (others.includes(word) ? 5 : 0), 1 + whole);
  // Somebody who wants a command types it with its slash, in the message box.
  return kind === "Command" && !typed.startsWith("/") ? Math.max(1, fit - 25) : fit;
}

/** What a file is worth beside the rest, by how well its path fits (see fileRank). */
const FILE_WORTH = [75, 72, 58, 40, 20];

/** What Search shows for `typed`, the likeliest first. */
function searchFor(typed) {
  const entries = searchEntries();
  const want = typed.trim().toLowerCase();
  if (!want) {
    const most = { Chat: 5, Screen: Infinity, Action: Infinity };
    return entries.filter(({ kind }) => (most[kind] ?? 0) > 0 && (most[kind] -= 1) >= 0);
  }
  const files = filesLike(want, 8, false).map(({ file: { path }, rank }) => {
    const at = path.lastIndexOf("/") + 1;
    const open = async () => {
      switchView("files");
      await openEditorFile(path);
    };
    return { kind: "File", title: path.slice(at), detail: path.slice(0, Math.max(0, at - 1)), run: () => void open(), keys: "", fit: FILE_WORTH[rank[0]] };
  });
  return [...entries.map((one) => ({ ...one, fit: searchFit(one, want) })), ...files]
    .filter(({ fit }) => fit > 0)
    .sort((a, b) => b.fit - a.fit)
    .slice(0, 40);
}

const SEARCH_GROUPS = { Chat: "Recent chats", Screen: "Go to", Action: "Actions" };

function drawSearch() {
  const list = ui["cmdk-list"];
  if (!list) return;
  const typed = safe(ui["cmdk-input"]?.value || "").trim();
  cmdkItems = searchFor(typed);
  list.replaceChildren();
  const make = (tag, className, text) => {
    const node = document.createElement(tag);
    node.className = className;
    node.textContent = safe(text);
    return node;
  };
  if (cmdkItems.length === 0) list.append(make("p", "cmdk-empty", `Nothing found for “${typed}”`));
  cmdkItems.forEach((one, at) => {
    // Without words the list is in groups. With them the likeliest is first, whatever it is.
    if (!typed && one.kind !== cmdkItems[at - 1]?.kind) list.append(make("p", "cmdk-group", SEARCH_GROUPS[one.kind]));
    const row = make("button", "cmdk-item", "");
    row.type = "button";
    row.id = `cmdk-opt-${at}`;
    row.setAttribute("role", "option");
    row.append(make("strong", "", one.title), make("span", "cmdk-detail", one.detail));
    if (one.keys) row.append(make("kbd", "", one.keys));
    else if (typed) row.append(make("span", "cmdk-cat", one.kind));
    row.addEventListener("click", () => chooseFound(one));
    row.addEventListener("pointermove", () => at !== cmdkActiveIndex && markFound(at, false));
    list.append(row);
  });
  markFound(0);
}

/** Row `at` is the one that Enter opens. */
function markFound(at, intoView = true) {
  cmdkActiveIndex = at;
  const input = ui["cmdk-input"];
  input?.removeAttribute("aria-activedescendant");
  for (const row of ui["cmdk-list"].querySelectorAll(".cmdk-item")) {
    const is = row.id === `cmdk-opt-${at}`;
    row.classList.toggle("active", is);
    row.setAttribute("aria-selected", is ? "true" : "false");
    if (!is) continue;
    input?.setAttribute("aria-activedescendant", row.id);
    if (intoView) row.scrollIntoView?.({ block: "nearest" });
  }
}

function chooseFound(one) {
  closeCmdk();
  one?.run();
}

// The names of the keys, the command key first: it is Ctrl on a keyboard that has none.
const COMMAND = /Mac|iP/.test(globalThis.navigator?.platform ?? "") ? "⌘" : "Ctrl";
const SHORTCUTS = {
  Chat: [
    ["Send, or steer the agent that works", "Enter"],
    ["Send when the agent is done, or allow what it asks for", COMMAND, "Enter"],
    ["A new line", "Shift", "Enter"],
    ["What you wrote before", "↑", "↓"],
    ["Quick, standard, thorough or only a plan", "Shift", "Tab"],
    ["A file, a command, or a command of your shell", "@", "/", "!"],
  ],
  Everywhere: [
    ["Search chats, files and actions", COMMAND, "K"],
    ["Show or hide the side bar", COMMAND, "B"],
    ["Show or hide the details of the chat", COMMAND, "I"],
    ["Open or close a second screen beside this one", COMMAND, "\\"],
    ["Open or close the debugger of the chat", COMMAND, "J"],
    ...["Chat", "History", "Rules and tools", "Sandbox", "CLI", "Browser", "Files"].map((name, at) => [`Go to ${name}`, COMMAND, String(at + 1)]),
    ["Draw on a screenshot", COMMAND, "Shift", "S"],
    ["Show or hide the names of the buttons", COMMAND, "Shift", "L"],
    ["Close what is open", "Esc"],
    ["These shortcuts", "?"],
  ],
  "In a file": [
    ["Save", COMMAND, "S"],
    ["Find and replace", COMMAND, "F"],
    ["Send the marked text to the chat", COMMAND, "L"],
    ["Make the lines a comment, or no longer", COMMAND, "/"],
  ],
};

function openShortcuts() {
  closeTransientPopovers();
  const row = ([what, ...keys]) => partOf("div", "shortcut-row", textIn("span", what), partOf("span", "shortcut-keys", ...keys.map((key) => textIn("kbd", key))));
  openSheet("Keyboard shortcuts", partOf("div", "sheet-form", ...Object.entries(SHORTCUTS).map(([group, rows]) => partOf("section", "shortcuts-group", textIn("h3", group), ...rows.map(row)))));
}
ui["shortcuts-trigger"]?.addEventListener("click", openShortcuts);

/** What had the focus before Search was opened. It gets it back, with the cursor where it was. */
let beforeSearch = null;

function openCmdk() {
  const modal = ui["cmdk-modal"];
  if (!modal) return;
  closeTransientPopovers("cmdk-modal");
  beforeSearch = document.activeElement;
  if (ui["cmdk-input"]) ui["cmdk-input"].value = "";
  modal.hidden = false;
  drawSearch();
  ui["cmdk-input"]?.focus();
  if (performance.now() - filesReadAt < FILES_FRESH_MS) return;
  void readFilesList().then((came) => {
    // Somebody who moves through the rows is not disturbed.
    if (came && !modal.hidden && ui["cmdk-input"]?.value && cmdkActiveIndex === 0) drawSearch();
  });
}

function closeCmdk() {
  if (!ui["cmdk-modal"] || ui["cmdk-modal"].hidden) return;
  ui["cmdk-modal"].hidden = true;
  beforeSearch?.focus?.();
  beforeSearch = null;
}

function initLayoutInteractions() {
  attachSplitter({
    el: ui["splitter-rail"],
    onDrag: (e) => {
      if (e.clientX < 115) {
        layoutState.railCollapsed = true;
      } else {
        layoutState.railCollapsed = false;
        layoutState.railWidth = clampNumber(e.clientX, 176, 360, LAYOUT_DEFAULTS.railWidth);
      }
    },
    onReset: () => {
      layoutState.railCollapsed = false;
      layoutState.railWidth = LAYOUT_DEFAULTS.railWidth;
    },
    onNudge: (dir) => {
      layoutState.railWidth = clampNumber(layoutState.railWidth + dir * 14, 176, 360, LAYOUT_DEFAULTS.railWidth);
    },
  });
  attachSplitter({
    el: ui["splitter-inspector"],
    onDrag: (e) => {
      const w = window.innerWidth - e.clientX;
      if (w < 140) {
        inspectorPinned = false;
        layoutState.inspectorPinned = false;
      } else {
        inspectorPinned = true;
        layoutState.inspectorPinned = true;
        layoutState.inspectorWidth = clampNumber(w, 220, 440, LAYOUT_DEFAULTS.inspectorWidth);
      }
    },
    onReset: () => {
      inspectorPinned = true;
      layoutState.inspectorPinned = true;
      layoutState.inspectorWidth = LAYOUT_DEFAULTS.inspectorWidth;
    },
    onNudge: (dir) => {
      layoutState.inspectorWidth = clampNumber(
        layoutState.inspectorWidth - dir * 14,
        220,
        440,
        LAYOUT_DEFAULTS.inspectorWidth,
      );
    },
  });
  attachSplitter({
    el: ui["splitter-pane"],
    onDrag: (e) => {
      const rect = ui["workspace-views"]?.getBoundingClientRect();
      if (!rect || rect.width <= 0) return;
      const pct = ((e.clientX - rect.left) / rect.width) * 100;
      layoutState.splitRatio = clampNumber(pct, 28, 72, LAYOUT_DEFAULTS.splitRatio);
    },
    onReset: () => {
      layoutState.splitRatio = 50;
    },
    onNudge: (dir) => {
      layoutState.splitRatio = clampNumber(layoutState.splitRatio + dir * 2, 28, 72, LAYOUT_DEFAULTS.splitRatio);
    },
  });
  attachSplitter({
    el: ui["splitter-field"],
    onDrag: (e) => {
      const rect = ui["field-layout"]?.getBoundingClientRect();
      if (!rect || rect.width <= 0) return;
      const pct = ((e.clientX - rect.left) / rect.width) * 100;
      layoutState.fieldRatio = clampNumber(pct, 35, 75, LAYOUT_DEFAULTS.fieldRatio);
    },
    onReset: () => {
      layoutState.fieldRatio = LAYOUT_DEFAULTS.fieldRatio;
    },
    onNudge: (dir) => {
      layoutState.fieldRatio = clampNumber(layoutState.fieldRatio + dir * 2, 35, 75, LAYOUT_DEFAULTS.fieldRatio);
    },
  });

  ui["cmdk-modal"]?.addEventListener("click", (event) => {
    if (event.target === ui["cmdk-modal"]) closeCmdk();
  });
  ui["cmdk-input"]?.addEventListener("input", drawSearch);
  ui["cmdk-input"]?.addEventListener("keydown", (event) => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (step && cmdkItems.length > 0) {
      event.preventDefault();
      markFound((cmdkActiveIndex + step + cmdkItems.length) % cmdkItems.length);
    } else if (event.key === "Enter" && !event.isComposing) {
      event.preventDefault();
      if (cmdkItems[cmdkActiveIndex]) chooseFound(cmdkItems[cmdkActiveIndex]);
    }
  });
  window.addEventListener("resize", () => syncSplitLayout());
}

initLayoutInteractions();
applyLayoutState();
controls();
init();

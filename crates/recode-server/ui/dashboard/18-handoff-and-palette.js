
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

function buildCmdkCatalog() {
  const items = [
    ...(globalThis.RecodeAgentReady?.extraCmdkItems?.() || []),
    {
      title: layoutState.railCollapsed ? "Show Navigation Sidebar" : "Hide Navigation Sidebar",
      desc: "Toggle left navigation rail (⌘B)",
      cat: "Layout",
      keywords: "sidebar left rail collapse toggle",
      run: () => toggleRail(),
    },
    {
      title: appShell?.classList.contains("inspector-collapsed")
        ? "Show Details Inspector"
        : "Hide Details Inspector",
      desc: "Toggle right session details drawer (⌘I)",
      cat: "Layout",
      keywords: "inspector right details drawer toggle",
      run: () => toggleInspector(),
    },
    {
      title: "Toggle Focus Mode (Hide Both Sidebars)",
      desc: "Collapse or restore both left rail and right inspector",
      cat: "Layout",
      keywords: "focus zen fullscreen collapse sidebars",
      run: () => toggleFocusMode(),
    },
    {
      title: "Reset All Pane Sizes",
      desc: "Restore default sidebar widths and split ratios",
      cat: "Layout",
      keywords: "reset width resize splitter default",
      run: () => resetLayoutSizes(),
    },
    {
      title: "Split Right: Browser (Field)",
      desc: "Pin Field and its WebMCP tools side by side (⌘\\)",
      cat: "Split",
      keywords: "split field browser webmcp tab side",
      run: () => setSplitView("field"),
    },
    {
      title: "Split Right: Claude & Codex CLI",
      desc: "Run embedded CLI side-by-side with your thread",
      cat: "Split",
      keywords: "split claude codex cli terminal side",
      run: () => setSplitView("cli"),
    },
    {
      title: "Split Right: Instant Sandbox",
      desc: "View Linux VM sandbox side-by-side with your thread",
      cat: "Split",
      keywords: "split sandbox vm side",
      run: () => setSplitView("sandbox"),
    },
    {
      title: "Run WebGPU WGSL Compute Benchmark",
      desc: "Dispatch real tiled matrix multiply compute shader on local GPU (/webgpu bench)",
      cat: "WebGPU",
      keywords: "webgpu gpu wgsl shader compute benchmark",
      run: () => {
        openModelsModal();
        void runWebGpuBenchUi();
      },
    },
    {
      title: "Verify recode-wasm Browser Harness",
      desc: "Load the WebAssembly virtual workspace (/wasm)",
      cat: "Wasm",
      keywords: "wasm recode-wasm browser os opfs",
      run: () => {
        openModelsModal();
        void verifyWasmUi();
      },
    },
    {
      title: "Open Files & Editor",
      desc: "Browse workspace files, edit code, or import GitHub repos & folders (/files)",
      cat: "Files",
      keywords: "files editor tree code import github zip",
      run: () => switchView("files"),
    },
    {
      title: "Split with Files & Editor",
      desc: "Inspect & edit code files side-by-side with your thread (/split files)",
      cat: "Split",
      keywords: "split files editor side by side",
      run: () => setSplitView("files"),
    },
    {
      title: "Import Project into Browser OS",
      desc: "Open local folder, public GitHub repo, or .zip archive (/import)",
      cat: "Files",
      keywords: "import github repo folder zip clone",
      run: () => {
        switchView("files");
        if (ui["files-import-bar"]) ui["files-import-bar"].hidden = false;
        ui["import-gh-input"]?.focus();
      },
    },
    {
      title: "Export Browser Workspace (.zip)",
      desc: "Download all OPFS / recode-wasm workspace files locally (/export)",
      cat: "Workspace",
      keywords: "export zip download workspace opfs",
      run: () => void exportBrowserZipUi(),
    },
    {
      title: "Keyboard Shortcuts & Quick Guide",
      desc: "View keyboard shortcuts, slash commands, and quick tips (?)",
      cat: "Help",
      keywords: "shortcuts help keys guide quickstart",
      run: () => openShortcutsModal(),
    },
    {
      title: "Pressings: Published Pages",
      desc: "Pages agents publish for you, with every version, kept on this Mac",
      cat: "Project",
      keywords: "pressings pages artifacts publish gallery versions",
      run: () => switchView("pressings"),
    },
    {
      title: "Plugins: Capability-Gated Apps",
      desc: "Install and manage SHA-256 hash-bound full-stack plugins with SQLite & SSE",
      cat: "Project",
      keywords: "plugins apps extensions grants capabilities sqlite pressings",
      run: () => void window.RecodePlugins?.open(),
    },
    {
      title: "Co-op Browser: Live Stream & Click-to-Annotate",
      desc: "Open live browser split pane and toggle DOM Click-to-Annotate pins",
      cat: "Browser",
      keywords: "coop browser live stream annotate pin dom screenshot",
      run: () => {
        setSplitView("field");
        window.RecodeCoopBrowser?.toggleAnnotate();
      },
    },
    {
      title: "Pause / Resume Active Agent Turn",
      desc: "Suspend or resume the running agent mid-turn without losing context",
      cat: "Agent",
      keywords: "pause resume suspend takeover mid-turn",
      run: () => window.RecodeCoopBrowser?.toggleAgentPause(),
    },
    {
      title: "Coordinator Board: Unified Worktree Kanban & Inbox",
      desc: "Inspect all worktrees, swarms, walk away runs, plugin grants & inline diff reviews",
      cat: "Workspace",
      keywords: "coordinator kanban board inbox worktree review comments",
      run: () => void window.RecodeCoordinator?.open(),
    },
    {
      title: "Voice Orb & Roam Controls (RBAC Shares, Push, Background CU)",
      desc: "Open local CPU Voice Orb, mint scoped RBAC share links, configure PWA Push & Computer Use",
      cat: "Workspace",
      keywords: "voice orb roam share rbac multiplayer push pwa computer use",
      run: () => void window.RecodeRoamVoice?.open(),
    },
    {
      title: "Climb: Project Scores",
      desc: "Uphill's scores for this project: set exact targets, run it, and hand the agent one fix",
      cat: "Project",
      keywords: "uphill climb score metrics targets benchmark size speed tests opportunities",
      run: () => openClimb(),
    },
    {
      title: "Pick an Element to Style",
      desc: "Click any part of the page to see its rules and set exact values (or ⌥-click it)",
      cat: "Appearance",
      keywords: "pick inspect style css element colour color padding size set",
      run: () => globalThis.RecodePick?.start(),
    },
    {
      title: "Handoff Current Thread to Fresh Thread",
      desc: "Distill context & recent files into a new clean thread (/handoff)",
      cat: "Rebot",
      keywords: "handoff new thread compact carry branch",
      run: () => void performThreadHandoff(""),
    },
    {
      title: "Ask Oracle (Deep Reasoning)",
      desc: "Seed /oracle consultation prompt in composer (/oracle)",
      cat: "Rebot",
      keywords: "oracle deep reason architecture debug",
      run: () => void runOracleConsultation(""),
    },
  ];
  if (layoutState.splitView) {
    items.unshift(
      {
        title: "Close Split Pane",
        desc: "Return to single full-width view",
        cat: "Split",
        keywords: "close off single unsplit",
        run: () => setSplitView("off"),
      },
      {
        title: "Swap Split Panes Left / Right",
        desc: "Swap active primary and secondary split tabs",
        cat: "Split",
        keywords: "swap flip panes",
        run: () => swapSplitPanes(),
      },
    );
  }
  const viewEntries = [
    ["session", "Current thread", "⌘1"],
    ["sessions", "Saved sessions", "⌘2"],
    ["swarm", "Orchestration", "⌘3"],
    ["sandbox", "Instant Sandbox", "⌘4"],
    ["cli", "Claude & Codex CLI", "⌘5"],
    ["field", "Browser (Field)", "⌘6"],
    ["files", "Files & Editor", "⌘7"],
  ];
  for (const [id, label, keyHint] of viewEntries) {
    items.push({
      title: `Switch to ${label}`,
      desc: `Open ${label} workspace (${keyHint})`,
      cat: "View",
      keywords: `view tab switch ${id} ${label}`,
      run: () => switchView(id),
    });
  }
  for (const cmd of window.RecodeCommands?.commands || []) {
    items.push({
      title: cmd.usage,
      desc: cmd.description,
      cat: `/${cmd.name}`,
      keywords: `${cmd.name} ${cmd.aliases.join(" ")} ${cmd.category}`,
      run: () => {
        if (cmd.argHint) {
          switchView("session");
          if (ui.prompt) {
            ui.prompt.value = `/${cmd.name} `;
            updateSlashPalette();
            ui.prompt.focus();
          }
        } else {
          void executeSlashCommand({ kind: "command", name: cmd.name, args: "", raw: `/${cmd.name}` });
        }
      },
    });
  }
  for (const t of loadedThemes.slice(0, 14)) {
    items.push({
      title: `Theme: ${t.name}`,
      desc: t.tagline || t.category || "Apply theme & backdrop",
      cat: "Theme",
      keywords: `theme style ${t.id} ${t.name}`,
      run: () => {
        activeThemeId = t.id;
        activeFontOverride = null;
        applyTheme(t, null);
        void persistThemeSelection(t.id, null);
      },
    });
  }
  return items;
}

function renderCmdkList() {
  const list = ui["cmdk-list"];
  if (!list) return;
  const q = safe(ui["cmdk-input"]?.value || "").trim().toLowerCase();
  const catalog = buildCmdkCatalog();
  cmdkItems = globalThis.RecodeAgentReady?.filterCmdk
    ? globalThis.RecodeAgentReady.filterCmdk(catalog, q)
    : q ? catalog.filter((i) => `${i.title} ${i.desc} ${i.cat} ${i.keywords}`.toLowerCase().includes(q)) : catalog;
  if (cmdkActiveIndex >= cmdkItems.length) cmdkActiveIndex = 0;
  list.replaceChildren();
  if (cmdkItems.length === 0) {
    const empty = document.createElement("div");
    empty.className = "cmdk-empty";
    empty.textContent = "No matching commands, panes, or themes.";
    list.append(empty);
    return;
  }
  cmdkItems.slice(0, 24).forEach((item, idx) => {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.id = `cmdk-opt-${idx}`;
    btn.className = `cmdk-item${idx === cmdkActiveIndex ? " active" : ""}`;
    btn.setAttribute("role", "option");
    btn.setAttribute("aria-selected", idx === cmdkActiveIndex ? "true" : "false");
    const main = document.createElement("div");
    main.className = "cmdk-item-main";
    const strong = document.createElement("strong");
    strong.textContent = safe(item.title);
    const sub = document.createElement("span");
    sub.textContent = safe(item.desc);
    main.append(strong, sub);
    const cat = document.createElement("span");
    cat.className = "cmdk-cat";
    cat.textContent = safe(item.cat);
    btn.append(main, cat);
    btn.addEventListener("click", () => { closeCmdk(); item.run(); });
    list.append(btn);
    if (idx === cmdkActiveIndex) btn.scrollIntoView?.({ block: "nearest" });
  });
  ui["cmdk-input"]?.setAttribute("aria-activedescendant", `cmdk-opt-${cmdkActiveIndex}`);
}

function openShortcutsModal() {
  const modal = ui["shortcuts-modal"];
  if (!modal) return;
  closeTransientPopovers("shortcuts-modal");
  modal.hidden = false;
  ui["shortcuts-trigger"]?.setAttribute("aria-expanded", "true");
  ui["shortcuts-close-btn"]?.focus();
}

function closeShortcutsModal() {
  const modal = ui["shortcuts-modal"];
  if (!modal) return;
  modal.hidden = true;
  ui["shortcuts-trigger"]?.setAttribute("aria-expanded", "false");
}

ui["shortcuts-trigger"]?.addEventListener("click", () => {
  if (ui["shortcuts-modal"]?.hidden) openShortcutsModal();
  else closeShortcutsModal();
});
ui["shortcuts-close-btn"]?.addEventListener("click", closeShortcutsModal);
ui["shortcuts-modal"]?.addEventListener("click", (event) => {
  if (event.target === ui["shortcuts-modal"]) closeShortcutsModal();
});

function openCmdk() {
  const modal = ui["cmdk-modal"];
  if (!modal) return;
  closeTransientPopovers("cmdk-modal");
  cmdkActiveIndex = 0;
  if (ui["cmdk-input"]) ui["cmdk-input"].value = "";
  renderCmdkList();
  modal.hidden = false;
  ui["cmdk-input"]?.focus();
}

function closeCmdk() {
  if (!ui["cmdk-modal"]) return;
  ui["cmdk-modal"].hidden = true;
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
  ui["cmdk-input"]?.addEventListener("input", () => {
    cmdkActiveIndex = 0;
    renderCmdkList();
  });
  ui["cmdk-input"]?.addEventListener("keydown", (event) => {
    const shownCount = Math.min(cmdkItems.length, 24);
    if (event.key === "ArrowDown" && shownCount > 0) {
      event.preventDefault();
      cmdkActiveIndex = (cmdkActiveIndex + 1) % shownCount;
      renderCmdkList();
    } else if (event.key === "ArrowUp" && shownCount > 0) {
      event.preventDefault();
      cmdkActiveIndex = (cmdkActiveIndex - 1 + shownCount) % shownCount;
      renderCmdkList();
    } else if (event.key === "Enter") {
      event.preventDefault();
      const chosen = cmdkItems[cmdkActiveIndex] || cmdkItems[0];
      if (chosen) {
        closeCmdk();
        chosen.run();
      }
    }
  });
  window.addEventListener("resize", () => syncSplitLayout());
}

initLayoutInteractions();
applyLayoutState();
controls();
init();

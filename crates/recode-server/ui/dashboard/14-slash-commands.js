
function renderSlashPaletteSelection() {
  const box = ui["slash-palette"];
  if (!box) return;
  box.querySelectorAll(".slash-item").forEach((el, idx) => {
    const isSelected = idx === slashActiveIndex;
    el.classList.toggle("active", isSelected);
    el.setAttribute("aria-selected", isSelected ? "true" : "false");
  });
}

function updateSlashPalette() {
  const box = ui["slash-palette"];
  if (!box || !window.RecodeCommands) return;
  const raw = ui.prompt.value;
  const trimmed = raw.trimStart();
  if (!trimmed.startsWith("/") || trimmed.includes("\n")) {
    hideSlashPalette();
    return;
  }
  const matches = window.RecodeCommands.suggest(raw, 8);
  if (!matches || matches.length === 0) {
    hideSlashPalette();
    return;
  }
  slashSuggestions = matches;
  if (slashActiveIndex >= matches.length) {
    slashActiveIndex = 0;
  }
  box.replaceChildren();
  matches.forEach((cmd, idx) => {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = `slash-item${idx === slashActiveIndex ? " active" : ""}`;
    btn.setAttribute("role", "option");
    btn.setAttribute("aria-selected", idx === slashActiveIndex ? "true" : "false");

    const cmdSpan = document.createElement("span");
    cmdSpan.className = "slash-cmd";
    cmdSpan.textContent = safe(cmd.usage);

    const descSpan = document.createElement("span");
    descSpan.className = "slash-desc";
    descSpan.textContent = safe(cmd.description);

    const catSpan = document.createElement("span");
    catSpan.className = "slash-cat";
    catSpan.textContent = safe(cmd.category);

    btn.append(cmdSpan, descSpan, catSpan);
    btn.addEventListener("mousedown", (ev) => {
      ev.preventDefault();
      if (cmd.argHint) {
        ui.prompt.value = `/${cmd.name} `;
        updateSlashPalette();
        ui.prompt.focus();
      } else {
        ui.prompt.value = `/${cmd.name}`;
        hideSlashPalette();
        ui.composer.requestSubmit();
      }
    });
    box.append(btn);
  });
  box.hidden = false;
}

async function executeSlashCommand(parsed) {
  const args = safe(parsed.args || "").trim();
  const here = stayHere();
  switch (parsed.name) {
    case "perm": {
      if (!args) {
        openPermPopover();
        return;
      }
      const norm = window.RecodeCommands?.normalizePermissionTier(args);
      if (!norm) {
        entry(
          "warning",
          "No such level",
          args,
          "Use `/perm ask`, `/perm project` or `/perm full`. There are also `/perm dev` and `/perm full-auto`.",
        );
        return;
      }
      if (norm === "free") {
        openPermPopover();
        if (ui["perm-full-confirm"]) ui["perm-full-confirm"].hidden = false;
        return;
      }
      const ok = await setPermissionMode(norm, false);
      if (ok) {
        here(() => entry(
          "status",
          "Permissions updated",
          permissionModeLabel(norm),
          "Holds from the next step on.",
        ));
      }
      return;
    }
    case "vault": {
      const how = args.toLowerCase();
      if (how === "on" || how === "off") {
        const isKept = await withHistory((history) => history.byItself(how === "on"));
        if (isKept) here(() => entry("status", "Export", "", how === "on" ? "Your chats are exported by themselves from now on." : "Your chats are no longer exported by themselves."));
        return;
      }
      const now = { now: "new", export: "new", all: "all" }[how] ?? null;
      await withHistory((history) => history.openExport({ now }));
      return;
    }
    case "recall": {
      await withHistory((history) => history.find(args));
      return;
    }
    case "claude":
    case "codex":
    case "pi": {
      selectedCliTool = parsed.name;
      switchView("cli");
      renderCliToolAndModeButtons();
      if (args) {
        selectedCliMode = "turn";
        renderCliToolAndModeButtons();
        await runCliCommand(selectedCliTool, "turn", args);
      }
      return;
    }
    case "browser": {
      switchView("field");
      if (args) {
        const normalized = window.RecodeField?.normalizeUrl(args) || args;
        if (ui["field-url-input"]) ui["field-url-input"].value = normalized;
        await navigateField(normalized);
      } else {
        await startFieldBrowser();
      }
      return;
    }
    case "webmcp": {
      switchView("field");
      switchFieldDrawer("webmcp");
      await scanFieldWebMcp();
      return;
    }
    case "mode": {
      const MODE_WORDS = { quick: "rush", standard: "smart", thorough: "deep" };
      const target = MODE_WORDS[args.toLowerCase()] || args.toLowerCase();
      if (!ORCHESTRATORS[target]) {
        entry("warning", "Unknown mode", args || "(missing)", "Use /mode quick, /mode standard, /mode thorough, /mode plan, or /mode auto.");
        return;
      }
      await switchOrchestrator(target);
      here(() => entry("status", "Mode updated", ORCHESTRATORS[target].label, ORCHESTRATORS[target].desc));
      return;
    }
    case "model": {
      if (args) {
        const q = args.trim().toLowerCase();
        const hit = availableModels.find((m) => `${m.provider}/${m.model}`.toLowerCase() === q || m.model.toLowerCase() === q || m.model.toLowerCase().includes(q) || String(m.label || "").toLowerCase().includes(q));
        if (hit) { await switchModel(hit.provider, hit.model); return; }
      }
      openModelsModal();
      return;
    }
    case "theme": {
      if (args) {
        const q = args.toLowerCase();
        const found = loadedThemes.find(
          (t) => t.id.toLowerCase() === q || t.name.toLowerCase().includes(q),
        );
        if (found) {
          activeThemeId = found.id;
          activeFontOverride = null;
          applyTheme(found, null);
          void persistThemeSelection(found.id, null);
          entry("status", "Theme applied", safe(found.name), "Updated dashboard theme and backdrop.");
          return;
        }
      }
      openThemePopover();
      return;
    }
    case "files": {
      switchView("files");
      if (args) {
        void loadFilesList().then(() => openEditorFile(args.trim()));
      }
      return;
    }
    case "import": {
      switchView("files");
      if (ui["files-import-bar"]) ui["files-import-bar"].hidden = false;
      if (args && ui["import-gh-input"]) {
        ui["import-gh-input"].value = args.trim();
        void importGithubRepoUi();
      }
      return;
    }
    case "changes": {
      openChangesModal();
      return;
    }
    case "checkpoint":
    case "rewind": {
      const isBack = parsed.name === "rewind";
      const say = (text, tone, undo) => {
        if (!tone) return;
        const more = undo ? " `/rewind` again undoes this." : "";
        here(() => entry(tone === "error" ? "warning" : "status", isBack ? "Going back" : "Checkpoint", "", `${text}${more}`));
      };
      await (isBack ? rewindToCheckpoint("", { say }) : createCheckpoint(args, say));
      return;
    }
    case "sandbox": {
      switchView("sandbox");
      if (args && ui["sandbox-cmd-input"]) {
        ui["sandbox-cmd-input"].value = args;
      }
      return;
    }
    case "new": {
      // It may have waited for something. By now the person may look at another chat, and stays there.
      if (!isAway()) await startNewSession();
      return;
    }
    case "handoff": {
      await performThreadHandoff(args);
      return;
    }
    case "pair": {
      if (!providersState) await loadProviders(false);
      const norm = args.trim().toLowerCase().replace(/\s+/g, "");
      if (norm === "opus+neon" || norm === "opus-neon") {
        await here(() => applyFrontierPairing("opus-neon"));
        return;
      }
      if (norm === "neon+opus" || norm === "neon-opus") {
        await here(() => applyFrontierPairing("neon-opus"));
        return;
      }
      openModelsModal();
      return;
    }
    case "catch-up": {
      await submitPromptText(
        "Catch me up from live observable repo state (`git status -sb`, recent commits, modified files, test/CI status). Group outcomes by theme into: Where we are, What changed, What's verified, What's blocked or uncertain, and Next move.",
      );
      return;
    }
    case "oracle": {
      await runOracleConsultation(args);
      return;
    }
    case "librarian": {
      if (!args) {
        switchView("session");
        ui.prompt.value = "/librarian ";
        ui.prompt.focus();
        return;
      }
      await askLibrarian(args, here);
      return;
    }
    case "review": {
      void openChangesModal("problems", { path: args });
      return;
    }
    case "fork": {
      await forkHere(null, args);
      return;
    }
    case "toolbox": {
      switchView("swarm");
      switchOrchSubtab("toolbox");
      return;
    }
    case "swarm": {
      if (!args) {
        if (currentView === "session") setSplitView("swarms");
        else switchView("swarms");
        openSwarms();
        return;
      }
      await globalThis.RecodeProjectTools.launchTeam(args, ui);
      return;
    }
    case "ralph": {
      if (!args || args.toLowerCase() === "stop") {
        if (ralphState.active) {
          stopRalphLoop("Stopped by /ralph stop.");
        } else {
          entry("status", "Ralph loop", "usage", "Use `/ralph <goal> [--max N]` to start, `/ralph stop` to cancel.");
        }
        return;
      }
      let max = 5;
      const goal = args
        .replace(/--max\s+(\d+)/i, (_, n) => {
          max = Math.max(1, Math.min(20, Number(n) || 5));
          return "";
        })
        .trim();
      if (!goal) {
        entry("warning", "Ralph loop", "missing goal", "Use `/ralph <goal> [--max N]`.");
        return;
      }
      await startRalphLoop(goal, max);
      return;
    }
    case "critique": {
      const focus = args || "the current UI and recently changed code";
      await submitPromptText(
        `Read DESIGN.md (if present) and critique ${focus} for visual slop, weak hierarchy, poor contrast, clutter, inconsistent spacing, and fragile UX. List concrete defects with file:line, fix the real ones cleanly, and verify with the project's checks.`,
      );
      return;
    }
    case "graph": {
      switchView("files");
      switchFilesMode("graph");
      if (ui["files-graph-filter"]) {
        ui["files-graph-filter"].value = args;
        if (codeGraphData) renderCodeGraph();
      }
      return;
    }
    case "thread": {
      if (args.trim()) {
        await spawnWorktreeThread(args.trim(), "", true);
        switchView("board");
      } else {
        switchView("board");
        ui["thread-prompt-input"]?.focus();
      }
      return;
    }
    case "hooks": {
      switchView("swarm");
      switchOrchSubtab("hooks");
      return;
    }
    case "automations": {
      switchView("labs");
      switchOrchSubtab("automations");
      return;
    }
    case "pr": {
      openChangesModal();
      return;
    }
    case "split": {
      const target = args.toLowerCase();
      if (!target) {
        setSplitView(layoutState.splitView ? "off" : "field");
        return;
      }
      if (target === "close" || target === "none") {
        setSplitView("off");
        return;
      }
      if (["files", "field", "cli", "sandbox", "swarm", "swarms", "sessions", "session", "swap", "off"].includes(target)) {
        setSplitView(target);
        return;
      }
      entry(
        "warning",
        "Unknown split target",
        args,
        "Use `/split files`, `/split field`, `/split cli`, `/split sandbox`, `/split swarms`, `/split swarm`, `/split sessions`, `/split swap`, or `/split off`.",
      );
      return;
    }
    case "sidebar": {
      const sub = args.toLowerCase();
      if (!sub || sub === "left" || sub === "rail") {
        toggleRail();
        return;
      }
      if (sub === "right" || sub === "details" || sub === "inspector") {
        toggleInspector();
        return;
      }
      if (sub === "focus" || sub === "zen") {
        toggleFocusMode();
        return;
      }
      if (sub === "reset") {
        resetLayoutSizes();
        return;
      }
      entry("warning", "Unknown sidebar action", args, "Use `/sidebar left`, `/sidebar right`, `/sidebar focus`, or `/sidebar reset`.");
      return;
    }
    case "webgpu": {
      const arg = args.toLowerCase();
      if (arg === "bench" || arg === "benchmark") {
        openModelsModal();
        await runWebGpuBenchUi();
        return;
      }
      if (arg === "load") {
        openModelsModal();
        await loadWebGpuModelUi();
        return;
      }
      openModelsModal();
      await refreshWebGpuAndWasmUi();
      return;
    }
    case "wasm": {
      const arg = args.toLowerCase();
      if (arg === "diff") {
        const os = await window.RecodeBrowserOS?.ensureWasm().catch(() => null);
        const changed = (os ? JSON.parse(os.ws_diff_json()).changed_files : null) ?? [];
        here(() => entry("status", "The files in the browser", `${countFiles(changed.length)} changed`, changed.map((file) => file.path).join("\n")));
        return;
      }
      if (arg === "checkpoint") {
        const os = await window.RecodeBrowserOS?.ensureWasm().catch(() => null);
        if (os) {
          const cp = JSON.parse(os.ws_checkpoint("Slash checkpoint"));
          here(() => entry("status", "Checkpoint of the files in the browser", "", `Saved: ${safe(cp.label || "")}.`));
        }
        return;
      }
      openModelsModal();
      await verifyWasmUi();
      return;
    }
    case "export": {
      const fmt = args.trim().toLowerCase();
      if (fmt === "zip") {
        await exportBrowserZipUi();
      } else if (fmt === "html") {
        exportThread("html");
      } else {
        exportThread("md");
      }
      return;
    }
    case "help": {
      const list = (window.RecodeCommands?.commands || [])
        .map((c) => `${c.usage} — ${c.description}`)
        .join("\n");
      entry("status", "Slash Commands (Effect 4)", `${window.RecodeCommands?.commands?.length || 0} available`, list);
      return;
    }
  }
}

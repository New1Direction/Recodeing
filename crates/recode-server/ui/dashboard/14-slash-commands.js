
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
          "Unknown permission tier",
          args,
          "Use `/perm ask`, `/perm dev`, `/perm workspace`, `/perm full-auto`, or `/perm full`.",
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
        entry(
          "status",
          "Permissions updated",
          permissionModeLabel(norm),
          "Active agent and CLI permissions updated.",
        );
      }
      return;
    }
    case "vault": {
      const arg = args.toLowerCase();
      if (!arg) {
        openVaultPopover();
        return;
      }
      if (arg === "now" || arg === "export") {
        openVaultPopover();
        await exportTraceVault(null);
        return;
      }
      if (arg === "all") {
        openVaultPopover();
        await exportTraceVault(false);
        return;
      }
      if (arg === "on" || arg === "off") {
        const res = await saveTraceVaultConfig({ enabled: arg === "on" });
        if (res) {
          entry(
            "status",
            "Saved sessions",
            arg === "on" ? "Auto-save on" : "Auto-save paused",
            safe(res.vault_dir || ""),
          );
        }
        return;
      }
      openVaultPopover();
      return;
    }
    case "recall": {
      openMemoryPopover(args);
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
      entry("status", "Mode updated", ORCHESTRATORS[target].label, ORCHESTRATORS[target].desc);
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
    case "checkpoint": {
      await createCheckpoint(args);
      return;
    }
    case "rewind": {
      await rewindToCheckpoint();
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
      await startNewSession();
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
        await applyFrontierPairing("opus-neon");
        return;
      }
      if (norm === "neon+opus" || norm === "neon-opus") {
        await applyFrontierPairing("neon-opus");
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
      await runLibrarianSearch(args);
      return;
    }
    case "review": {
      openChangesModal();
      await runChangesReview(args);
      return;
    }
    case "fork": {
      await forkThread(null, args);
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
      const api = await ensureSwarmsLoaded().catch((error) => {
        showMagicToast("Swarms did not open", error.message, "error");
        return null;
      });
      if (api?.launchFromChat) {
        const launched = await api.launchFromChat(args);
        if (launched?.coordinatorPrompt) {
          await submitPromptText(launched.coordinatorPrompt);
        }
      }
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
        switchView("sessions");
      } else {
        switchView("sessions");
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
        const diff = os ? JSON.parse(os.ws_diff_json()) : { changed_files: [] };
        entry("status", "Wasm Workspace Diff", `${diff.changed_files?.length || 0} changed`, JSON.stringify(diff.files || []));
        return;
      }
      if (arg === "checkpoint") {
        const os = await window.RecodeBrowserOS?.ensureWasm().catch(() => null);
        if (os) {
          const cp = JSON.parse(os.ws_checkpoint("Slash checkpoint"));
          entry("status", "Wasm Checkpoint Saved", safe(cp.id || ""), safe(cp.label || ""));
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

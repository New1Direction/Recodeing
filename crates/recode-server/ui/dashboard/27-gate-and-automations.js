
async function loadGateConfig() {
  try {
    const res = await fetch("/api/gate/config", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    if (!res.ok) return;
    gateConfigState = await res.json();
    renderGateConfigUi();
    showGateTrust(gateConfigState.settings_trust);
  } catch {
    // Non-fatal offline.
  }
}

// Hooks and allow rules in a project's settings file apply only once the person trusts that
// exact file. Say what waits whenever something does, and say so while the file is trusted, so
// the editor never shows a rule without saying whether it is in force.
function gateHeldItems(trust) {
  const held = trust && Array.isArray(trust.held_back) ? trust.held_back : [];
  return held.map((item) => String(item?.what || item?.key || "")).filter(Boolean);
}

function showGateTrust(trust) {
  if (!trust) {
    setBanner(ui["gate-config-trust"], "");
    return;
  }
  const notice = typeof trust.notice === "string" ? trust.notice : "";
  if (trust.state === "trusted") {
    setBanner(ui["gate-config-trust"], notice, "ok");
    return;
  }
  const held = gateHeldItems(trust);
  const text = held.length
    ? `Not applied until you trust this project's .recode/settings.json: ${held.join(", ")}. ${notice}`
    : notice;
  setBanner(ui["gate-config-trust"], text.trim(), text ? "error" : "");
}

// A save never trusts the file by itself: the server answers 409 when the save would add
// something that needs trust, and only after the person says yes here is the save sent again
// with `acknowledge_untrusted` and the digest of the file they were shown.
async function saveGateConfig(nextHooks, nextRules, acknowledge = false) {
  setBanner(ui["gate-config-feedback"], "Saving .recode/settings.json…");
  try {
    const shownDigest = gateConfigState?.settings_digest ?? null;
    const res = await fetch("/api/gate/config", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({
        hooks: nextHooks,
        rules: nextRules,
        settings_digest: shownDigest,
        acknowledge_untrusted: acknowledge,
      }),
    });
    const data = await res.json().catch(() => ({}));
    if (res.ok) {
      gateConfigState = {
        ...gateConfigState,
        hooks: data.hooks || nextHooks,
        rules: data.rules || nextRules,
        settings_trust: data.settings_trust,
        settings_digest: data.settings_digest ?? null,
      };
      renderGateConfigUi();
      showGateTrust(data.settings_trust);
      setBanner(ui["gate-config-feedback"], `Saved ${gateConfigState.hooks.length} hook(s) and ${gateConfigState.rules.length} rule(s).`, "ok");
      return;
    }
    if (res.status === 409 && data.needs_acknowledgement) {
      showGateTrust(data.settings_trust);
      if (acknowledge || (data.settings_digest ?? null) !== shownDigest) {
        // The file changed since the editor read it: show the new one instead of guessing.
        setBanner(ui["gate-config-feedback"], safe(data.error || "The settings file changed. Review it again."), "error");
        void loadGateConfig();
        return;
      }
      const held = gateHeldItems(data.settings_trust);
      const listed = held.length
        ? `It already sets, without your trust:\n\n- ${held.join("\n- ")}\n\n`
        : "";
      const question =
        "This project's .recode/settings.json is not trusted. Saving here trusts the whole file as it will be saved.\n\n" +
        listed +
        "Its hooks run on your computer outside the sandbox, and its allow rules skip the question. Trust this project's settings?";
      if (confirm(question)) {
        await saveGateConfig(nextHooks, nextRules, true);
        return;
      }
      setBanner(ui["gate-config-feedback"], "Not saved: hooks and allow rules wait until you trust this file.", "error");
      return;
    }
    setBanner(ui["gate-config-feedback"], safe(data.error || "Save failed."), "error");
  } catch {
    setBanner(ui["gate-config-feedback"], "Could not save gate config.", "error");
  }
}

ui["gate-hook-add-btn"]?.addEventListener("click", () => {
  const event = ui["gate-hook-event"]?.value || "Stop";
  const matcher = ui["gate-hook-matcher"]?.value?.trim() || "";
  const command = ui["gate-hook-cmd"]?.value?.trim() || "";
  if (!command) {
    setBanner(ui["gate-config-feedback"], "Hook requires a shell command.", "error");
    return;
  }
  const hook = matcher ? { event, matcher, command } : { event, command };
  const next = [...(gateConfigState.hooks || []), hook];
  if (ui["gate-hook-cmd"]) ui["gate-hook-cmd"].value = "";
  void saveGateConfig(next, gateConfigState.rules || []);
});

ui["gate-rule-add-btn"]?.addEventListener("click", () => {
  const action = ui["gate-rule-action"]?.value || "allow";
  const tool = ui["gate-rule-tool"]?.value?.trim() || "execute_command";
  const cmdGlob = ui["gate-rule-cmd"]?.value?.trim() || "";
  const rule = {
    tool,
    action,
    matches: cmdGlob ? { command: cmdGlob } : {},
  };
  const next = [...(gateConfigState.rules || []), rule];
  if (ui["gate-rule-cmd"]) ui["gate-rule-cmd"].value = "";
  void saveGateConfig(gateConfigState.hooks || [], next);
});

ui["gate-hook-presets"]?.addEventListener("click", (e) => {
  const btn = e.target.closest?.("button[data-preset]");
  if (!btn) return;
  const p = btn.dataset.preset;
  const hook = p === "format"
    ? { event: "PostToolUse", matcher: "write_file|edit_file", command: "git status -sb" }
    : { event: "Stop", command: "cargo check --quiet" };
  void saveGateConfig([...(gateConfigState.hooks || []), hook], gateConfigState.rules || []);
});

ui["gate-rule-presets"]?.addEventListener("click", (e) => {
  const btn = e.target.closest?.("button[data-preset]");
  if (!btn) return;
  const p = btn.dataset.preset;
  const rule = p === "allow-test"
    ? { tool: "execute_command", action: "allow", matches: { command: "cargo test*" } }
    : { tool: "execute_command", action: "reject", matches: { command: "*rm -rf*" }, message: "Blocked recursive rm" };
  void saveGateConfig(gateConfigState.hooks || [], [...(gateConfigState.rules || []), rule]);
});

// Automations & Inbox
function renderAutomationsUi() {
  const autos = Array.isArray(automationsData.automations) ? automationsData.automations : [];
  const runs = Array.isArray(automationsData.runs) ? automationsData.runs : [];
  const presets = Array.isArray(automationsData.presets) ? automationsData.presets : [];
  const unreadCount = runs.filter((r) => r.unread).length;

  if (ui["automations-count-badge"]) ui["automations-count-badge"].textContent = `${autos.length} job${autos.length === 1 ? "" : "s"}`;
  if (ui["automations-unread-badge"]) ui["automations-unread-badge"].textContent = automationsData.runs_error ? "unread unknown" : `${unreadCount} unread`;
  if (ui["rail-labs-unread"]) ui["rail-labs-unread"].hidden = unreadCount === 0;

  const pWrap = ui["automations-presets"];
  if (pWrap && pWrap.childElementCount === 0 && presets.length > 0) {
    for (const p of presets) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "button secondary btn-xs";
      btn.textContent = `+ ${safe(p.name)}`;
      btn.addEventListener("click", () => void createAutomation(p));
      pWrap.append(btn);
    }
  }

  const aList = ui["automations-list"];
  if (aList) {
    aList.replaceChildren();
    if (autos.length === 0) {
      const li = document.createElement("li");
      li.className = "toolbox-empty";
      li.textContent = "No background automations scheduled yet — add a preset above.";
      aList.append(li);
    } else {
      for (const a of autos) {
        const li = document.createElement("li");
        li.className = "auto-item-row";
        const info = document.createElement("div");
        const title = document.createElement("strong");
        title.textContent = `${safe(a.name)} · ${safe(a.schedule_label || "Manual")}`;
        const sub = document.createElement("div");
        sub.className = "toolbox-item-desc";
        sub.style.whiteSpace = "pre-wrap";
        sub.style.overflowWrap = "anywhere";
        sub.textContent = safe(a.command || a.prompt);
        info.append(title, sub);
        if (a.command && a.approved === false) {
          // The command came with the project, not from this person. It is never scheduled
          // until they run it once here, which approves that exact command.
          const note = document.createElement("div");
          note.className = "toolbox-item-desc";
          note.textContent = "Not approved: this command came with the project and will not run on a schedule. Read it, then use Run now to approve it.";
          info.append(note);
        }

        const acts = document.createElement("div");
        acts.className = "secondary-actions";
        const runBtn = document.createElement("button");
        runBtn.type = "button";
        runBtn.className = "button secondary tiny";
        runBtn.textContent = "Run now";
        const { id, run_revision } = a;
        runBtn.addEventListener("click", () => void runAutomationNow(id, run_revision));
        const delBtn = document.createElement("button");
        delBtn.type = "button";
        delBtn.className = "button quiet tiny";
        delBtn.textContent = "Delete";
        delBtn.addEventListener("click", () => void deleteAutomation(a.id));
        acts.append(runBtn, delBtn);
        li.append(info, acts);
        aList.append(li);
      }
    }
  }

  const rList = ui["automations-runs-list"];
  if (rList) {
    rList.replaceChildren();
    if (runs.length === 0) {
      const li = document.createElement("li");
      li.className = "toolbox-empty";
      li.textContent = automationsData.runs_error ? "The runs cannot be shown, and nothing runs on a schedule until their file is put right." : "Inbox is empty — click Run now on any job to inspect its report.";
      rList.append(li);
    } else {
      for (const r of runs) {
        const li = document.createElement("li");
        li.className = r.unread ? "auto-run-row is-unread" : "auto-run-row";
        const info = document.createElement("div");
        const title = document.createElement("strong");
        title.textContent = `${r.unread ? "• " : ""}${safe(r.automation_name)} (${safe(r.status)})`;
        const sub = document.createElement("div");
        sub.className = "toolbox-item-desc";
        sub.textContent = safe(r.summary || r.output);
        info.append(title, sub);

        const acts = document.createElement("div");
        acts.className = "secondary-actions";
        if (r.unread) {
          const readBtn = document.createElement("button");
          readBtn.type = "button";
          readBtn.className = "button quiet tiny";
          readBtn.textContent = "Mark read";
          readBtn.addEventListener("click", () => void markAutomationRunRead(r.id));
          acts.append(readBtn);
        }
        const chatBtn = document.createElement("button");
        chatBtn.type = "button";
        chatBtn.className = "button secondary tiny";
        chatBtn.textContent = "Send to Chat";
        chatBtn.addEventListener("click", () => {
          void markAutomationRunRead(r.id);
          switchView("session");
          entry("assistant", `Automation: ${safe(r.automation_name)}`, safe(r.status), safe(r.output || r.summary));
        });
        acts.append(chatBtn);
        li.append(info, acts);
        rList.append(li);
      }
    }
  }
}

async function loadAutomations() {
  try {
    const res = await fetch("/api/automations", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    const data = await res.json();
    if (!res.ok) return void setBanner(ui["automations-feedback"], safe(data.message || data.error), "error");
    automationsData = data;
    renderAutomationsUi();
    const wrong = data.runs_error || data.approvals_error;
    if (wrong) setBanner(ui["automations-feedback"], safe(wrong.message), "error");
  } catch { /* Offline is not fatal. */ }
}

async function createAutomation(payload) {
  setBanner(ui["automations-feedback"], "Saving automation…");
  try {
    const res = await fetch("/api/automations", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify(payload),
    });
    const data = await res.json().catch(() => ({}));
    if (res.ok) {
      setBanner(ui["automations-feedback"], `Saved job: ${safe(data.automation?.name || "automation")}.`, "ok");
      await loadAutomations();
    } else {
      setBanner(ui["automations-feedback"], safe(data.message || data.error || "Could not create automation."), "error");
    }
  } catch {
    setBanner(ui["automations-feedback"], "Network error saving automation.", "error");
  }
}

async function runAutomationNow(id, revision) {
  setBanner(ui["automations-feedback"], "Running automation in background…");
  try {
    const res = await fetch(`/api/automations/${encodeURIComponent(id)}/run`, {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ run_revision: revision }),
    });
    const data = await res.json().catch(() => ({}));
    if (res.ok) {
      notifyUser("Automation finished", safe(data.run?.summary || "Result ready in Inbox."));
      setBanner(ui["automations-feedback"], safe(data.run?.summary || "Automation run complete."), "ok");
      await loadAutomations();
    } else {
      if (res.status === 409) await loadAutomations();
      setBanner(ui["automations-feedback"], safe(data.message || data.error || "Run failed."), "error");
    }
  } catch {
    setBanner(ui["automations-feedback"], "Network error running automation.", "error");
  }
}

async function markAutomationRunRead(runId) {
  await fetch(`/api/automations/runs/${encodeURIComponent(runId)}/read`, {
    method: "POST",
    credentials: "same-origin",
    headers: apiHeaders(true),
    body: JSON.stringify({}),
  }).catch(() => {});
  await loadAutomations();
}

async function deleteAutomation(id) {
  await fetch(`/api/automations/${encodeURIComponent(id)}`, {
    method: "DELETE",
    credentials: "same-origin",
    headers: apiHeaders(true),
  }).catch(() => {});
  await loadAutomations();
}

ui["auto-create-btn"]?.addEventListener("click", () => {
  const name = ui["auto-name-input"]?.value?.trim() || "";
  const prompt = ui["auto-prompt-input"]?.value?.trim() || "";
  const command = ui["auto-cmd-input"]?.value?.trim() || "";
  const interval_minutes = Number(ui["auto-interval-select"]?.value || 0);
  if (ui["auto-name-input"]) ui["auto-name-input"].value = "";
  if (ui["auto-prompt-input"]) ui["auto-prompt-input"].value = "";
  if (ui["auto-cmd-input"]) ui["auto-cmd-input"].value = "";
  void createAutomation({ name, prompt, command: command || undefined, interval_minutes });
});

document.addEventListener("click", (event) => {
  const target = event.target instanceof Element ? event.target : null;
  const host = target?.closest(".rail-item, .rail-guard-pill, .brand, .empty-logo");
  if (!host) return;
  const orb = host.querySelector(".rail-icon, .rail-note-icon, .brand-orb-img, .hero-orb-img");
  if (!orb) return;
  orb.classList.remove("orb-spinning");
  void orb.offsetWidth;
  orb.classList.add("orb-spinning");
  orb.addEventListener("animationend", () => orb.classList.remove("orb-spinning"), { once: true });
});

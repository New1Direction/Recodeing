
const RULE_DOES = { allow: "Allow", ask: "Ask first", reject: "Refuse", delegate: "Ask a program" };
const HOOK_RUNS = { UserPromptSubmit: "When you send a message", PreToolUse: "Before", PostToolUse: "After", Stop: "Before the agent ends" };

function renderGateConfigUi() {
  const hooks = Array.isArray(gateConfigState.hooks) ? gateConfigState.hooks : [];
  const rules = Array.isArray(gateConfigState.rules) ? gateConfigState.rules : [];
  const without = (list, one) => list.filter((other) => other !== one);
  fillGateList("gate-rules", "None yet. The permission level of the chat decides.", rules.map((rule) => (
    gateLine(RULE_DOES[rule.action] || rule.action, whatARuleFits(rule), detailsOfARule(rule), () => void saveGateConfig(hooks, without(rules, rule)))
  )));
  fillGateList("gate-hooks", "None yet.", hooks.map((hook) => (
    gateLine(whenAHookRuns(hook), hook.command, "", () => void saveGateConfig(without(hooks, hook), rules))
  )));
  const offers = gateConfigState.presets || {};
  offerReadyMade(ui["gate-rule-presets"], offers.rules, rules, ruleOf, (rule) => saveGateConfig(hooks, [...rules, rule]));
  offerReadyMade(ui["gate-hook-presets"], offers.hooks, hooks, hookOf, (hook) => saveGateConfig([...hooks, hook], rules));
}

function fillGateList(name, nothing, lines) {
  showCount(ui[`${name}-count`], lines.length);
  const empty = textIn("li", nothing);
  empty.className = "toolbox-empty";
  ui[`${name}-list`]?.replaceChildren(...(lines.length > 0 ? lines : [empty]));
}

function gateLine(what, fits, details, remove) {
  const line = document.createElement("li");
  line.className = "gate-item-row";
  const info = document.createElement("div");
  info.append(textIn("strong", safe(what)), " ", textIn("code", safe(fits)), " ");
  if (details) info.append(textIn("small", safe(details)), " ");
  const button = textIn("button", "Remove");
  button.type = "button";
  button.className = "button quiet tiny";
  button.addEventListener("click", remove);
  line.append(info, button);
  return line;
}

const whenAHookRuns = ({ event, matcher }) => {
  const isAboutATool = event === "PreToolUse" || event === "PostToolUse";
  return `${HOOK_RUNS[event] || event}${isAboutATool ? ` ${matcher || "every tool"}` : ""}`;
};

function whatARuleFits({ tool, matches }) {
  const fields = Object.entries(matches || {});
  if (tool === "execute_command" && fields.length === 0) return "every command";
  if (tool === "execute_command" && fields.length === 1 && typeof matches.command === "string") return matches.command;
  const named = fields.map(([field, value]) => `${field} ${typeof value === "string" ? value : JSON.stringify(value)}`).join(", ");
  return `${tool === "*" ? "every tool" : tool}${named && ` with ${named}`}`;
}

function detailsOfARule({ context, to, message }) {
  const who = { main: "For the main agent only.", overdub: "For helpers only." }[context];
  return [who, to && `${to} decides.`, message && `The agent is told: ${message}`].filter(Boolean).join(" ");
}

const ruleOf = ({ tool, action, command_glob, message }) => ({ tool, action, matches: { command: command_glob }, ...(message ? { message } : {}) });
const hookOf = ({ event, matcher, command }) => (matcher ? { event, matcher, command } : { event, command });

/** A button for each ready-made one of the server that is not in the list. */
function offerReadyMade(host, offers, list, made, add) {
  const isThere = (one) => list.some((other) => other.command === one.command && other.event === one.event
    && other.action === one.action && other.matches?.command === one.matches?.command);
  host?.replaceChildren(...(offers || []).filter((offer) => !isThere(made(offer))).map((offer) => {
    const button = textIn("button", safe(offer.label));
    button.type = "button";
    button.className = "button secondary btn-xs";
    button.addEventListener("click", () => void add(made(offer)));
    return button;
  }));
}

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
  setBanner(ui["gate-config-feedback"], "Saving…");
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
      setBanner(ui["gate-config-feedback"], "Saved. It holds from the next chat on.", "ok");
      return;
    }
    if (res.status === 409 && data.needs_acknowledgement) {
      showGateTrust(data.settings_trust);
      if (acknowledge || (data.settings_digest ?? null) !== shownDigest) {
        // The file changed since the editor read it: show the new one instead of guessing.
        setBanner(ui["gate-config-feedback"], safe(data.error || "The settings file has changed in the meantime. Look at it again."), "error");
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
    setBanner(ui["gate-config-feedback"], safe(reasonIn(data, "It was not saved.")), "error");
  } catch {
    setBanner(ui["gate-config-feedback"], "Not saved: the dashboard did not answer.", "error");
  }
}

ui["gate-hook-add-btn"]?.addEventListener("click", () => {
  const event = ui["gate-hook-event"]?.value || "Stop";
  const matcher = ui["gate-hook-matcher"]?.value?.trim() || "";
  const command = ui["gate-hook-cmd"]?.value?.trim() || "";
  if (!command) {
    setBanner(ui["gate-config-feedback"], "Write down which command first.", "error");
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
  const command = ui["gate-rule-cmd"]?.value?.trim() || "";
  const isAboutCommands = tool === "execute_command";
  if (isAboutCommands !== Boolean(command)) {
    // Left empty it would cover every command, and a tool that runs none is never found by one.
    setBanner(ui["gate-config-feedback"], isAboutCommands
      ? "Write down which command first. * stands for any text, so * alone is every command."
      : `Only execute_command runs commands. Leave the command empty to cover every use of ${safe(tool)}.`, "error");
    return;
  }
  const rule = { tool, action, matches: command ? { command } : {} };
  const next = [...(gateConfigState.rules || []), rule];
  if (ui["gate-rule-cmd"]) ui["gate-rule-cmd"].value = "";
  void saveGateConfig(gateConfigState.hooks || [], next);
});

// Automations: commands that run at set times while Recodeing is open.
function howOften(minutes) {
  if (!minutes) return "when you run it";
  if (minutes === 60) return "every hour";
  if (minutes === 1440) return "every day";
  return minutes % 60 === 0 ? `every ${minutes / 60} hours` : `every ${minutes} minutes`;
}

function autoButton(name, look, press) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = `button ${look}`;
  button.textContent = name;
  button.addEventListener("click", press);
  return button;
}

function autoRow(className, title, text, details, ...buttons) {
  const row = document.createElement("li");
  row.className = className;
  const info = document.createElement("div");
  info.append(textIn("strong", safe(title)), " ", textIn(text.tag, safe(text.says)), " ");
  if (details) info.append(textIn("small", details), " ");
  const acts = document.createElement("div");
  acts.className = "secondary-actions";
  acts.append(...buttons.flatMap((button) => [button, " "]));
  row.append(info, acts);
  return row;
}

function renderAutomationsUi() {
  const autos = Array.isArray(automationsData.automations) ? automationsData.automations : [];
  const runs = Array.isArray(automationsData.runs) ? automationsData.runs : [];
  const news = runs.filter((run) => run.unread).length;
  showCount(ui["automations-count-badge"], autos.length);
  const unknown = Boolean(automationsData.runs_error);
  showCount(ui["automations-unread-badge"], unknown || news, unknown ? "Unknown" : `${news} new`);
  if (ui["rail-labs-unread"]) ui["rail-labs-unread"].hidden = news === 0;
  const nothing = (text) => {
    const line = textIn("li", text);
    line.className = "toolbox-empty";
    return line;
  };

  const offers = (automationsData.presets || []).filter((offer) => offer.command && !autos.some((one) => one.command === offer.command));
  ui["automations-presets"]?.replaceChildren(...offers.map((offer) => autoButton(safe(offer.name), "secondary btn-xs", () => void createAutomation(offer))));

  const running = new Set(automationsData.running || []);
  const rows = autos.map((one) => {
    const { id, run_revision, command } = one;
    const run = autoButton(running.has(id) ? "Running…" : "Run now", "secondary tiny", () => void runAutomationNow(id, run_revision));
    run.disabled = running.has(id);
    // A command that came with the project never runs by itself until the person has run it here once.
    const waits = one.approved === false ? "This came with the project. It does not run at its times until you have run it here once." : "";
    const does = command ? { tag: "code", says: command } : { tag: "small", says: "It has no command, so nothing is done." };
    return autoRow("auto-item-row", `${one.name}, ${howOften(one.interval_minutes)}`, does, command ? waits : "",
      run,
      autoButton("Delete", "quiet tiny", () => void deleteAutomation(id)));
  });
  ui["automations-list"]?.replaceChildren(...(rows.length > 0 ? rows : [nothing("None yet.")]));

  const outcomes = runs.map((run) => {
    const how = run.status === "ok" ? "passed" : safe(run.status);
    const buttons = [autoButton("Send to chat", "secondary tiny", () => sendRunToChat(run))];
    if (run.unread) buttons.unshift(autoButton("Seen", "quiet tiny", () => void markAutomationRunRead(run.id)));
    const row = autoRow("auto-run-row", `${run.automation_name} ${how} ${formatRelativeAge(run.finished_at_ms)}`.trim(),
      { tag: "pre", says: run.output || run.summary }, "", ...buttons);
    row.classList.toggle("is-unread", Boolean(run.unread));
    return row;
  });
  const empty = automationsData.runs_error ? "They cannot be shown, and nothing runs at its time until their file is put right." : "Nothing has run yet.";
  ui["automations-runs-list"]?.replaceChildren(...(outcomes.length > 0 ? outcomes : [nothing(empty)]));
}

/** Looks again until the run is over, and says how it ended. */
function awaitAutomation(id) {
  setTimeout(async () => {
    await loadAutomations();
    if ((automationsData.running || []).includes(id)) return awaitAutomation(id);
    const run = (automationsData.runs || []).find((one) => one.automation_id === id);
    if (run) sayHowItEnded(run);
  }, 3000);
}

function sayHowItEnded(run) {
  const isOk = run.status === "ok";
  const text = `${safe(run.automation_name || "The automation")} ${isOk ? "passed" : "failed"}.`;
  notifyUser("Automation", text);
  setBanner(ui["automations-feedback"], text, isOk ? "ok" : "error");
}

/** The agent has not seen what came out, so it goes into the message box and not into the chat. */
function sendRunToChat(run) {
  void markAutomationRunRead(run.id);
  ui.prompt.value = `This is what the automation "${run.automation_name}" said:\n\`\`\`\n${safe(run.output || run.summary)}\n\`\`\`\n`;
  switchView("session");
  ui.prompt.focus();
}

async function loadAutomations() {
  try {
    const res = await fetch("/api/automations", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    const data = await res.json();
    if (!res.ok) return void setBanner(ui["automations-feedback"], safe(reasonIn(data, "The automations cannot be shown.")), "error");
    automationsData = data;
    renderAutomationsUi();
    const wrong = data.runs_error || data.approvals_error;
    if (wrong) setBanner(ui["automations-feedback"], safe(wrong.message), "error");
  } catch { /* Offline is not fatal. */ }
}

async function createAutomation(payload) {
  setBanner(ui["automations-feedback"], "Saving…");
  try {
    const res = await fetch("/api/automations", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify(payload),
    });
    const data = await res.json().catch(() => ({}));
    if (res.ok) {
      setBanner(ui["automations-feedback"], "Saved.", "ok");
      await loadAutomations();
    } else {
      setBanner(ui["automations-feedback"], safe(reasonIn(data, "It was not saved.")), "error");
    }
  } catch {
    setBanner(ui["automations-feedback"], "Not saved: the dashboard did not answer.", "error");
  }
}

async function runAutomationNow(id, revision) {
  setBanner(ui["automations-feedback"], "Running…");
  try {
    const res = await fetch(`/api/automations/${encodeURIComponent(id)}/run`, {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ run_revision: revision }),
    });
    const data = await res.json().catch(() => ({}));
    if (data.running) {
      setBanner(ui["automations-feedback"], "It takes longer and goes on by itself. What it says is shown when it is over.");
      await loadAutomations();
      awaitAutomation(id);
    } else if (res.ok) {
      sayHowItEnded(data.run || {});
      await loadAutomations();
    } else {
      if (res.status === 409) await loadAutomations();
      setBanner(ui["automations-feedback"], safe(reasonIn(data, "It did not run.")), "error");
    }
  } catch {
    setBanner(ui["automations-feedback"], "The dashboard did not answer, so this is not known to have run.", "error");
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
  const command = ui["auto-cmd-input"]?.value?.trim() || "";
  if (!command) {
    setBanner(ui["automations-feedback"], "Write down which command first.", "error");
    return;
  }
  const name = ui["auto-name-input"]?.value?.trim() || command.slice(0, 80);
  const interval_minutes = Number(ui["auto-interval-select"]?.value || 0);
  for (const id of ["auto-name-input", "auto-cmd-input"]) if (ui[id]) ui[id].value = "";
  void createAutomation({ name, command, interval_minutes });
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

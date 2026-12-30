
async function runLibrarianSearch(queryText) {
  const q = safe(queryText || "").trim();
  if (!q) {
    switchView("session");
    if (ui.prompt) {
      ui.prompt.value = "/librarian ";
      ui.prompt.focus();
    }
    setStatus("Librarian ready", "Enter a symbol, package, or question after /librarian");
    return;
  }
  const here = stayHere();
  switchView("session");
  setStatus("Librarian searching", `Indexing workspace for "${q}"`);
  try {
    const res = await fetch("/api/agents/librarian", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ query: q }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      here(() => {
        entry("warning", "Librarian", "error", data.message || `HTTP ${res.status}`);
        setStatus("Ready", "Waiting for your next instruction");
      });
      return;
    }
    const libEngine = data.engine === "llm" ? "LLM" : "Local";
    const row = here(() => entry(
      "assistant",
      "Librarian",
      `${Number(data.files_indexed || 0)} files · ${libEngine}`,
      data.summary || `Results for ${q}`,
      "",
      { forkable: true },
    ));
    const body = row.querySelector(".entry-main");
    if (body) {
      const list = document.createElement("ul");
      list.className = "agent-report-list";
      for (const m of (Array.isArray(data.matches) ? data.matches : []).slice(0, 8)) {
        const li = document.createElement("li");
        li.className = "agent-report-item";
        const head = document.createElement("div");
        head.className = "agent-report-head";
        const jumpBtn = document.createElement("button");
        jumpBtn.type = "button";
        jumpBtn.className = "button quiet tiny";
        jumpBtn.textContent = `${safe(m.path)}:${Number(m.line || 1)}`;
        jumpBtn.addEventListener("click", () => {
          switchView("files");
          void openEditorFile(m.path);
        });
        const useBtn = document.createElement("button");
        useBtn.type = "button";
        useBtn.className = "button secondary tiny";
        useBtn.textContent = "Use in Chat";
        useBtn.addEventListener("click", () => {
          switchView("session");
          if (ui.prompt) {
            ui.prompt.value = `@${safe(m.path)}:${Number(m.line || 1)} ${ui.prompt.value}`.trim();
            ui.prompt.focus();
          }
        });
        head.append(jumpBtn, useBtn);
        const pre = document.createElement("pre");
        pre.className = "agent-report-code";
        pre.textContent = safe(m.snippet || "");
        li.append(head, pre);
        list.append(li);
      }
      if (list.childElementCount > 0) body.append(list);
    }
    here(() => setStatus("Ready", "Librarian search complete"));
  } catch {
    here(() => {
      entry("warning", "Librarian", "offline", "Could not run Librarian retrieval.");
      setStatus("Ready", "Waiting for your next instruction");
    });
  }
}

const EXCERPT_CHARS = 1200;

/** The messages on the page, each up to `most` characters. */
function collectTimelineMessages(upToEl = null, most = EXCERPT_CHARS) {
  const out = [];
  if (!ui.timeline) return out;
  const rows = Array.from(ui.timeline.querySelectorAll(".entry"));
  for (const el of rows) {
    const message = messageOf(el);
    if (message) out.push({ ...message, text: message.text.slice(0, most) });
    if (el === upToEl) break;
  }
  return out;
}

// The saved reply a fork from `row` ends with: its own, or the last before it. The Librarian's are not saved.
function savedReplyAt(row) {
  const before = (el) => el === row || Boolean(el.compareDocumentPosition(row) & Node.DOCUMENT_POSITION_FOLLOWING);
  return Array.from(ui.timeline.querySelectorAll("[data-reply-id]")).filter((el) => el.dataset.replyId && before(el)).pop()?.dataset.replyId;
}

let correctionsLoading = null;

/** Opens the form for what was wrong with a reply. Its script loads the first time. */
async function reportMistake(row) {
  correctionsLoading ||= new Promise((resolve, reject) => {
    const script = document.createElement("script");
    script.src = "./corrections.js";
    script.onload = () => resolve();
    script.onerror = () => {
      correctionsLoading = null;
      script.remove();
      reject(new Error("corrections.js did not load"));
    };
    document.head.append(script);
  });
  try {
    await correctionsLoading;
    globalThis.RecodeCorrections.open(row, {
      headers: () => apiHeaders(true),
      reply: writtenText.get(row) || "",
      said: showMagicToast,
    });
  } catch (error) {
    showMagicToast("The form did not open", error.message, "error");
  }
}

async function forkThread(upToEl, noteText = "") {
  const live = sessionMode === "live";
  if (live && active) return setStatus("Working", "Wait for the agent to finish, or stop it, before forking");
  const here = globalThis.stayHere?.() ?? ((run) => run());
  const title = noteText || (live ? "" : ui.project?.textContent || "Forked thread");
  const what = live ? { message: upToEl ? savedReplyAt(upToEl) || "none" : undefined } : { messages: collectTimelineMessages(upToEl) };
  try {
    setStatus("Forking thread", "Copying the conversation");
    const res = await fetch("/api/takes/fork", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ title, ...what }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      here(() => {
        entry("warning", "Fork failed", `HTTP ${res.status}`, data.message || "Could not fork thread.");
        setStatus("Ready", "Waiting for your next instruction");
      });
      return;
    }
    here(() => {
      if (live) showConversation(data);
      else clearTimelineEntries();
      const seed = live ? noteText : asWritten((data.seed_prompt || "") + (noteText ? `\nFocus: ${noteText}` : ""));
      if (ui.prompt) {
        ui.prompt.value = seed;
        ui.prompt.focus();
        ui.prompt.setSelectionRange(seed.length, seed.length);
      }
      setStatus("Forked", live ? "You are in the copy. The original is saved" : "Started from an excerpt");
      if (live) loadSavedTakes();
    });
  } catch {
    here(() => {
      entry("warning", "Fork failed", "network", "Could not fork thread.");
      setStatus("Ready", "Waiting for your next instruction");
    });
  }
}

function escapeDocHtml(str) {
  return String(str || "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function exportThread(format = "md") {
  const messages = [...olderMessages, ...collectTimelineMessages(null, Infinity)];
  const project = safe(ui.project?.textContent || "workspace");
  const model = safe(ui.model?.textContent || "agent");
  const ts = new Date().toISOString();
  const lacks = startMissing ? "The beginning of this conversation is not in this file. The page has its newest messages only." : "";
  let content = "";
  let mime = "text/markdown;charset=utf-8";
  let filename = `recodeing-thread-${project.replace(/[^a-z0-9_-]+/gi, "_")}.md`;

  if (format === "html") {
    mime = "text/html;charset=utf-8";
    filename = `recodeing-thread-${project.replace(/[^a-z0-9_-]+/gi, "_")}.html`;
    const itemsHtml = messages
      .map(
        (m) =>
          `<section style="margin:16px 0;padding:14px 16px;border:1px solid #2a2838;border-radius:10px;background:#171622"><strong style="color:${m.role === "user" ? "#a7f3d0" : "#c4b5fd"}">${m.role === "user" ? "You" : "Recode"}</strong><pre style="white-space:pre-wrap;font-family:ui-monospace,monospace;font-size:13px;margin:8px 0 0;color:#f3f1f8">${escapeDocHtml(m.text)}</pre></section>`,
      )
      .join("\n");
    content = `<!doctype html><html><head><meta charset="utf-8"><title>Recodeing Thread — ${escapeDocHtml(project)}</title></head><body style="max-width:820px;margin:32px auto;padding:0 20px;background:#0f0e17;color:#f3f1f8;font-family:system-ui,sans-serif"><h1>Recodeing Thread</h1><p style="color:#a1a1b5">Project: ${escapeDocHtml(project)} · Model: ${escapeDocHtml(model)} · Exported: ${escapeDocHtml(ts)}</p>${lacks && `<p>${lacks}</p>`}${itemsHtml || "<p>No messages recorded.</p>"}</body></html>`;
  } else {
    const body = messages
      .map((m) => `### ${m.role === "user" ? "You" : "Recode"}\n\n${m.text}`)
      .join("\n\n---\n\n");
    content = `# Recodeing Thread (${project})\n\n- **Model:** ${model}\n- **Exported:** ${ts}\n\n${lacks && `${lacks}\n\n`}${body || "_No messages recorded._"}\n`;
  }

  const blob = new Blob([content], { type: mime });
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = filename;
  document.body.append(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
  entry("status", "Thread exported", format.toUpperCase(), `Downloaded ${filename} (${messages.length} messages). ${lacks}`.trim());
}

/** How many there are. The list itself says when there are none. */
function showCount(badge, count, text = String(count)) {
  if (!badge) return;
  badge.textContent = text;
  badge.hidden = !count;
}

function renderToolboxUi(data) {
  const rules = Array.isArray(data?.instructions) ? data.instructions : [];
  const skills = Array.isArray(data?.skills) ? data.skills : [];
  const tools = Array.isArray(data?.tools) ? data.tools : [];

  showCount(ui["toolbox-rules-count"], rules.length);
  showCount(ui["toolbox-skills-count"], skills.length);
  showCount(ui["toolbox-tools-count"], tools.length);
  for (const [id, file] of [["toolbox-add-agents-btn", "AGENTS.md"], ["toolbox-add-design-btn", "DESIGN.md"]]) {
    if (ui[id]) ui[id].hidden = rules.some((rule) => rule.path === file);
  }

  if (ui["toolbox-rules-list"]) {
    ui["toolbox-rules-list"].replaceChildren();
    if (rules.length === 0) {
      const empty = document.createElement("li");
      empty.className = "toolbox-empty";
      empty.textContent = "None yet. AGENTS.md can say how to build and test this project, and what to leave alone.";
      ui["toolbox-rules-list"].append(empty);
    } else {
      for (const r of rules) {
        const li = document.createElement("li");
        li.className = "toolbox-item";
        const main = document.createElement("div");
        main.className = "toolbox-item-main";
        const title = document.createElement("strong");
        title.textContent = safe(r.path || "rule");
        const desc = document.createElement("span");
        desc.textContent = safe(r.description || r.preview || "");
        main.append(title, desc);
        if (Array.isArray(r.globs) && r.globs.length > 0) {
          const globsWrap = document.createElement("div");
          globsWrap.className = "toolbox-globs";
          for (const g of r.globs) {
            const pill = document.createElement("span");
            pill.className = "toolbox-glob-pill";
            pill.textContent = safe(g);
            globsWrap.append(pill);
          }
          main.append(globsWrap);
        }
        const openBtn = document.createElement("button");
        openBtn.type = "button";
        openBtn.className = "button quiet tiny";
        openBtn.textContent = "Edit";
        openBtn.addEventListener("click", () => {
          switchView("files");
          void openEditorFile(r.path);
        });
        li.append(main, openBtn);
        ui["toolbox-rules-list"].append(li);
      }
    }
  }

  if (ui["toolbox-skills-list"]) {
    ui["toolbox-skills-list"].replaceChildren();
    if (skills.length === 0) {
      const empty = document.createElement("li");
      empty.className = "toolbox-empty";
      empty.textContent = "None yet. A skill is a folder with a SKILL.md in .agents/skills or .claude/skills.";
      ui["toolbox-skills-list"].append(empty);
    } else {
      for (const s of skills) {
        const li = document.createElement("li");
        li.className = "toolbox-item";
        const main = document.createElement("div");
        main.className = "toolbox-item-main";
        const title = document.createElement("strong");
        title.textContent = safe(s.name);
        const desc = document.createElement("span");
        desc.textContent = safe(s.description || s.path || "");
        main.append(title, desc);
        li.append(main);
        ui["toolbox-skills-list"].append(li);
      }
    }
  }

  if (ui["toolbox-tools-list"]) {
    ui["toolbox-tools-list"].replaceChildren();
    if (tools.length === 0) {
      const empty = document.createElement("li");
      empty.className = "toolbox-empty";
      empty.textContent = "None yet.";
      ui["toolbox-tools-list"].append(empty);
    } else {
      for (const t of tools) {
        const li = document.createElement("li");
        li.className = "toolbox-item";
        const main = document.createElement("div");
        main.className = "toolbox-item-main";
        const title = document.createElement("strong");
        title.textContent = safe(t.name || t.file);
        const desc = document.createElement("span");
        desc.textContent = safe(t.description || t.file);
        main.append(title, desc);
        const runBtn = document.createElement("button");
        runBtn.type = "button";
        runBtn.className = "button secondary tiny";
        // An untrusted script is shown and asked about before it runs.
        runBtn.textContent = t.trusted ? "Run" : "Look at it";
        runBtn.title = t.trusted
          ? "Trusted as it is now. Runs with your permissions, outside the sandbox."
          : "Not trusted yet: shows the script and asks before it runs.";
        runBtn.addEventListener("click", () => void runToolboxTool(t.file));
        li.append(main, runBtn);
        ui["toolbox-tools-list"].append(li);
      }
    }
  }
}

async function loadToolbox() {
  try {
    const res = await fetch("/api/toolbox", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    if (!res.ok) return;
    const data = await res.json();
    renderToolboxUi(data);
  } catch {
    // Non-fatal toolbox load failure.
  }
}

async function createToolboxStarter(kind) {
  try {
    const res = await fetch("/api/toolbox/create-starter", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({ kind }),
    });
    const data = await res.json().catch(() => ({}));
    if (res.ok) {
      renderToolboxUi(data);
      if (ui["toolbox-output"] && data.created) {
        ui["toolbox-output"].hidden = false;
        ui["toolbox-output"].textContent = data.notice
          ? safe(data.notice)
          : `Made ${safe(data.created)}.`;
      }
    }
  } catch {
    // Ignore errors cleanly.
  }
}

// A project's toolbox script runs only once the person trusts its exact bytes. Run on a script
// that is not trusted gets 409 with the script's path, contents and digest; they are shown here
// with a question, and "Trust and run" sends the run again with `acknowledge_untrusted` and the
// digest of what was shown. The server records trust only if the file still holds those bytes.
async function runToolboxTool(scriptName, shown = null) {
  const out = ui["toolbox-output"];
  if (ui["toolbox-review"]) ui["toolbox-review"].hidden = true;
  try {
    const body = { name: scriptName, args: {} };
    if (shown) {
      body.acknowledge_untrusted = true;
      body.script_digest = shown.script_digest;
    }
    const res = await fetch("/api/toolbox/run", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify(body),
    });
    const data = await res.json().catch(() => ({}));
    if (res.status === 409 && data.needs_trust) {
      if (out) out.hidden = true;
      showToolboxReview(scriptName, data);
      return;
    }
    if (!out) return;
    out.hidden = false;
    if (!res.ok) {
      out.textContent = safe(data.message || data.error || `Not run (${res.status}).`);
      return;
    }
    out.textContent = safe(
      [data.stdout, data.stderr].filter(Boolean).join("\n") || `It said nothing and ended with status ${data.exit_code ?? 0}.`,
    );
    if (shown) void loadToolbox();
  } catch {
    if (out) {
      out.hidden = false;
      out.textContent = "Could not reach the dashboard to run this script.";
    }
  }
}

function showToolboxReview(scriptName, review) {
  const host = ui["toolbox-review"];
  if (!host) return;
  host.replaceChildren();
  const message = document.createElement("p");
  message.textContent = safe(review.message || "This script is not trusted, so it was not run.");
  host.append(message);
  const file = document.createElement("p");
  const label = document.createElement("strong");
  label.textContent = safe(review.file || scriptName);
  file.append(label);
  host.append(file);
  if (Number.isFinite(review.line_count) && Number.isFinite(review.byte_count)) {
    const size = document.createElement("p");
    const lines = review.line_count === 1 ? "1 line" : `${review.line_count} lines`;
    const bytes = review.byte_count === 1 ? "1 byte" : `${review.byte_count} bytes`;
    size.textContent = `${lines}, ${bytes}.`;
    host.append(size);
  }
  // The whole script is shown, not cut to a scrolling box, so nothing below the fold is missed.
  if (typeof review.contents === "string") {
    const code = document.createElement("pre");
    code.textContent = safe(review.contents);
    host.append(code);
  }
  if (!review.reviewable) {
    // Only what is shown in full can be trusted here; the terminal reads the file itself.
    const why = document.createElement("p");
    why.textContent = review.contents_hidden_text
      ? "Part of this script looks like a key and is hidden above, so it cannot be trusted here. Read the file itself, then trust it from the terminal: `recode mcp project-trust inspect`, then `recode mcp project-trust grant --file-review-id ID`."
      : "This script cannot be shown here, so it cannot be trusted here. Read the file itself, then trust it from the terminal: `recode mcp project-trust inspect`, then `recode mcp project-trust grant --file-review-id ID`.";
    host.append(why);
  }
  if (review.reviewable && typeof review.contents === "string") {
    const actions = document.createElement("div");
    actions.className = "toolbox-actions";
    const trust = document.createElement("button");
    trust.type = "button";
    trust.className = "button secondary tiny";
    trust.textContent = "Trust and run";
    trust.title = "Trust this script exactly as shown. It runs with your permissions, outside the sandbox. Any change to it needs trust again.";
    trust.addEventListener("click", () => void runToolboxTool(scriptName, review));
    const cancel = document.createElement("button");
    cancel.type = "button";
    cancel.className = "button quiet tiny";
    cancel.textContent = "Cancel";
    cancel.addEventListener("click", () => {
      host.hidden = true;
      host.replaceChildren();
    });
    actions.append(trust, cancel);
    host.append(actions);
  }
  host.hidden = false;
  host.scrollIntoView?.({ block: "nearest" });
}

async function runChangesReview(pathFilter = "") {
  if (!ui["changes-review-panel"]) return;
  ui["changes-review-panel"].hidden = false;
  if (ui["changes-review-summary"]) {
    ui["changes-review-summary"].textContent = "Reviewing changes…";
  }
  ui["changes-review-list"]?.replaceChildren();
  try {
    const res = await fetch("/api/changes/review", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify(pathFilter ? { path: pathFilter } : {}),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      if (ui["changes-review-summary"]) {
        ui["changes-review-summary"].textContent = data.message || `Review failed (${res.status})`;
      }
      return;
    }
    if (ui["changes-review-summary"]) {
      ui["changes-review-summary"].textContent = safe(data.summary || "Review complete.");
    }
    const findings = Array.isArray(data.findings) ? data.findings : [];
    for (const f of findings) {
      const li = document.createElement("li");
      li.className = "changes-review-row";
      const meta = document.createElement("div");
      meta.className = "changes-review-meta";
      const titleRow = document.createElement("div");
      titleRow.className = "changes-review-title";
      const sev = document.createElement("span");
      sev.className = `review-sev-pill ${safe(f.severity || "suggestion")}`;
      sev.textContent = safe(f.severity || "note");
      const title = document.createElement("strong");
      title.textContent = safe(f.title || "Finding");
      const fileLink = document.createElement("button");
      fileLink.type = "button";
      fileLink.className = "button quiet tiny";
      fileLink.textContent = `${safe(f.path)}:${Number(f.line || 1)}`;
      fileLink.addEventListener("click", () => {
        closeChangesModal();
        switchView("files");
        void openEditorFile(f.path);
      });
      titleRow.append(sev, title, fileLink);
      const detail = document.createElement("span");
      detail.className = "changes-review-detail";
      detail.textContent = safe(f.detail || "");
      meta.append(titleRow, detail);

      const fixBtn = document.createElement("button");
      fixBtn.type = "button";
      fixBtn.className = "button secondary tiny";
      fixBtn.textContent = "Fix in Chat";
      fixBtn.addEventListener("click", () => {
        closeChangesModal();
        switchView("session");
        if (ui.prompt) {
          ui.prompt.value = safe(f.fix_prompt || `Fix issue in @${f.path}:${f.line}`);
          ui.prompt.focus();
        }
      });
      li.append(meta, fixBtn);
      ui["changes-review-list"]?.append(li);
    }
  } catch {
    if (ui["changes-review-summary"]) {
      ui["changes-review-summary"].textContent = "Could not complete diff review.";
    }
  }
}

ui["sidebar-export-thread"]?.addEventListener("click", () => exportThread("md"));
ui["handoff-close"]?.addEventListener("click", closeHandoffModal);
ui["handoff-cancel-btn"]?.addEventListener("click", closeHandoffModal);
ui["handoff-goal-input"]?.addEventListener("input", () => {
  if (ui["handoff-brief-input"]) {
    ui["handoff-brief-input"].value = collectHandoffBrief(
      ui["handoff-goal-input"].value.trim(),
    );
  }
});
ui["handoff-confirm-btn"]?.addEventListener("click", () => {
  const brief = ui["handoff-brief-input"]?.value || collectHandoffBrief("");
  void finalizeHandoffWithBrief(brief);
});

ui["toolbox-add-agents-btn"]?.addEventListener("click", () => void createToolboxStarter("agents_md"));
ui["toolbox-add-design-btn"]?.addEventListener("click", () => void createToolboxStarter("design_md"));
ui["toolbox-add-rule-btn"]?.addEventListener("click", () => void createToolboxStarter("glob_rule"));
ui["toolbox-add-script-btn"]?.addEventListener("click", () => void createToolboxStarter("toolbox_script"));
ui["toolbox-refresh-btn"]?.addEventListener("click", () => void loadToolbox());
ui["changes-review-btn"]?.addEventListener("click", () => void runChangesReview());

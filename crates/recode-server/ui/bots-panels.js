"use strict";
// Bots side panels: Work, Needs you and Memory. Settings lives in bots-settings.js.
// Each panel is { live, load(ctx) -> data, render(ctx, data) -> Node }; bots.js hosts them.
(() => {
  const TASK_STATES = {
    queued: ["Queued", null],
    provisioning: ["Setting up", "run"],
    running: ["Working", "run"],
    verifying: ["Checking", "run"],
    reviewing: ["Bot reviewing", "wait"],
    awaiting_approval: ["Needs your approval", "wait"],
    publishing: ["Opening pull request", "run"],
    succeeded: ["Done", "ok"],
    failed: ["Failed", "bad"],
    cancelled: ["Cancelled", null],
    blocked: ["Blocked", "wait"],
  };
  const CANCELLABLE = new Set([
    "queued",
    "provisioning",
    "running",
    "verifying",
    "reviewing",
    "awaiting_approval",
    "blocked",
  ]);
  const RUN_KINDS = { lead: "Planning", worker: "Worker", verify: "Checks", integration: "Combine" };
  const INBOX_KINDS = {
    review_patch: "Review",
    promote_release: "Promote",
    decision: "Decision",
    approval: "Approval",
    access: "Access",
    budget: "Budget",
    blocker: "Blocked",
  };
  const RELEASE_STATES = {
    queued: ["Queued", null],
    integrating: ["Integrating", "run"],
    staging: ["Staging", "run"],
    awaiting_promote: ["Ready to Ship", "wait"],
    promoting: ["Promoting", "run"],
    checking_health: ["Health Check", "run"],
    live: ["Live", "ok"],
    rolling_back: ["Rolling back", "wait"],
    rolled_back: ["Rolled back", "bad"],
    failed: ["Failed", "bad"],
    cancelled: ["Cancelled", null],
  };
  const MEMORY_KINDS = ["preference", "constraint", "fact", "decision", "procedure", "question"];
  const MEMORY_STATUS = {
    user_instruction: ["Your instruction", "ok"],
    verified_observation: ["Verified", "run"],
    hypothesis: ["Hunch", "wait"],
  };
  const SNOOZE_MS = 60 * 60 * 1000;
  const CONFIRM_RESET_MS = 4000;
  const OBJECTIVE_PREVIEW = 280;

  const panels = (globalThis.RecodeBotsPanels = globalThis.RecodeBotsPanels || {});
  const view = { inboxAll: false };

  function item(ctx, tone, muted) {
    const node = ctx.make("article", `bots-item${tone ? ` tone-${tone}` : ""}${muted ? " is-muted" : ""}`);
    return node;
  }

  function top(ctx, title, pillNode) {
    const row = ctx.make("div", "bots-item-top");
    row.append(ctx.make("div", "bots-item-title", title));
    if (pillNode) row.append(pillNode);
    return row;
  }

  function flag(ctx, text, tone) {
    return ctx.make("span", `bots-flag${tone ? ` tone-${tone}` : ""}`, text);
  }

  function section(ctx, title) {
    return ctx.make("h3", "bots-section-title", title);
  }

  // A button that needs a second click within a few seconds.
  function confirmButton(ctx, label, armedLabel, kind, onConfirm) {
    const node = ctx.button(label, kind);
    let timer = null;
    node.addEventListener("click", async () => {
      if (!timer) {
        node.textContent = armedLabel;
        timer = setTimeout(() => {
          timer = null;
          node.textContent = label;
        }, CONFIRM_RESET_MS);
        return;
      }
      clearTimeout(timer);
      timer = null;
      node.textContent = label;
      await onConfirm(node);
    });
    return node;
  }

  function truncate(text, max) {
    const value = String(text || "");
    return value.length > max ? `${value.slice(0, max - 1)}…` : value;
  }

  const MAX_CODE_LINES = 6000;

  function diffClass(line) {
    if (line.startsWith("diff --git") || line.startsWith("+++ ") || line.startsWith("--- ")) return "d-file";
    if (line.startsWith("+")) return "d-add";
    if (line.startsWith("-")) return "d-del";
    if (line.startsWith("@@")) return "d-hunk";
    return null;
  }

  // Text or a coloured diff, capped so a huge artifact cannot freeze the page.
  panels.codeBlock = (make, text, isDiff) => {
    const pre = make("pre", "bots-code");
    const lines = String(text).split("\n");
    const shown = lines.slice(0, MAX_CODE_LINES);
    if (isDiff) {
      pre.append(...shown.map((line) => make("span", diffClass(line), `${line}\n`)));
    } else {
      pre.textContent = shown.join("\n");
    }
    if (lines.length > shown.length) {
      pre.append(make("span", "d-hunk", `\n${lines.length - shown.length} more lines not shown`));
    }
    return pre;
  };

  // ---- Work ----------------------------------------------------------------------------------

  function usageCard(ctx, data) {
    const totals = data.requests_today || { confirmed: 0, reserved_or_unknown: 0 };
    const used = (totals.confirmed || 0) + (totals.reserved_or_unknown || 0);
    const max = data.limits.max_requests_per_day;
    const share = max > 0 ? used / max : 1;
    const tone = share >= 1 ? "bad" : share >= 0.8 ? "wait" : null;
    const card = item(ctx, tone);
    card.append(top(ctx, "Today", ctx.pill(`${used} of ${max} requests`, tone || "ok")));
    const meter = ctx.make("div", `bots-meter${tone ? ` tone-${tone}` : ""}`);
    const fill = ctx.make("span");
    fill.style.width = `${Math.min(100, Math.round(share * 100))}%`;
    meter.append(fill);
    meter.setAttribute("role", "meter");
    meter.setAttribute("aria-valuemin", "0");
    meter.setAttribute("aria-valuemax", String(max));
    meter.setAttribute("aria-valuenow", String(used));
    meter.setAttribute("aria-label", "Model requests used today");
    const live = data.tasks.reduce(
      (sum, entry) => sum + entry.runs.filter((run) => run.kind === "worker" && run.ended_at_ms == null).length,
      0,
    );
    const metered =
      data.metered_micro_usd_today > 0
        ? ` ${globalThis.RecodeDollars.text(data.metered_micro_usd_today, "four")} metered.`
        : "";
    const cost =
      data.estimated_micro_usd_today == null
        ? metered || "Cost unknown: set a price per request in Settings."
        : `About ${globalThis.RecodeDollars.text(data.estimated_micro_usd_today)} estimated.${metered}`;
    card.append(
      meter,
      ctx.make(
        "div",
        "bots-item-text",
        `${totals.confirmed} confirmed by the provider, ${totals.reserved_or_unknown} reserved for running or unreported work. ${cost}`,
      ),
      ctx.make("div", "bots-item-meta", `${live} of ${data.limits.max_concurrent_workers} workers busy · resets at midnight UTC`),
    );
    return card;
  }

  function runLine(ctx, run) {
    const live = run.ended_at_ms == null;
    const used =
      run.used_requests == null
        ? live
          ? `${run.reserved_requests} reserved`
          : "requests unknown"
        : `${run.used_requests} request${run.used_requests === 1 ? "" : "s"}`;
    const took = ctx.duration((run.ended_at_ms ?? Date.now()) - run.started_at_ms);
    const exit = run.exit_code == null ? "" : ` (exit ${run.exit_code})`;
    const note = run.note ? ` · ${run.note}` : "";
    return `${RUN_KINDS[run.kind] || run.kind} · ${run.state}${exit} · ${used} · ${took}${note}`;
  }

  function outcomeFlags(ctx, task) {
    const o = task.outcomes;
    const flags = ctx.make("div", "bots-chips");
    flags.append(flag(ctx, o.patch_prepared ? "Patch ready" : "No patch yet", o.patch_prepared ? "ok" : null));
    if (o.checks_passed === true) flags.append(flag(ctx, "Checks passed", "ok"));
    else if (o.checks_passed === false) flags.append(flag(ctx, "Checks failed", "bad"));
    else flags.append(flag(ctx, "Checks didn't run"));
    if (o.reviewed) flags.append(flag(ctx, "Reviewed", "ok"));
    if (o.approved) flags.append(flag(ctx, "Approved by you", "ok"));
    if (o.pr_url) {
      const pr = flag(ctx, "", "ok");
      const link = ctx.make("a", null, o.merged ? "Pull request merged" : "Pull request");
      link.href = o.pr_url;
      link.target = "_blank";
      link.rel = "noopener noreferrer";
      pr.append(link);
      flags.append(pr);
    }
    const previewUrl = o.staged_url || o.preview_url;
    if (previewUrl) {
      const chip = flag(ctx, "", "run");
      const link = ctx.make("a", null, "Preview ↗");
      link.href = previewUrl;
      link.target = "_blank";
      link.rel = "noopener noreferrer";
      chip.append(link);
      flags.append(chip);
    }
    if (o.production_url) {
      const chip = flag(ctx, "", "ok");
      const link = ctx.make("a", null, "Live ↗");
      link.href = o.production_url;
      link.target = "_blank";
      link.rel = "noopener noreferrer";
      chip.append(link);
      flags.append(chip);
    }
    if (o.cost_micro_usd != null) {
      flags.append(flag(ctx, globalThis.RecodeDollars.text(o.cost_micro_usd, "four"), null));
    }
    return flags;
  }

  function taskDetails(ctx, entry) {
    const { task, runs, artifacts, operations } = entry;
    const details = ctx.make("details");
    details.append(ctx.make("summary", null, `Details · ${runs.length} run${runs.length === 1 ? "" : "s"}`));
    const facts = [
      task.branch ? `Branch ${task.branch}` : null,
      task.base_commit ? `Base ${task.base_commit.slice(0, 10)}` : null,
      task.write_scope.length ? `May change ${task.write_scope.join(", ")}` : "May change any file",
      task.depends_on.length ? `Waits for ${task.depends_on.length} task(s)` : null,
      task.changed_files.length ? `Changed ${task.changed_files.join(", ")}` : null,
    ].filter(Boolean);
    details.append(ctx.make("div", "bots-item-meta", facts.join(" · ")));
    if (runs.length) {
      const list = ctx.make("ul", "bots-runs");
      for (const run of runs) list.append(ctx.make("li", null, runLine(ctx, run)));
      details.append(list);
    }
    for (const op of operations) {
      details.append(ctx.make("div", "bots-item-meta", `${op.kind}: ${op.state} after ${op.attempts} attempt(s)`));
    }
    if (artifacts.length) {
      const links = ctx.make("div", "bots-chips");
      for (const artifact of artifacts) {
        const link = ctx.make("button", "bots-link", artifact.label || artifact.kind);
        link.type = "button";
        link.addEventListener("click", () => ctx.showArtifact(artifact));
        links.append(link);
      }
      details.append(links);
    }
    return details;
  }

  function taskCard(ctx, entry) {
    const { task } = entry;
    const [label, tone] = TASK_STATES[task.state] || [task.state, null];
    const card = item(ctx, tone === "bad" ? "bad" : task.state === "awaiting_approval" ? "wait" : null);
    card.append(top(ctx, task.title, ctx.pill(label, tone)));
    const combine = task.kind === "integration" ? `Combines ${task.inputs.length} tasks · ` : "";
    card.append(
      ctx.make(
        "div",
        "bots-item-meta",
        `${combine}Attempt ${task.attempt} of ${task.max_attempts} · updated ${ctx.when(task.updated_at_ms)}`,
      ),
    );
    if (task.objective) card.append(ctx.make("div", "bots-item-text", truncate(task.objective, OBJECTIVE_PREVIEW)));
    card.append(outcomeFlags(ctx, task));
    if (task.failure) card.append(ctx.make("div", "bots-error", task.failure));
    if (task.next_attempt_at_ms && task.state === "queued") {
      card.append(ctx.make("div", "bots-item-meta", `Tries again at ${ctx.clock(task.next_attempt_at_ms)}`));
    }
    card.append(taskDetails(ctx, entry));
    if (CANCELLABLE.has(task.state)) {
      const error = ctx.make("div", "bots-error");
      const actions = ctx.make("div", "bots-actions");
      actions.append(
        confirmButton(ctx, "Cancel task", "Cancel it?", "quiet", (btn) =>
          ctx.act(
            btn,
            async () => {
              await ctx.api("POST", `/api/bots/${ctx.enc(ctx.botId)}/tasks/${ctx.enc(task.id)}/cancel`, {});
              await ctx.refreshAll();
            },
            error,
          ),
        ),
      );
      card.append(actions, error);
    }
    return card;
  }

  function releaseCard(ctx, rel) {
    const [label, tone] = RELEASE_STATES[rel.state] || [rel.state, null];
    const card = item(ctx, tone === "bad" ? "bad" : rel.state === "awaiting_promote" ? "wait" : null);
    const shortCommit = (rel.integrated_commit || rel.source_commit || "").slice(0, 8);
    card.append(top(ctx, `${rel.target || "Release"} · ${shortCommit}`, ctx.pill(label, tone)));
    card.append(
      ctx.make(
        "div",
        "bots-item-meta",
        `${rel.delivery_mode.replace("_", " ")} · updated ${ctx.when(rel.updated_at_ms)}`,
      ),
    );
    const links = ctx.make("div", "bots-chips");
    if (rel.staged_url) {
      const chip = flag(ctx, "", "run");
      const a = ctx.make("a", null, "Staged preview ↗");
      a.href = rel.staged_url;
      a.target = "_blank";
      a.rel = "noopener noreferrer";
      chip.append(a);
      links.append(chip);
    }
    if (rel.production_url) {
      const chip = flag(ctx, "", "ok");
      const a = ctx.make("a", null, "Live production ↗");
      a.href = rel.production_url;
      a.target = "_blank";
      a.rel = "noopener noreferrer";
      chip.append(a);
      links.append(chip);
    }
    if (links.childNodes.length) card.append(links);
    if (rel.failure) card.append(ctx.make("div", "bots-error", rel.failure));
    if (rel.state === "awaiting_promote" || (rel.state === "live" && rel.previous_deployment_id)) {
      const error = ctx.make("div", "bots-error");
      const actions = ctx.make("div", "bots-actions");
      if (rel.state === "awaiting_promote") {
        const promote = ctx.button("Promote to Prod", "primary");
        promote.addEventListener("click", () =>
          ctx.act(
            promote,
            async () => {
              await ctx.api("POST", `/api/bots/${ctx.enc(ctx.botId)}/releases/${ctx.enc(rel.id)}/promote`, {});
              await ctx.refreshAll();
            },
            error,
          ),
        );
        actions.append(promote);
      }
      if (rel.state === "live" && rel.previous_deployment_id) {
        actions.append(
          confirmButton(ctx, "Rollback", "Roll back live prod?", "bots-danger", (btn) =>
            ctx.act(
              btn,
              async () => {
                await ctx.api("POST", `/api/bots/${ctx.enc(ctx.botId)}/releases/${ctx.enc(rel.id)}/rollback`, {
                  reason: "manual rollback from UI",
                });
                await ctx.refreshAll();
              },
              error,
            ),
          ),
        );
      }
      card.append(actions, error);
    }
    return card;
  }

  panels.work = {
    live: true,
    load: (ctx) => ctx.api("GET", `/api/bots/${ctx.enc(ctx.botId)}/work`),
    render(ctx, data) {
      const root = document.createDocumentFragment();
      root.append(usageCard(ctx, data));
      if (Array.isArray(data.releases) && data.releases.length) {
        root.append(section(ctx, "Releases"));
        for (const rel of data.releases) root.append(releaseCard(ctx, rel));
      }
      root.append(section(ctx, "Tasks"));
      if (!data.tasks.length) {
        root.append(ctx.make("div", "bots-item-meta", "No tasks yet. Ask the bot for something in the chat."));
      }
      for (const entry of data.tasks) root.append(taskCard(ctx, entry));
      if (data.lead_runs.length) {
        const details = ctx.make("details", "bots-item");
        details.append(ctx.make("summary", null, `Planning runs (${data.lead_runs.length})`));
        const list = ctx.make("ul", "bots-runs");
        for (const run of data.lead_runs) list.append(ctx.make("li", null, `${ctx.when(run.started_at_ms)} · ${runLine(ctx, run)}`));
        details.append(list);
        root.append(details);
      }
      return root;
    },
  };

  // ---- Needs you -----------------------------------------------------------------------------

  function answer(ctx, entry, decision, text, errorEl, control) {
    const body = { decision, text: text || "" };
    if (decision === "snooze") body.snooze_until_ms = Date.now() + SNOOZE_MS;
    return ctx.act(
      control,
      async () => {
        await ctx.api("POST", `/api/bots/inbox/${ctx.enc(entry.item.id)}/answer`, body);
        await ctx.refreshAll();
      },
      errorEl,
    );
  }

  function evidence(ctx, entry) {
    const { item: it } = entry;
    const parts = [];
    const ev = it.evidence || {};
    if (Array.isArray(ev.files) && ev.files.length) {
      const details = ctx.make("details");
      details.append(ctx.make("summary", null, `${ev.files.length} changed file(s)`));
      const list = ctx.make("ul");
      for (const file of ev.files) list.append(ctx.make("li", "bots-mono", file));
      details.append(list);
      parts.push(details);
    }
    if (ev.staged_url) {
      const chip = flag(ctx, "", "run");
      const a = ctx.make("a", null, "Open Staged Preview ↗");
      a.href = ev.staged_url;
      a.target = "_blank";
      a.rel = "noopener noreferrer";
      chip.append(a);
      parts.push(chip);
    }
    if (ev.patch_artifact) {
      const link = ctx.make("button", "bots-link", "View the patch");
      link.type = "button";
      link.addEventListener("click", () => ctx.showArtifact({ id: ev.patch_artifact, kind: "patch", label: it.title }));
      parts.push(link);
    }
    const event = it.action?.event;
    if (event && it.action?.kind === "act_on_event") {
      const details = ctx.make("details");
      details.append(ctx.make("summary", null, "What happened (written by someone else)"));
      details.append(ctx.make("pre", "bots-code", truncate(event.text || JSON.stringify(event, null, 2), 4000)));
      parts.push(details);
    }
    return parts;
  }

  function inboxActions(ctx, entry) {
    const { item: it } = entry;
    const wrap = ctx.make("div", "bots-inline");
    const note = ctx.make("textarea");
    note.rows = 2;
    note.maxLength = 4000;
    const error = ctx.make("div", "bots-error");
    const actions = ctx.make("div", "bots-actions");
    const send = (decision, label, kind, needsText) => {
      const btn = ctx.button(label, kind);
      btn.addEventListener("click", () => {
        if (needsText && !note.value.trim()) {
          error.textContent = "Write a few words first.";
          note.focus();
          return;
        }
        void answer(ctx, entry, decision, note.value.trim(), error, btn);
      });
      return btn;
    };
    const kind = it.action?.kind;
    if (kind === "promote_release") {
      note.placeholder = "Optional note";
      actions.append(
        send("approve", "Promote to Prod", "primary"),
        send("reject", "Cancel release", "bots-danger"),
      );
    } else if (kind === "publish_pr") {
      note.placeholder = "What should change? (needed for Request changes)";
      actions.append(
        send("approve", "Approve and open PR", "primary"),
        send("request_changes", "Request changes", "quiet", true),
        send("reject", "Reject", "bots-danger"),
      );
    } else if (kind === "start_task") {
      note.placeholder = "Optional reason";
      actions.append(send("approve", "Start it", "primary"), send("reject", "Don't", "quiet"));
    } else if (kind === "retry_publish") {
      note.placeholder = "Reply to the bot";
      actions.append(
        send("approve", "Try again", "primary"),
        send("reply", "Reply", "quiet", true),
        send("reject", "Give up", "bots-danger"),
      );
    } else if (kind === "act_on_event") {
      note.placeholder = "Optional note";
      actions.append(send("approve", "Act on it", "primary"), send("reject", "Ignore", "quiet"));
    } else {
      note.placeholder = "Your answer";
      actions.append(send("reply", "Reply", "primary", true));
      if (it.recommendation) actions.append(send("approve", "Go with the recommendation", "quiet"));
    }
    actions.append(send("snooze", "Snooze 1 h", "quiet"));
    wrap.append(note, actions, error);
    return wrap;
  }

  function inboxCard(ctx, entry) {
    const { item: it } = entry;
    const open = it.state === "open" || it.state === "snoozed";
    const card = item(ctx, open && entry.due ? "wait" : it.state === "stale" ? "bad" : null, !open || !entry.due);
    card.append(top(ctx, it.title, ctx.pill(INBOX_KINDS[it.kind] || it.kind, open ? "wait" : null)));
    if (it.why) card.append(ctx.make("div", "bots-item-text", it.why));
    if (it.recommendation) {
      const rec = ctx.make("div", "bots-item-text");
      rec.append(ctx.make("strong", null, "Recommended: "), document.createTextNode(it.recommendation));
      card.append(rec);
    }
    // Items with an action show their choices as buttons; only free questions list them.
    if (it.alternatives?.length && !it.action?.kind) {
      const list = ctx.make("ul");
      for (const alt of it.alternatives) list.append(ctx.make("li", null, alt));
      card.append(list);
    }
    if (it.after_text && open) card.append(ctx.make("div", "bots-item-meta", `If you approve: ${it.after_text}`));
    card.append(...evidence(ctx, entry));
    const status =
      it.state === "snoozed"
        ? `Snoozed until ${ctx.when(it.snooze_until_ms)}`
        : open
          ? `Asked ${ctx.when(it.created_at_ms)}`
          : `${it.state.replace("_", " ")} ${ctx.when(it.resolved_at_ms)}${it.response_text ? `: ${it.response_text}` : ""}`;
    card.append(ctx.make("div", "bots-item-meta", status));
    if (open) card.append(inboxActions(ctx, entry));
    return card;
  }

  panels.inbox = {
    live: true,
    load: (ctx) =>
      ctx.api("GET", `/api/bots/inbox?bot=${ctx.enc(ctx.botId)}${view.inboxAll ? "&all=true" : ""}`),
    render(ctx, data) {
      const root = document.createDocumentFragment();
      const bar = ctx.make("div", "bots-item-top");
      const lead =
        data.needs_you > 0
          ? `${data.needs_you} thing${data.needs_you === 1 ? "" : "s"} need${data.needs_you === 1 ? "s" : ""} you`
          : "Nothing needs you";
      bar.append(ctx.make("div", "bots-item-title", lead));
      bar.append(
        ctx.button(view.inboxAll ? "Hide answered" : "Show answered", "quiet", () => {
          view.inboxAll = !view.inboxAll;
          void ctx.refresh();
        }),
      );
      root.append(bar);
      if (!data.items.length) {
        root.append(ctx.make("div", "bots-item-meta", "When the bot needs a decision, an approval or an answer, it shows up here."));
      }
      for (const entry of data.items) root.append(inboxCard(ctx, entry));
      return root;
    },
  };

  // ---- Memory --------------------------------------------------------------------------------

  function sourceText(source) {
    if (source == null || typeof source !== "object") return String(source);
    if (source.event != null) return `message #${source.event}`;
    if (source.artifact) return "artifact";
    if (source.task) return "task";
    if (source.url) return source.url;
    return Object.entries(source)
      .map(([key, value]) => `${key}: ${value}`)
      .join(", ");
  }

  function memoryCard(ctx, entry) {
    const gone = entry.deleted_at_ms != null || entry.superseded_by != null;
    const [label, tone] = MEMORY_STATUS[entry.status] || [entry.status, null];
    const card = item(ctx, entry.disputed ? "bad" : null, gone);
    const chips = ctx.make("div", "bots-chips");
    chips.append(ctx.pill(label, tone), flag(ctx, entry.kind));
    if (entry.scope !== "project") chips.append(flag(ctx, entry.scope));
    if (entry.disputed) chips.append(flag(ctx, "Disputed", "bad"));
    if (entry.superseded_by) chips.append(flag(ctx, "Replaced"));
    if (entry.deleted_at_ms) chips.append(flag(ctx, "Deleted"));
    card.append(chips);
    card.append(ctx.make("div", "bots-item-text", entry.deleted_at_ms ? "(deleted)" : entry.text));
    const sources = entry.sources.map(sourceText).join(", ");
    card.append(
      ctx.make("div", "bots-item-meta", `${sources ? `From ${sources} · ` : ""}saved ${ctx.when(entry.created_at_ms)}`),
    );
    if (!gone) card.append(memoryActions(ctx, entry));
    return card;
  }

  function memoryActions(ctx, entry) {
    const wrap = ctx.make("div", "bots-inline");
    const error = ctx.make("div", "bots-error");
    const actions = ctx.make("div", "bots-actions");
    const change = (body, control) =>
      ctx.act(
        control,
        async () => {
          await ctx.api("POST", `/api/bots/${ctx.enc(ctx.botId)}/memory/${ctx.enc(entry.id)}`, body);
          await ctx.refresh();
        },
        error,
      );
    const correct = ctx.button("Correct", "quiet", () => {
      const editor = ctx.make("textarea");
      editor.value = entry.text;
      editor.rows = 3;
      const save = ctx.button("Save correction", "primary", () => {
        const text = editor.value.trim();
        if (!text) {
          error.textContent = "The correction can't be empty.";
          return;
        }
        void change({ op: "correct", text }, save);
      });
      wrap.replaceChildren(editor, save, error);
      editor.focus();
    });
    const dispute = ctx.button(entry.disputed ? "Not disputed" : "Dispute", "quiet");
    dispute.addEventListener("click", () => change({ op: "dispute", disputed: !entry.disputed }, dispute));
    if (entry.sources.length) {
      const open = ctx.button(`Sources (${entry.sources.length})`, "quiet");
      open.addEventListener("click", () => ctx.act(open, () => showSources(ctx, entry), error));
      actions.append(open);
    }
    actions.append(
      correct,
      dispute,
      confirmButton(ctx, "Delete", "Delete it?", "quiet", (btn) => change({ op: "delete" }, btn)),
    );
    wrap.append(actions, error);
    return wrap;
  }

  const SOURCE_ACTORS = { user: "You", bot: "The bot", controller: "Recodeing", trigger: "A trigger" };

  // Reopen what a memory rests on: the message, task or file it was saved from.
  async function showSources(ctx, entry) {
    const data = await ctx.api("GET", `/api/bots/${ctx.enc(ctx.botId)}/memory/${ctx.enc(entry.id)}/sources`);
    const list = ctx.make("div", "bots-evidence");
    for (const source of data.sources) list.append(sourceCard(ctx, source));
    const body = ctx.make("div");
    body.append(ctx.make("div", "bots-item-text", entry.text), list);
    ctx.openSheet("Why it remembers this", body, false);
  }

  function sourceCard(ctx, source) {
    const card = ctx.make("div", "bots-item");
    if (source.kind === "event") {
      const who = SOURCE_ACTORS[source.event.actor] || source.event.actor;
      card.append(
        ctx.make("div", "bots-item-meta", `${who} · message #${source.seq} · ${ctx.when(source.event.created_at_ms)}`),
        ctx.make("div", "bots-item-text", source.event.text),
      );
    } else if (source.kind === "task") {
      card.append(
        ctx.make("div", "bots-item-meta", `Task · ${source.task.state}`),
        ctx.make("div", "bots-item-text", source.task.title),
      );
    } else if (source.kind === "artifact") {
      const open = ctx.button(`Open ${source.artifact.label || source.artifact.kind}`, "quiet", () =>
        ctx.showArtifact(source.artifact),
      );
      card.append(ctx.make("div", "bots-item-meta", `${source.artifact.kind} · ${source.artifact.bytes} bytes`), open);
    } else {
      card.append(ctx.make("div", "bots-item-meta", "No longer available"), ctx.make("code", null, JSON.stringify(source.source)));
    }
    return card;
  }

  function addMemoryForm(ctx) {
    const form = ctx.make("form", "bots-item bots-form");
    const kind = ctx.make("select");
    kind.setAttribute("aria-label", "Kind");
    for (const value of MEMORY_KINDS) {
      const option = ctx.make("option", null, value);
      option.value = value;
      kind.append(option);
    }
    const text = ctx.make("textarea");
    text.rows = 2;
    text.maxLength = 4000;
    text.placeholder = "Something the bot should always keep in mind";
    text.setAttribute("aria-label", "What to remember");
    const error = ctx.make("div", "bots-error");
    const save = ctx.make("button", "button primary", "Remember");
    save.type = "submit";
    const row = ctx.make("div", "bots-actions");
    row.append(kind, save);
    form.append(
      ctx.make("div", "bots-item-title", "Tell it to remember"),
      ctx.make("div", "bots-item-meta", "Saved as your instruction. Your instructions win over the bot's own notes."),
      text,
      row,
      error,
    );
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      if (!text.value.trim()) return;
      const saved = await ctx.act(
        save,
        () => ctx.api("POST", `/api/bots/${ctx.enc(ctx.botId)}/memory`, { kind: kind.value, text: text.value.trim() }),
        error,
      );
      if (saved) {
        text.value = "";
        await ctx.refreshAll();
      }
    });
    return form;
  }

  async function showExport(ctx, control) {
    const data = await ctx.act(control, () => ctx.api("GET", `/api/bots/${ctx.enc(ctx.botId)}/memory/export`));
    if (!data) return;
    const json = JSON.stringify(data, null, 2);
    const body = ctx.make("div", "bots-form");
    const actions = ctx.make("div", "bots-actions");
    const status = ctx.make("span", "bots-ok");
    const copy = ctx.button("Copy", "primary", async () => {
      try {
        await navigator.clipboard.writeText(json);
        status.textContent = "Copied.";
      } catch (error) {
        status.textContent = "";
        status.className = "bots-error";
        status.textContent = `Could not copy: ${error.message}`;
      }
    });
    const download = ctx.button("Download", "quiet", () => {
      const url = URL.createObjectURL(new Blob([json], { type: "application/json" }));
      const link = ctx.make("a");
      link.href = url;
      link.download = "bot-memory.json";
      document.body.append(link);
      link.click();
      link.remove();
      setTimeout(() => URL.revokeObjectURL(url), CONFIRM_RESET_MS);
    });
    actions.append(copy, download, status);
    const pre = ctx.make("pre", "bots-code", json);
    body.append(actions, pre);
    ctx.openSheet(`Memory of ${ctx.bot?.name || "this bot"}`, body, true);
  }

  panels.memory = {
    live: true,
    load: (ctx) => ctx.api("GET", `/api/bots/${ctx.enc(ctx.botId)}/memory`),
    render(ctx, data) {
      const root = document.createDocumentFragment();
      const current = data.entries.filter((e) => e.deleted_at_ms == null && e.superseded_by == null);
      const past = data.entries.filter((e) => e.deleted_at_ms != null || e.superseded_by != null);
      const bar = ctx.make("div", "bots-item-top");
      bar.append(ctx.make("div", "bots-item-title", `${current.length} thing${current.length === 1 ? "" : "s"} remembered`));
      const exportBtn = ctx.button("Export", "quiet");
      exportBtn.addEventListener("click", () => showExport(ctx, exportBtn));
      bar.append(exportBtn);
      root.append(bar, addMemoryForm(ctx));
      for (const entry of current) root.append(memoryCard(ctx, entry));
      if (past.length) {
        const details = ctx.make("details");
        details.append(ctx.make("summary", "bots-section-title", `Replaced and deleted (${past.length})`));
        for (const entry of past) details.append(memoryCard(ctx, entry));
        root.append(details);
      }
      return root;
    },
  };
})();

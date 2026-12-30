"use strict";
// Bots side panels: Work, Needs you and Memory, and the parts that all panels are made of. Settings is in
// bots-settings.js, Cloud in bots-cloud.js. Each panel is { live, load(ctx) -> data, render(ctx, data) -> Node }; bots.js
// hosts them. What has a `data-keep` stays as the person left it when its panel is drawn anew, and while something has a
// `data-holds` the panel does not change on its own.
(() => {
  // How a task stands: the word, and its colour.
  const TASK_STATES = {
    queued: ["Waiting to start", null],
    provisioning: ["Starting", "run"],
    running: ["Working", "run"],
    verifying: ["Checking", "run"],
    reviewing: ["The bot reviews it", "run"],
    awaiting_approval: ["Waiting for you", "wait"],
    publishing: ["Publishing", "run"],
    succeeded: ["Finished", "ok"],
    failed: ["Failed", "bad"],
    cancelled: ["Cancelled", null],
    blocked: ["Blocked", "wait"],
  };
  const CANCELLABLE = new Set(["queued", "provisioning", "running", "verifying", "reviewing", "awaiting_approval", "blocked"]);
  const RUN_KINDS = { lead: "Planning", worker: "Work", verify: "Checks", integration: "Putting together" };
  const RUN_STATES = { starting: "starting", running: "at work", lost: "stopped without a result", cancelled: "cancelled" };
  const OPERATIONS = { publish_pr: "Opening the pull request" };
  const OPERATION_STATES = { requested: "asked for", succeeded: "done", failed: "failed", uncertain: "not known whether it worked" };
  const FILES = { patch: "Changes", summary: "Summary", verification: "Results of the checks", stdout: "Output", stderr: "Errors", conflict: "Conflict" };
  const RELEASE_STATES = {
    queued: ["Waiting to start", null],
    integrating: ["Putting together", "run"],
    staging: ["Making the preview", "run"],
    awaiting_promote: ["Ready to publish", "wait"],
    promoting: ["Publishing", "run"],
    checking_health: ["Checking the live page", "run"],
    live: ["Live", "ok"],
    rolling_back: ["Going back", "run"],
    rolled_back: ["Went back", "bad"],
    failed: ["Failed", "bad"],
    cancelled: ["Cancelled", null],
  };
  const DELIVERIES = { pr_only: "Goes out as a pull request", staged_promote: "Goes out when you publish it", auto_deploy: "Goes out by itself" };
  const ASK_KINDS = {
    review_patch: "Review",
    promote_release: "Publish",
    decision: "Decision",
    approval: "Approval",
    access: "Access",
    budget: "Budget",
    blocker: "Blocked",
  };
  const OPTIONAL = "You can leave it empty.";
  // What can be answered to what the bot wants to do: the name of the field, a sentence about it, and the buttons as
  // [decision, name, look, whether it needs text].
  const CHOICES = {
    promote_release: ["Note", OPTIONAL, [["approve", "Publish", "primary"], ["reject", "Do not publish", "danger"]]],
    publish_pr: [
      "What should change",
      "Needed only to ask for changes.",
      [["approve", "Approve and open the pull request", "primary"], ["request_changes", "Ask for changes", "quiet", true], ["reject", "Reject", "danger"]],
    ],
    start_task: ["Reason", OPTIONAL, [["approve", "Start it", "primary"], ["reject", "Do not start it", "quiet"]]],
    retry_publish: ["Your reply", "Needed only to reply.", [["approve", "Try again", "primary"], ["reply", "Reply", "quiet", true], ["reject", "Give up", "danger"]]],
    act_on_event: ["Note", OPTIONAL, [["approve", "Act on it", "primary"], ["reject", "Ignore it", "quiet"]]],
  };
  const ANSWERED = {
    approved: "Approved",
    rejected: "Rejected",
    changes_requested: "Changes asked for",
    answered: "Answered",
    stale: "Out of date since",
    withdrawn: "No longer needed since",
  };
  const MEMORY_KINDS = {
    preference: "Preference",
    constraint: "Rule",
    fact: "Fact",
    decision: "Decision",
    procedure: "How to do something",
    question: "Open question",
  };
  const MEMORY_STATUS = {
    user_instruction: ["Your instruction", "ok"],
    verified_observation: ["Checked", "run"],
    hypothesis: ["A guess", "wait"],
  };
  const ACTORS = { user: "You", bot: "The bot", controller: "Recodeing", trigger: "Something outside" };
  const SNOOZE_MS = 60 * 60 * 1000;
  const CONFIRM_RESET_MS = 4000;
  const OBJECTIVE_PREVIEW = 280;
  const MAX_CODE_LINES = 6000;

  const panels = (globalThis.RecodeBotsPanels = globalThis.RecodeBotsPanels || {});
  const view = { inboxAll: false };

  // ---- Parts ---------------------------------------------------------------------------------

  const count = (number, word) => `${number} ${word}${number === 1 ? "" : "s"}`;
  const meta = (ctx, text) => ctx.make("div", "bots-item-meta", text);
  const said = (ctx, text) => ctx.make("div", "bots-item-text", text);
  const section = (ctx, title) => ctx.make("h3", "bots-section-title", title);

  /** A card: what it is about and, at its end, how that stands. `edge` gives it a colour. */
  function card(ctx, title, state, tone, edge) {
    const node = ctx.make("article", `bots-item${edge ? ` tone-${edge}` : ""}`);
    const top = ctx.make("div", "bots-item-top");
    top.append(ctx.make("div", "bots-item-title", title));
    if (state) top.append(ctx.pill(state, tone));
    node.append(top);
    return node;
  }

  /** Buttons in a row, and under them what went wrong when one was pressed. `keep` names the row in its panel. */
  function buttonRow(ctx, keep) {
    const row = ctx.make("div", "bots-actions");
    const wrong = ctx.wrongLine();
    wrong.dataset.keep = `wrong, ${keep}`;
    const add = (label, look, work) => {
      const node = ctx.button(label, `${look} btn-xs`, () => ctx.act(node, work, wrong));
      row.append(node);
      return node;
    };
    /** A button that asks `question` first, and does its work at a second press within a few seconds. */
    const addAsking = (label, question, look, work) => {
      let timer = null;
      const calm = () => {
        clearTimeout(timer);
        timer = null;
        delete node.dataset.holds;
        node.textContent = label;
      };
      const node = ctx.button(label, `${look} btn-xs`, () => {
        if (timer) {
          calm();
          return ctx.act(node, work, wrong);
        }
        node.textContent = question;
        node.dataset.holds = "";
        timer = setTimeout(calm, CONFIRM_RESET_MS);
        return undefined;
      });
      row.append(node);
    };
    return { row, wrong, add, addAsking };
  }

  /** A form in a panel, as in a sheet. The panel does not change under it while it works. */
  function panelForm(ctx, keep, fields, action, work) {
    const form = sheetForm(fields, action, () => ctx.busy(work));
    form.querySelector(".sheet-wrong").dataset.keep = `wrong, ${keep}`;
    return form;
  }

  function outLink(ctx, label, href, className) {
    return Object.assign(ctx.make("a", className, label), { href, target: "_blank", rel: "noopener noreferrer" });
  }

  function flag(ctx, content, tone) {
    const node = ctx.make("span", `bots-flag${tone ? ` tone-${tone}` : ""}`);
    node.append(content);
    return node;
  }

  function truncate(text, max) {
    const value = String(text || "");
    return value.length > max ? `${value.slice(0, max - 1)}…` : value;
  }

  function diffClass(line) {
    if (line.startsWith("diff --git") || line.startsWith("+++ ") || line.startsWith("--- ")) return "d-file";
    if (line.startsWith("+")) return "d-add";
    if (line.startsWith("-")) return "d-del";
    if (line.startsWith("@@")) return "d-hunk";
    return null;
  }

  // Text or a coloured diff, capped so a huge file cannot freeze the page.
  function codeBlock(make, text, isDiff) {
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
  }

  const fileName = ({ kind, label }) => FILES[kind] || label || kind;

  /** Opens a file that a bot left. Its label says how much changed, or whether the checks passed. */
  function fileButton(ctx, file, wrong) {
    const label = String(file.label || "").trim();
    const more = file.kind === "patch" ? label.split("\n").at(-1).trim() : label.match(/(passed|failed)$/)?.[0];
    const node = ctx.make("button", "bots-link", more ? `${fileName(file)}: ${more}` : fileName(file));
    node.type = "button";
    node.addEventListener("click", () => ctx.act(node, () => ctx.showArtifact(file), wrong));
    return node;
  }

  Object.assign(panels, { ASK_KINDS, card, buttonRow, panelForm, outLink, codeBlock, fileName });

  // ---- Work ----------------------------------------------------------------------------------

  function usageCard(ctx, data) {
    const totals = data.requests_today || { confirmed: 0, reserved_or_unknown: 0 };
    const used = (totals.confirmed || 0) + (totals.reserved_or_unknown || 0);
    const max = data.limits.max_requests_per_day;
    const share = max > 0 ? used / max : 1;
    const tone = share >= 1 ? "bad" : share >= 0.8 ? "wait" : null;
    const node = card(ctx, "Today", `${used} of ${max} requests`, tone || "ok", tone);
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
    const { text } = globalThis.RecodeDollars;
    const measured = data.metered_micro_usd_today > 0 ? `${text(data.metered_micro_usd_today, "four")} measured.` : "";
    const guessed = data.estimated_micro_usd_today == null ? "" : `About ${text(data.estimated_micro_usd_today)}, estimated from your price for a request.`;
    node.append(
      meter,
      said(ctx, `${totals.confirmed} counted by the provider, ${totals.reserved_or_unknown} held for work that still runs or did not say.`),
      said(ctx, [guessed, measured].filter(Boolean).join(" ") || "Set a price for a request in Settings to see what that costs."),
      meta(ctx, `${live} of at most ${count(data.limits.max_concurrent_workers, "task")} at work. Counting starts again at midnight UTC.`),
    );
    return node;
  }

  function runLine(ctx, run, name = RUN_KINDS[run.kind] || run.kind) {
    const live = run.ended_at_ms == null;
    const held = live ? `${count(run.reserved_requests, "request")} held` : "requests not known";
    const parts = [
      RUN_STATES[run.state] || (run.exit_code ? `ended with code ${run.exit_code}` : "done"),
      run.used_requests == null ? held : count(run.used_requests, "request"),
      ctx.duration((run.ended_at_ms ?? Date.now()) - run.started_at_ms),
      run.note,
    ];
    return `${name}: ${parts.filter(Boolean).join(", ")}`;
  }

  function runList(ctx, runs, name) {
    const list = ctx.make("ul", "bots-runs");
    for (const run of runs) list.append(ctx.make("li", null, runLine(ctx, run, name?.(run))));
    return list;
  }

  function folded(ctx, keep, title, ...content) {
    const details = ctx.make("details");
    details.dataset.keep = keep;
    details.append(ctx.make("summary", null, title), ...content);
    return details;
  }

  function outcomeFlags(ctx, task) {
    const o = task.outcomes;
    const flags = ctx.make("div", "bots-chips");
    const add = (content, tone) => flags.append(flag(ctx, content, tone));
    add(o.patch_prepared ? "Changes ready" : "No changes yet", o.patch_prepared ? "ok" : null);
    if (o.checks_passed === true) add("Checks passed", "ok");
    else if (o.checks_passed === false) add("Checks failed", "bad");
    else add("Checks did not run");
    if (o.reviewed) add("Reviewed", "ok");
    if (o.approved) add("Approved by you", "ok");
    if (o.pr_url) add(outLink(ctx, o.merged ? "Pull request merged" : "Pull request", o.pr_url), "ok");
    if (o.staged_url || o.preview_url) add(outLink(ctx, "Preview", o.staged_url || o.preview_url), "run");
    if (o.production_url) add(outLink(ctx, "Live page", o.production_url), "ok");
    if (o.cost_micro_usd != null) add(globalThis.RecodeDollars.text(o.cost_micro_usd, "four"));
    return flags;
  }

  function taskDetails(ctx, { task, runs, artifacts, operations }, wrong) {
    const facts = [
      task.branch && `On branch ${task.branch}`,
      task.base_commit && `From commit ${task.base_commit.slice(0, 10)}`,
      task.write_scope.length ? `May change ${task.write_scope.join(", ")}` : "May change any file",
      task.depends_on.length && `Waits for ${count(task.depends_on.length, "other task")}`,
      task.changed_files.length && `Changed ${task.changed_files.join(", ")}`,
    ].filter(Boolean);
    const details = folded(ctx, `task ${task.id}`, `Details, ${count(runs.length, "run")}`, meta(ctx, `${facts.join(". ")}.`));
    if (runs.length) details.append(runList(ctx, runs));
    for (const op of operations) {
      details.append(meta(ctx, `${OPERATIONS[op.kind] || op.kind}: ${OPERATION_STATES[op.state] || op.state}, after ${op.attempts} ${op.attempts === 1 ? "try" : "tries"}`));
    }
    if (artifacts.length) {
      const files = ctx.make("div", "bots-chips");
      files.append(...artifacts.map((file) => fileButton(ctx, file, wrong)));
      details.append(files);
    }
    return details;
  }

  function taskCard(ctx, entry) {
    const { task } = entry;
    const [label, tone] = TASK_STATES[task.state] || [task.state, null];
    const node = card(ctx, task.title, label, tone, tone === "bad" ? "bad" : task.state === "awaiting_approval" ? "wait" : null);
    const together = task.kind === "integration" ? `Puts ${count(task.inputs.length, "task")} together. ` : "";
    const { row, wrong, addAsking } = buttonRow(ctx, `task ${task.id}`);
    node.append(meta(ctx, `${together}Try ${task.attempt} of ${task.max_attempts}, last changed ${ctx.when(task.updated_at_ms)}`));
    if (task.objective) node.append(said(ctx, truncate(task.objective, OBJECTIVE_PREVIEW)));
    node.append(outcomeFlags(ctx, task));
    if (task.failure) node.append(ctx.make("div", "bots-error", task.failure));
    if (task.next_attempt_at_ms && task.state === "queued") node.append(meta(ctx, `Tries again at ${ctx.clock(task.next_attempt_at_ms)}`));
    node.append(taskDetails(ctx, entry, wrong));
    if (CANCELLABLE.has(task.state)) {
      addAsking("Cancel task", "Cancel it?", "quiet", async () => {
        await ctx.api("POST", `/api/bots/${ctx.enc(ctx.botId)}/tasks/${ctx.enc(task.id)}/cancel`, {});
        await ctx.refreshAll();
      });
      node.append(row);
    }
    node.append(wrong);
    return node;
  }

  function releaseCard(ctx, rel) {
    const [label, tone] = RELEASE_STATES[rel.state] || [rel.state, null];
    const commit = (rel.integrated_commit || rel.source_commit || "").slice(0, 8);
    const node = card(ctx, `Version ${commit}${rel.target ? ` for ${rel.target}` : ""}`, label, tone, tone === "bad" ? "bad" : rel.state === "awaiting_promote" ? "wait" : null);
    node.append(meta(ctx, `${DELIVERIES[rel.delivery_mode] || rel.delivery_mode}, last changed ${ctx.when(rel.updated_at_ms)}`));
    if (rel.failure) node.append(ctx.make("div", "bots-error", rel.failure));
    const { row, wrong, add, addAsking } = buttonRow(ctx, `release ${rel.id}`);
    const send = (step, body) => async () => {
      await ctx.api("POST", `/api/bots/${ctx.enc(ctx.botId)}/releases/${ctx.enc(rel.id)}/${step}`, body);
      await ctx.refreshAll();
    };
    if (rel.staged_url) row.append(outLink(ctx, "Open preview", rel.staged_url, "button quiet btn-xs"));
    if (rel.production_url) row.append(outLink(ctx, "Open the live page", rel.production_url, "button quiet btn-xs"));
    if (rel.state === "awaiting_promote") add("Publish", "primary", send("promote", {}));
    if (rel.state === "live" && rel.previous_deployment_id) {
      addAsking("Go back to the version before", "Go back now?", "danger", send("rollback", { reason: "manual rollback from UI" }));
      node.append(meta(ctx, "Going back changes only the published pages, not databases or anything else outside."));
    }
    node.append(row, wrong);
    return node;
  }

  panels.work = {
    live: true,
    load: (ctx) => ctx.api("GET", `/api/bots/${ctx.enc(ctx.botId)}/work`),
    render(ctx, data) {
      const root = document.createDocumentFragment();
      root.append(usageCard(ctx, data));
      if (Array.isArray(data.releases) && data.releases.length) {
        root.append(section(ctx, "Versions"), ...data.releases.map((rel) => releaseCard(ctx, rel)));
      }
      root.append(section(ctx, "Tasks"), ...data.tasks.map((entry) => taskCard(ctx, entry)));
      if (!data.tasks.length) root.append(said(ctx, "No tasks yet. Ask the bot for something in the chat."));
      if (data.lead_runs.length) {
        const planned = ctx.make("div", "bots-item");
        const runs = runList(ctx, data.lead_runs, (run) => ctx.when(run.started_at_ms));
        planned.append(folded(ctx, "planning", `Planning, ${count(data.lead_runs.length, "run")}`, runs));
        root.append(planned);
      }
      return root;
    },
  };

  // ---- Needs you -----------------------------------------------------------------------------

  function evidence(ctx, it, wrong) {
    const parts = [];
    const ev = it.evidence || {};
    if (Array.isArray(ev.files) && ev.files.length) {
      const list = ctx.make("ul");
      for (const file of ev.files) list.append(ctx.make("li", "bots-mono", file));
      parts.push(folded(ctx, `files ${it.id}`, count(ev.files.length, "changed file"), list));
    }
    const looks = ctx.make("div", "bots-actions");
    if (ev.staged_url) looks.append(outLink(ctx, "Open preview", ev.staged_url, "button quiet btn-xs"));
    if (ev.patch_artifact) {
      const see = ctx.button("See the changes", "quiet btn-xs", () => ctx.act(see, () => ctx.showArtifact({ id: ev.patch_artifact }), wrong));
      looks.append(see);
    }
    if (looks.childNodes.length) parts.push(looks);

    const event = it.action?.event;
    if (event && it.action?.kind === "act_on_event") {
      const text = ctx.make("pre", "bots-code", truncate(event.text || JSON.stringify(event, null, 2), 4000));
      parts.push(folded(ctx, `event ${it.id}`, "What happened (written by someone else)", text));
    }
    return parts;
  }

  function answerForm(ctx, it, { row, wrong, add }) {
    const free = [["reply", "Reply", "primary", true]];
    if (it.recommendation) free.push(["approve", "Go with the recommendation", "quiet"]);
    const [name, about, choices] = CHOICES[it.action?.kind] || ["Your answer", "", free];
    const note = textField({ rows: 2, maxLength: 4000 });
    note.dataset.keep = `answer ${it.id}`;
    const send = async (decision, needsText, more = {}) => {
      const text = note.value.trim();
      if (needsText && !text) {
        note.focus();
        throw new Error("Write a few words first.");
      }
      await ctx.api("POST", `/api/bots/inbox/${ctx.enc(it.id)}/answer`, { decision, text, ...more });
      await ctx.refreshAll();
    };
    for (const [decision, label, look, needsText] of choices) add(label, look, () => send(decision, needsText));
    add("Ask again in an hour", "quiet", () => send("snooze", false, { snooze_until_ms: Date.now() + SNOOZE_MS }));
    return [sheetField(name, note, about), row, wrong];
  }

  function askStatus(ctx, it, isOpen) {
    if (it.state === "snoozed") return `Asks again at ${ctx.when(it.snooze_until_ms)}`;
    if (isOpen) return `Asked ${ctx.when(it.created_at_ms)}`;
    return `${ANSWERED[it.state] || it.state} ${ctx.when(it.resolved_at_ms)}${it.response_text ? `: ${it.response_text}` : ""}`;
  }

  function askCard(ctx, { item: it, due }) {
    const isOpen = it.state === "open" || it.state === "snoozed";
    const node = card(ctx, it.title, ASK_KINDS[it.kind] || it.kind, isOpen ? "wait" : null, isOpen && due ? "wait" : it.state === "stale" ? "bad" : null);
    node.classList.toggle("is-muted", !isOpen || !due);
    const buttons = buttonRow(ctx, `ask ${it.id}`);
    if (it.why) node.append(said(ctx, it.why));
    if (it.recommendation) {
      const advice = said(ctx, "");
      advice.append(ctx.make("strong", null, "Recommended: "), document.createTextNode(it.recommendation));
      node.append(advice);
    }
    // Items with an action show their choices as buttons; only free questions list them.
    if (it.alternatives?.length && !it.action?.kind) {
      const list = ctx.make("ul");
      for (const alt of it.alternatives) list.append(ctx.make("li", null, alt));
      node.append(list);
    }
    if (it.after_text && isOpen) node.append(meta(ctx, `If you approve: ${it.after_text}`));
    node.append(...evidence(ctx, it, buttons.wrong), meta(ctx, askStatus(ctx, it, isOpen)));
    node.append(...(isOpen ? answerForm(ctx, it, buttons) : [buttons.wrong]));
    return node;
  }

  panels.inbox = {
    live: true,
    load: (ctx) =>
      ctx.api("GET", `/api/bots/inbox?bot=${ctx.enc(ctx.botId)}${view.inboxAll ? "&all=true" : ""}`),
    render(ctx, data) {
      const root = document.createDocumentFragment();
      const bar = ctx.make("div", "bots-item-top");
      const lead = data.needs_you > 0 ? `${count(data.needs_you, "thing")} need${data.needs_you === 1 ? "s" : ""} you` : "Nothing needs you";
      bar.append(
        ctx.make("div", "bots-item-title", lead),
        ctx.button(view.inboxAll ? "Hide answered" : "Show answered", "quiet btn-xs", () => {
          view.inboxAll = !view.inboxAll;
          void ctx.refresh();
        }),
      );
      root.append(bar);
      if (!data.items.length) root.append(said(ctx, "When the bot needs a decision, an approval or an answer, it shows up here."));
      root.append(...data.items.map((entry) => askCard(ctx, entry)));
      return root;
    },
  };

  // ---- Memory --------------------------------------------------------------------------------

  function sourceText(source) {
    if (source == null || typeof source !== "object") return String(source);
    if (source.event != null) return `message ${source.event}`;
    if (source.artifact) return "a file";
    if (source.task) return "a task";
    if (source.url) return source.url;
    return Object.entries(source)
      .map(([key, value]) => `${key}: ${value}`)
      .join(", ");
  }

  const memoryPath = (ctx, rest = "") => `/api/bots/${ctx.enc(ctx.botId)}/memory${rest}`;

  function memoryCard(ctx, entry) {
    const gone = entry.deleted_at_ms != null || entry.superseded_by != null;
    const [label, tone] = MEMORY_STATUS[entry.status] || [entry.status, null];
    const node = ctx.make("article", `bots-item${entry.disputed ? " tone-bad" : ""}${gone ? " is-muted" : ""}`);
    const chips = ctx.make("div", "bots-chips");
    chips.append(ctx.pill(label, tone), flag(ctx, MEMORY_KINDS[entry.kind] || entry.kind));
    if (entry.scope !== "project") chips.append(flag(ctx, "About the bot"));
    if (entry.disputed) chips.append(flag(ctx, "Doubtful", "bad"));
    if (entry.superseded_by) chips.append(flag(ctx, "Replaced"));
    if (entry.deleted_at_ms) chips.append(flag(ctx, "Deleted"));
    const sources = entry.sources.map(sourceText).join(", ");
    node.append(chips);
    if (!entry.deleted_at_ms) node.append(said(ctx, entry.text));
    node.append(meta(ctx, `${sources ? `From ${sources}. ` : ""}Saved ${ctx.when(entry.created_at_ms)}`));
    if (!gone) node.append(memoryActions(ctx, entry));
    return node;
  }

  function memoryActions(ctx, entry) {
    const wrap = ctx.make("div", "bots-inline");
    const { row, wrong, add, addAsking } = buttonRow(ctx, `memory ${entry.id}`);
    const change = async (body) => {
      await ctx.api("POST", memoryPath(ctx, `/${ctx.enc(entry.id)}`), body);
      await ctx.refresh();
    };
    if (entry.sources.length) add(`Sources (${entry.sources.length})`, "quiet", () => showSources(ctx, entry));
    add("Correct it", "quiet", () => {
      const editor = textField({ rows: 3, value: entry.text });
      const form = panelForm(ctx, `correction ${entry.id}`, [sheetField("What is right", editor)], "Save", async () => {
        const text = editor.value.trim();
        if (!text) throw new Error("The correction cannot be empty.");
        await change({ op: "correct", text });
      });
      form.dataset.holds = "";
      form.querySelector(".sheet-actions").prepend(ctx.button("Cancel", "quiet", () => wrap.replaceChildren(row, wrong)));
      wrap.replaceChildren(form);
      editor.focus();
    });
    add(entry.disputed ? "No longer doubtful" : "Mark as doubtful", "quiet", () => change({ op: "dispute", disputed: !entry.disputed }));
    addAsking("Delete", "Delete it?", "quiet", () => change({ op: "delete" }));
    wrap.append(row, wrong);
    return wrap;
  }

  // Reopen what a memory rests on: the message, task or file it was saved from.
  async function showSources(ctx, entry) {
    const data = await ctx.api("GET", memoryPath(ctx, `/${ctx.enc(entry.id)}/sources`));
    const body = document.createDocumentFragment();
    body.append(ctx.make("p", null, entry.text), ...data.sources.map((source) => sourceCard(ctx, source)));
    openSheet("Why it remembers this", body);
  }

  function sourceCard(ctx, source) {
    const node = ctx.make("div", "bots-item");
    if (source.kind === "event") {
      const who = ACTORS[source.event.actor] || source.event.actor;
      node.append(meta(ctx, `${who}, message ${source.seq}, ${ctx.when(source.event.created_at_ms)}`), said(ctx, source.event.text));
    } else if (source.kind === "task") {
      node.append(meta(ctx, `A task: ${TASK_STATES[source.task.state]?.[0] || source.task.state}`), said(ctx, source.task.title));
    } else if (source.kind === "artifact") {
      const wrong = ctx.wrongLine();
      node.append(meta(ctx, `A file of ${Number(source.artifact.bytes).toLocaleString()} bytes`), fileButton(ctx, source.artifact, wrong), wrong);
    } else {
      node.append(meta(ctx, "No longer there"), ctx.make("code", null, JSON.stringify(source.source)));
    }
    return node;
  }

  function addMemoryForm(ctx) {
    const node = ctx.make("section", "bots-item");
    const text = textField({ rows: 2, maxLength: 4000, placeholder: "Prices are in cents" });
    const kind = choiceField(Object.entries(MEMORY_KINDS));
    text.dataset.keep = `new memory of ${ctx.botId}`;
    kind.dataset.keep = `kind of new memory of ${ctx.botId}`;
    const fields = [sheetField("What it should always keep in mind", text), sheetField("What kind of thing it is", kind)];
    node.append(
      ctx.make("div", "bots-item-title", "Tell it to remember"),
      said(ctx, "Saved as your instruction. Your instructions win over the bot's own notes."),
      panelForm(ctx, "new memory", fields, "Remember", async () => {
        if (!text.value.trim()) throw new Error("Write what it should remember.");
        await ctx.api("POST", memoryPath(ctx), { kind: kind.value, text: text.value.trim() });
        text.value = "";
        await ctx.refreshAll();
      }),
    );
    return node;
  }

  async function showExport(ctx) {
    const json = JSON.stringify(await ctx.api("GET", memoryPath(ctx, "/export")), null, 2);
    const actions = ctx.make("div", "bots-actions");
    const download = ctx.button("Download", "quiet btn-xs", () => {
      const url = URL.createObjectURL(new Blob([json], { type: "application/json" }));
      const link = Object.assign(ctx.make("a"), { href: url, download: "bot-memory.json" });
      document.body.append(link);
      link.click();
      link.remove();
      setTimeout(() => URL.revokeObjectURL(url), CONFIRM_RESET_MS);
    });
    actions.append(copyButton("Copy", json), download);
    const body = document.createDocumentFragment();
    body.append(actions, ctx.make("pre", "bots-code", json));
    openSheet(`Memory of ${ctx.bot?.name || "this bot"}`, body, { wide: true });
  }

  panels.memory = {
    live: true,
    load: (ctx) => ctx.api("GET", memoryPath(ctx)),
    render(ctx, data) {
      const root = document.createDocumentFragment();
      const current = data.entries.filter((e) => e.deleted_at_ms == null && e.superseded_by == null);
      const past = data.entries.filter((e) => e.deleted_at_ms != null || e.superseded_by != null);
      const bar = ctx.make("div", "bots-item-top");
      const { row, wrong, add } = buttonRow(ctx, "export");
      add("Export", "quiet", () => showExport(ctx));
      bar.append(ctx.make("div", "bots-item-title", current.length ? `${count(current.length, "thing")} remembered` : "Nothing remembered yet"), row);
      root.append(bar, wrong, addMemoryForm(ctx), ...current.map((entry) => memoryCard(ctx, entry)));
      if (past.length) root.append(folded(ctx, "past memory", `Replaced and deleted (${past.length})`, ...past.map((entry) => memoryCard(ctx, entry))));
      return root;
    },
  };
})();

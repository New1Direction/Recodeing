"use strict";
// Bots Settings panel: profile, permissions, limits, model, schedules, triggers and lifecycle.
// Registers into RecodeBotsPanels (see bots-panels.js for the panel contract).
(() => {
  const RULES = [
    ["allow", "Without asking"],
    ["ask", "Ask me first"],
    ["deny", "Never"],
  ];
  const POLICY_ROWS = [
    ["prepare", "Start new work"],
    ["publish_pr", "Open pull requests"],
    ["act_on_events", "Act on outside events (GitHub, Linear, Slack)"],
  ];
  // [field, label, unit]: "min" fields are stored in milliseconds.
  const LIMIT_ROWS = [
    ["max_concurrent_workers", "Workers at once", null],
    ["max_open_tasks", "Open tasks", null],
    ["max_requests_per_day", "Requests per day", null],
    ["max_requests_per_task", "Requests per task", null],
    ["max_requests_per_lead_run", "Requests per planning run", null],
    ["max_attempts", "Attempts per task", null],
    ["max_task_runtime_ms", "Task time limit (min)", "min"],
    ["max_verify_runtime_ms", "Check time limit (min)", "min"],
  ];
  const MS_PER_MIN = 60_000;
  const MICRO = 1_000_000;
  const CONFIRM_RESET_MS = 4000;
  const DEFAULT_POLL_MIN = 5;
  const CHAT_POLL_MIN = 1;
  // [kind, label in the form]. Plain words: what wakes the bot.
  const TRIGGER_KINDS = [
    ["github_issues", "New labelled GitHub issues"],
    ["github_pr_followup", "Follow up on its pull requests"],
    ["linear_issues", "Linear issues assigned to someone or labelled"],
    ["slack_mentions", "Slack messages that mention it"],
    ["github_webhook", "GitHub webhook (signed, needs a tunnel)"],
  ];
  const SPEC_HINT = "every 30m · every 2h · daily 09:00 · weekdays 09:00 · weekly mon 09:00";

  const panels = (globalThis.RecodeBotsPanels = globalThis.RecodeBotsPanels || {});

  function field(ctx, label, control, hint) {
    const wrap = ctx.make("label", "bots-field");
    wrap.append(ctx.make("span", null, label), control);
    if (hint) wrap.append(ctx.make("small", null, hint));
    return wrap;
  }

  function input(ctx, value, attrs) {
    const node = ctx.make(attrs?.rows ? "textarea" : "input");
    for (const [key, val] of Object.entries(attrs || {})) {
      if (key === "mono") node.classList.add("bots-mono");
      else node[key] = val;
    }
    node.value = value ?? "";
    return node;
  }

  function select(ctx, options, value) {
    const node = ctx.make("select");
    for (const [val, label] of options) {
      const option = ctx.make("option", null, label);
      option.value = val;
      node.append(option);
    }
    node.value = value;
    return node;
  }

  function card(ctx, title, hint) {
    const node = ctx.make("section", "bots-item");
    node.append(ctx.make("div", "bots-item-title", title));
    if (hint) node.append(ctx.make("div", "bots-item-meta", hint));
    return node;
  }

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

  const botPath = (ctx, rest = "") => `/api/bots/${ctx.enc(ctx.botId)}${rest}`;

  // ---- Lifecycle -----------------------------------------------------------------------------

  function lifecycle(ctx, bot) {
    const box = card(
      ctx,
      "Status",
      bot.state === "archived"
        ? "Archived. Its history stays; nothing runs."
        : "Pausing keeps running workers going but starts nothing new. Archiving cancels open tasks for good.",
    );
    if (bot.state === "archived") return box;
    const error = ctx.make("div", "bots-error");
    const actions = ctx.make("div", "bots-actions");
    const setState = (state, control) =>
      ctx.act(
        control,
        async () => {
          await ctx.api("POST", botPath(ctx), { state });
          await ctx.refreshAll();
        },
        error,
      );
    const toggle = ctx.button(bot.state === "active" ? "Pause" : "Resume", "quiet");
    toggle.addEventListener("click", () => setState(bot.state === "active" ? "paused" : "active", toggle));
    actions.append(
      toggle,
      confirmButton(ctx, "Archive", "Archive for good?", "bots-danger", (btn) => setState("archived", btn)),
    );
    box.append(actions, error);
    return box;
  }

  // ---- Profile, rules, limits and model ------------------------------------------------------

  function profileForm(ctx, bot) {
    const form = ctx.make("form", "bots-item bots-form");
    const f = {
      name: input(ctx, bot.name, { maxLength: 80, required: true }),
      responsibility: input(ctx, bot.responsibility, { rows: 3, required: true }),
      instructions: input(ctx, bot.instructions, { rows: 3 }),
      success: input(ctx, bot.success_criteria, { rows: 2 }),
      verify: input(ctx, bot.verify_command, { mono: true, placeholder: "cargo test" }),
      repos: input(ctx, bot.repos.join(", "), { placeholder: "owner/name" }),
      provider: input(ctx, bot.model.provider, { placeholder: "claude-agent" }),
      model: input(ctx, bot.model.model, { placeholder: "opus" }),
      price: input(
        ctx,
        bot.limits.estimated_micro_usd_per_request == null ? "" : bot.limits.estimated_micro_usd_per_request / MICRO,
        { type: "number", min: "0", step: "0.0001", placeholder: "unknown" },
      ),
    };
    const policy = Object.fromEntries(POLICY_ROWS.map(([key]) => [key, select(ctx, RULES, bot.policy[key])]));
    const limits = Object.fromEntries(
      LIMIT_ROWS.map(([key, , unit]) => {
        const raw = bot.limits[key];
        const value = unit === "min" ? Math.round(raw / MS_PER_MIN) : raw;
        return [key, input(ctx, value, { type: "number", min: "1", step: "1", required: true })];
      }),
    );
    const repoRow = ctx.make("div", "bots-row");
    repoRow.append(
      field(ctx, "GitHub repository", f.repos, "Pull requests go here."),
      field(ctx, "Check command", f.verify, "Runs sandboxed after each change."),
    );
    const modelRow = ctx.make("div", "bots-row");
    modelRow.append(field(ctx, "Provider", f.provider), field(ctx, "Model", f.model));
    const rules = ctx.make("div", "bots-row");
    for (const [key, label] of POLICY_ROWS) rules.append(field(ctx, label, policy[key]));
    rules.append(field(ctx, "Merge pull requests", ctx.make("div", "bots-item-meta", "Never. You merge.")));
    const limitGrid = ctx.make("div", "bots-row");
    for (const [key, label] of LIMIT_ROWS) limitGrid.append(field(ctx, label, limits[key]));
    limitGrid.append(field(ctx, "Price per request ($)", f.price, "Used only to estimate cost."));
    const error = ctx.make("div", "bots-error");
    const ok = ctx.make("div", "bots-ok");
    const save = ctx.make("button", "button primary", "Save changes");
    save.type = "submit";
    form.append(
      ctx.make("div", "bots-item-title", "Profile"),
      field(ctx, "Name", f.name),
      field(ctx, "What it looks after", f.responsibility),
      field(ctx, "Instructions", f.instructions),
      field(ctx, "Done means", f.success),
      repoRow,
      modelRow,
      ctx.make("div", "bots-item-title", "Permissions"),
      rules,
      ctx.make("div", "bots-item-title", "Limits"),
      limitGrid,
      error,
      ok,
      save,
    );
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      ok.textContent = "";
      const price = f.price.value.trim();
      const change = {
        name: f.name.value.trim(),
        responsibility: f.responsibility.value.trim(),
        instructions: f.instructions.value.trim(),
        success_criteria: f.success.value.trim(),
        verify_command: f.verify.value.trim(),
        repos: f.repos.value
          .split(",")
          .map((repo) => repo.trim())
          .filter(Boolean),
        model: { ...bot.model, provider: f.provider.value.trim() || null, model: f.model.value.trim() || null },
        policy: {
          ...bot.policy,
          ...Object.fromEntries(POLICY_ROWS.map(([key]) => [key, policy[key].value])),
        },
        limits: {
          ...bot.limits,
          ...Object.fromEntries(
            LIMIT_ROWS.map(([key, , unit]) => {
              const value = Number(limits[key].value);
              return [key, unit === "min" ? value * MS_PER_MIN : value];
            }),
          ),
          estimated_micro_usd_per_request: price === "" ? null : Math.round(Number(price) * MICRO),
        },
      };
      const saved = await ctx.act(save, () => ctx.api("POST", botPath(ctx), change), error);
      if (saved) {
        ok.textContent = "Saved.";
        await ctx.refreshOthers();
      }
    });
    return form;
  }

  // ---- Cloud, Delivery & Push ----------------------------------------------------------------

  function cloudForm(ctx, bot) {
    const c = bot.cloud || {};
    const orbd = c.orbd || {};
    const del = c.delivery || {};
    const ntf = c.notify || {};
    const form = ctx.make("form", "bots-item bots-form");
    const backend = select(
      ctx,
      [
        ["local", "Local jail (existing CLIs/subscriptions)"],
        ["orbd", "orbd Docker (hard USD cap + preview links)"],
      ],
      c.backend || "local",
    );
    const mode = select(
      ctx,
      [
        ["pr_only", "Pull requests only"],
        ["staged_promote", "No PR: Staged preview → 1-tap Promote"],
        ["auto_deploy", "No PR: Auto-deploy + live health rollback"],
      ],
      del.mode || "pr_only",
    );
    const adapter = select(
      ctx,
      [
        ["none", "None"],
        ["vercel", "Vercel (--prod --skip-domain → promote)"],
        ["command", "Custom deploy commands"],
      ],
      del.adapter || "none",
    );
    const notifyFmt = select(
      ctx,
      [
        ["ntfy", "ntfy (phone push)"],
        ["discord", "Discord webhook"],
        ["slack", "Slack webhook"],
        ["generic_json", "Generic JSON webhook"],
      ],
      ntf.format || "ntfy",
    );
    const f = {
      orbdHome: input(ctx, orbd.home, { mono: true, placeholder: "~/.orbd" }),
      orbdTaskUsd: input(
        ctx,
        orbd.max_micro_usd_per_task == null ? "" : orbd.max_micro_usd_per_task / MICRO,
        { type: "number", min: "0.05", step: "0.25", placeholder: "2.00" },
      ),
      orbdDayUsd: input(
        ctx,
        orbd.max_micro_usd_per_day == null ? "" : orbd.max_micro_usd_per_day / MICRO,
        { type: "number", min: "0.10", step: "1.00", placeholder: "10.00" },
      ),
      egress: input(ctx, (orbd.allow_egress || []).join(", "), {
        mono: true,
        placeholder: "registry.npmjs.org",
      }),
      portalService: input(ctx, orbd.portal_service, { mono: true, placeholder: "web" }),
      portalBase: input(ctx, orbd.portal_base_url, {
        mono: true,
        placeholder: "https://box.tail.ts.net:7900",
      }),
      vercelProject: input(ctx, del.vercel_project, { mono: true, placeholder: "my-app" }),
      tokenEnv: input(ctx, del.token_env, { mono: true, placeholder: "VERCEL_TOKEN" }),
      prodUrl: input(ctx, del.production_url, { mono: true, placeholder: "https://myapp.com" }),
      healthPath: input(ctx, del.health_path, { mono: true, placeholder: "/api/health" }),
      protectedGlobs: input(ctx, (del.protected_globs || []).join(", "), {
        mono: true,
        placeholder: "migrations/**, solana/**, auth/**, payments/**",
      }),
      autoRollback: select(ctx, [["true", "Auto-rollback on failed health"], ["false", "Manual rollback"]], String(del.auto_rollback !== false)),
      notifyUrlEnv: input(ctx, ntf.url_env, { mono: true, placeholder: "RECODE_NOTIFY_URL" }),
      dashboardUrl: input(ctx, ntf.dashboard_url, { mono: true, placeholder: "https://box.tail.ts.net" }),
    };
    const row1 = ctx.make("div", "bots-row");
    row1.append(field(ctx, "Worker backend", backend), field(ctx, "orbd home", f.orbdHome));
    const row2 = ctx.make("div", "bots-row");
    row2.append(
      field(ctx, "orbd task cap ($)", f.orbdTaskUsd),
      field(ctx, "orbd daily cap ($)", f.orbdDayUsd),
      field(ctx, "orbd egress hosts", f.egress),
    );
    const row3 = ctx.make("div", "bots-row");
    row3.append(
      field(ctx, "Preview link service", f.portalService),
      field(ctx, "Preview link base URL", f.portalBase),
    );
    const row4 = ctx.make("div", "bots-row");
    row4.append(
      field(ctx, "Delivery mode", mode),
      field(ctx, "Deploy adapter", adapter),
      field(ctx, "Rollback policy", f.autoRollback),
    );
    const row5 = ctx.make("div", "bots-row");
    row5.append(
      field(ctx, "Vercel project", f.vercelProject),
      field(ctx, "Deploy token env var", f.tokenEnv, "Env var name only; never paste a secret."),
    );
    const row6 = ctx.make("div", "bots-row");
    row6.append(
      field(ctx, "Production URL", f.prodUrl),
      field(ctx, "Health path", f.healthPath),
    );
    const row7 = ctx.make("div", "bots-row");
    row7.append(
      field(ctx, "Push alert format", notifyFmt),
      field(ctx, "Push URL env var", f.notifyUrlEnv, "e.g. RECODE_NOTIFY_URL"),
      field(ctx, "Dashboard link", f.dashboardUrl),
    );
    const error = ctx.make("div", "bots-error");
    const ok = ctx.make("div", "bots-ok");
    const save = ctx.make("button", "button primary", "Save cloud & delivery");
    save.type = "submit";
    form.append(
      ctx.make("div", "bots-item-title", "Cloud execution, no-PR delivery & phone alerts"),
      row1,
      row2,
      row3,
      row4,
      row5,
      row6,
      field(
        ctx,
        "Protected path globs (always force PR-only)",
        f.protectedGlobs,
        "Comma-separated globs; edits matching any glob never auto-deploy.",
      ),
      row7,
      error,
      ok,
      save,
    );
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      ok.textContent = "";
      const splitList = (v) => v.split(",").map((s) => s.trim()).filter(Boolean);
      const optStr = (v) => v.trim() || null;
      const optMicro = (v) => (v.trim() === "" ? null : Math.round(Number(v) * MICRO));
      const cloud = {
        backend: backend.value,
        orbd: {
          ...orbd,
          home: optStr(f.orbdHome.value),
          max_micro_usd_per_task: optMicro(f.orbdTaskUsd.value),
          max_micro_usd_per_day: optMicro(f.orbdDayUsd.value),
          allow_egress: splitList(f.egress.value),
          portal_service: optStr(f.portalService.value),
          portal_base_url: optStr(f.portalBase.value),
        },
        delivery: {
          ...del,
          mode: mode.value,
          adapter: adapter.value,
          vercel_project: optStr(f.vercelProject.value),
          token_env: optStr(f.tokenEnv.value),
          production_url: optStr(f.prodUrl.value),
          health_path: optStr(f.healthPath.value),
          auto_rollback: f.autoRollback.value === "true",
          protected_globs: splitList(f.protectedGlobs.value),
        },
        notify: {
          ...ntf,
          format: notifyFmt.value,
          url_env: optStr(f.notifyUrlEnv.value),
          dashboard_url: optStr(f.dashboardUrl.value),
        },
      };
      const saved = await ctx.act(save, () => ctx.api("POST", botPath(ctx), { cloud }), error);
      if (saved) {
        ok.textContent = "Saved cloud settings.";
        await ctx.refreshOthers();
      }
    });
    return form;
  }

  // ---- Schedules -----------------------------------------------------------------------------

  function toggleRow(ctx, path, paused, error) {
    const actions = ctx.make("div", "bots-actions");
    const send = (op, control) =>
      ctx.act(
        control,
        async () => {
          await ctx.api("POST", path, { op });
          await ctx.refresh();
        },
        error,
      );
    const toggle = ctx.button(paused ? "Resume" : "Pause", "quiet");
    toggle.addEventListener("click", () => send(paused ? "resume" : "pause", toggle));
    actions.append(toggle, confirmButton(ctx, "Delete", "Delete it?", "quiet", (btn) => send("delete", btn)));
    return actions;
  }

  function scheduleItem(ctx, sched) {
    const node = ctx.make("div", `bots-item${sched.paused ? " is-muted" : ""}`);
    const head = ctx.make("div", "bots-item-top");
    head.append(
      ctx.make("div", "bots-item-title", sched.label),
      ctx.pill(sched.paused ? "Paused" : `Next ${ctx.when(sched.next_at_ms)}`, sched.paused ? null : "run"),
    );
    const catchUp = sched.catch_up === "run_once" ? "missed runs: run once" : "missed runs: skip";
    const last = sched.last_run_at_ms ? ` · last ${ctx.when(sched.last_run_at_ms)}` : "";
    const status = sched.last_status ? ` (${sched.last_status})` : "";
    const error = ctx.make("div", "bots-error");
    node.append(
      head,
      ctx.make("div", "bots-item-meta", `${sched.spec} · ${sched.timezone} · ${catchUp}${last}${status}`),
      ctx.make("div", "bots-item-text", sched.prompt),
      toggleRow(ctx, botPath(ctx, `/schedules/${ctx.enc(sched.id)}`), sched.paused, error),
      error,
    );
    return node;
  }

  function scheduleForm(ctx) {
    const form = ctx.make("form", "bots-form");
    const zone = Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
    const f = {
      label: input(ctx, "", { required: true, maxLength: 80, placeholder: "Morning check" }),
      spec: input(ctx, "", { required: true, placeholder: "weekdays 09:00", mono: true }),
      timezone: input(ctx, zone, { required: true }),
      catchUp: select(ctx, [["skip", "Skip missed runs"], ["run_once", "Run once when back"]], "skip"),
      prompt: input(ctx, "", { rows: 2, required: true, placeholder: "Check CI on main and fix what broke." }),
    };
    const row = ctx.make("div", "bots-row");
    row.append(field(ctx, "When", f.spec, SPEC_HINT), field(ctx, "Time zone", f.timezone));
    const error = ctx.make("div", "bots-error");
    const add = ctx.make("button", "button quiet", "Add schedule");
    add.type = "submit";
    form.append(field(ctx, "Name", f.label), row, field(ctx, "If Recodeing was closed", f.catchUp), field(ctx, "Message to the bot", f.prompt), error, add);
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      const created = await ctx.act(
        add,
        () =>
          ctx.api("POST", botPath(ctx, "/schedules"), {
            label: f.label.value.trim(),
            spec: f.spec.value.trim(),
            timezone: f.timezone.value.trim(),
            catch_up: f.catchUp.value,
            prompt: f.prompt.value.trim(),
          }),
        error,
      );
      if (created) await ctx.refresh();
    });
    return form;
  }

  // ---- Triggers ------------------------------------------------------------------------------

  function triggerTitle(trig) {
    const cfg = trig.config || {};
    switch (trig.kind) {
      case "github_issues":
        return `Issues labelled "${cfg.label}" in ${cfg.repo}`;
      case "github_pr_followup":
        return `Follow up on its pull requests in ${cfg.repo}`;
      case "linear_issues": {
        const who = cfg.assignee ? `assigned to ${cfg.assignee === "me" ? "the key's owner" : cfg.assignee}` : "";
        const tag = cfg.label ? `labelled "${cfg.label}"` : "";
        return `Linear issues ${[who, tag].filter(Boolean).join(" and ")}`;
      }
      case "slack_mentions":
        return `Slack messages that mention it in ${cfg.channel}`;
      default:
        return "GitHub webhook";
    }
  }

  function triggerMeta(trig) {
    const cfg = trig.config || {};
    switch (trig.kind) {
      case "github_pr_followup":
        return "Failing checks and new review comments on open pull requests it opened. Fixes go on the same branch; nothing is merged.";
      case "linear_issues":
        return `Key in ${cfg.secret_env}${cfg.comment_on_pr ? " · comments on the issue when a pull request opens" : ""}`;
      case "slack_mentions":
        return `Bot token in ${cfg.secret_env} · answers in the message's thread`;
      default:
        return null;
    }
  }

  function triggerItem(ctx, trig) {
    const node = ctx.make("div", `bots-item${trig.paused ? " is-muted" : ""}`);
    const cfg = trig.config || {};
    const head = ctx.make("div", "bots-item-top");
    head.append(ctx.make("div", "bots-item-title", triggerTitle(trig)), ctx.pill(trig.paused ? "Paused" : "On", trig.paused ? null : "ok"));
    node.append(head);
    const cooldown = trig.cooldown_ms ? ` · at most one every ${Math.round(trig.cooldown_ms / MS_PER_MIN)} min` : "";
    if (trig.kind === "github_webhook") {
      const url = `${location.origin}/api/bots/webhook/${trig.id}`;
      const events = (cfg.events || []).join(", ") || "issues";
      node.append(
        ctx.make("div", "bots-item-meta", `Signed with the secret in ${cfg.secret_env} · events: ${events}${cooldown}`),
        ctx.make("pre", "bots-code", url),
        ctx.make("div", "bots-item-meta", "GitHub can reach this address only through a tunnel to this computer."),
      );
    } else {
      const meta = triggerMeta(trig);
      if (meta) node.append(ctx.make("div", "bots-item-meta", meta));
      const polled = trig.last_polled_at_ms ? ` · checked ${ctx.when(trig.last_polled_at_ms)}` : "";
      node.append(
        ctx.make("div", "bots-item-meta", `Checks every ${Math.round(trig.poll_every_ms / MS_PER_MIN)} min${cooldown}${polled}`),
      );
    }
    if (trig.last_status) node.append(ctx.make("div", "bots-item-meta", `Last: ${trig.last_status}`));
    const error = ctx.make("div", "bots-error");
    node.append(toggleRow(ctx, botPath(ctx, `/triggers/${ctx.enc(trig.id)}`), trig.paused, error), error);
    return node;
  }

  function triggerForm(ctx, bot) {
    const form = ctx.make("form", "bots-form");
    const kind = select(ctx, TRIGGER_KINDS, "github_issues");
    const repo = input(ctx, bot.repos[0] || "", { placeholder: "owner/name" });
    const label = input(ctx, "bot", { placeholder: "bot" });
    const every = input(ctx, DEFAULT_POLL_MIN, { type: "number", min: "1", step: "1" });
    const cooldown = input(ctx, 0, { type: "number", min: "0", step: "1" });
    const secret = input(ctx, "", { placeholder: "RECODE_BOTS_WEBHOOK_SECRET", mono: true });
    const events = input(ctx, "issues", { placeholder: "issues, issue_comment" });
    const linearKey = input(ctx, "LINEAR_API_KEY", { placeholder: "LINEAR_API_KEY", mono: true });
    const assignee = input(ctx, "me", { placeholder: "me or name@example.com" });
    const linearLabel = input(ctx, "", { placeholder: "bot" });
    const comment = select(
      ctx,
      [
        ["yes", "Comment with the pull request link"],
        ["no", "Don't comment"],
      ],
      "yes",
    );
    const slackToken = input(ctx, "SLACK_BOT_TOKEN", { placeholder: "SLACK_BOT_TOKEN", mono: true });
    const channel = input(ctx, "", { placeholder: "C0123ABCD", mono: true });
    const NAME_HINT = "The name of an environment variable, never the secret.";
    const issuesRow = ctx.make("div", "bots-row");
    issuesRow.append(field(ctx, "Repository", repo), field(ctx, "Label", label));
    const hookRow = ctx.make("div", "bots-row");
    hookRow.append(field(ctx, "Secret variable", secret, NAME_HINT), field(ctx, "Events", events));
    const followNote = ctx.make(
      "div",
      "bots-item-meta",
      bot.repos[0]
        ? `Reads the pull requests this bot opened in ${bot.repos[0]}: failing checks and new review comments. Fixes are pushed to the same pull request under the publishing rule above. Nothing is merged.`
        : "Set the bot's GitHub repository first.",
    );
    const linearRow = ctx.make("div", "bots-row");
    linearRow.append(
      field(ctx, "API key variable", linearKey, NAME_HINT),
      field(ctx, "Assigned to", assignee, "me (the key's owner), an email address, or empty."),
      field(ctx, "Label", linearLabel, "Optional. With both, an issue needs both."),
    );
    const linearOpts = field(ctx, "When a pull request opens", comment);
    const slackRow = ctx.make("div", "bots-row");
    slackRow.append(
      field(ctx, "Bot token variable", slackToken, NAME_HINT),
      field(ctx, "Channel ID", channel, "From the channel's details in Slack. The app must be in the channel."),
    );
    const everyField = field(ctx, "Check every (min)", every);
    let lastKind = kind.value;
    const sync = () => {
      const k = kind.value;
      issuesRow.hidden = k !== "github_issues";
      hookRow.hidden = k !== "github_webhook";
      followNote.hidden = k !== "github_pr_followup";
      linearRow.hidden = k !== "linear_issues";
      linearOpts.hidden = k !== "linear_issues";
      slackRow.hidden = k !== "slack_mentions";
      everyField.hidden = k === "github_webhook";
      // Chat is read every minute by default; the others every five.
      if (k !== lastKind && (k === "slack_mentions" || lastKind === "slack_mentions")) {
        every.value = k === "slack_mentions" ? CHAT_POLL_MIN : DEFAULT_POLL_MIN;
      }
      lastKind = k;
    };
    kind.addEventListener("change", sync);
    sync();
    const error = ctx.make("div", "bots-error");
    const add = ctx.make("button", "button quiet", "Add trigger");
    add.type = "submit";
    form.append(
      field(ctx, "What wakes it", kind),
      issuesRow,
      hookRow,
      followNote,
      linearRow,
      linearOpts,
      slackRow,
      everyField,
      field(ctx, "Cooldown (min)", cooldown, "Most events the bot gets per period."),
      error,
      add,
    );
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      const cooldownMs = Number(cooldown.value || 0) * MS_PER_MIN;
      const pollMs = Number(every.value || DEFAULT_POLL_MIN) * MS_PER_MIN;
      const bodies = {
        github_issues: () => ({
          kind: "github_issues",
          repo: repo.value.trim(),
          label: label.value.trim(),
          poll_every_ms: pollMs,
          cooldown_ms: cooldownMs,
        }),
        github_webhook: () => ({
          kind: "github_webhook",
          secret_env: secret.value.trim(),
          events: events.value
            .split(",")
            .map((e) => e.trim())
            .filter(Boolean),
          cooldown_ms: cooldownMs,
        }),
        github_pr_followup: () => ({ kind: "github_pr_followup", poll_every_ms: pollMs, cooldown_ms: cooldownMs }),
        linear_issues: () => ({
          kind: "linear_issues",
          secret_env: linearKey.value.trim(),
          assignee: assignee.value.trim() || null,
          label: linearLabel.value.trim() || null,
          comment_on_pr: comment.value === "yes",
          poll_every_ms: pollMs,
          cooldown_ms: cooldownMs,
        }),
        slack_mentions: () => ({
          kind: "slack_mentions",
          secret_env: slackToken.value.trim(),
          channel: channel.value.trim(),
          poll_every_ms: pollMs,
          cooldown_ms: cooldownMs,
        }),
      };
      const body = bodies[kind.value]();
      const created = await ctx.act(add, () => ctx.api("POST", botPath(ctx, "/triggers"), body), error);
      if (created) await ctx.refresh();
    });
    return form;
  }

  // The new-bot form, shown in a sheet by bots.js. `onCreated(bot)` runs after a save.
  panels.createForm = (ctx, onCreated) => {
    const form = ctx.make("form", "bots-form");
    const f = {
      name: input(ctx, "", { required: true, maxLength: 80, placeholder: "Release keeper" }),
      responsibility: input(ctx, "", {
        required: true,
        rows: 3,
        placeholder: "Keep CI green on main and fix flaky tests.",
      }),
      repo: input(ctx, "", { placeholder: "owner/name" }),
      verify: input(ctx, "", { placeholder: "cargo test", mono: true }),
      instructions: input(ctx, "", { rows: 3, placeholder: "Small patches. Never touch the release scripts." }),
      success: input(ctx, "", { rows: 2, placeholder: "CI passes and the pull request is ready to merge." }),
    };
    const error = ctx.make("div", "bots-error");
    const submit = ctx.make("button", "button primary", "Create bot");
    submit.type = "submit";
    const row = ctx.make("div", "bots-row");
    row.append(
      field(ctx, "GitHub repository", f.repo, "Where pull requests go. Empty keeps work local."),
      field(ctx, "Check command", f.verify, "Runs in the sandbox after each change."),
    );
    form.append(
      field(ctx, "Name", f.name),
      field(ctx, "What it looks after", f.responsibility, "The bot rereads this every time it plans."),
      row,
      field(ctx, "Instructions", f.instructions),
      field(ctx, "Done means", f.success),
      error,
      submit,
    );
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      const bot = await ctx.act(
        submit,
        () =>
          ctx.api("POST", "/api/bots", {
            name: f.name.value.trim(),
            responsibility: f.responsibility.value.trim(),
            repos: f.repo.value
              .split(",")
              .map((repo) => repo.trim())
              .filter(Boolean),
            verify_command: f.verify.value.trim(),
            instructions: f.instructions.value.trim(),
            success_criteria: f.success.value.trim(),
          }),
        error,
      );
      if (bot) await onCreated(bot);
    });
    return form;
  };

  panels.settings = {
    live: false,
    async load(ctx) {
      const [bot, automation] = await Promise.all([
        ctx.api("GET", botPath(ctx)),
        ctx.api("GET", botPath(ctx, "/automation")),
      ]);
      return { bot, automation };
    },
    render(ctx, data) {
      const { bot, automation } = data;
      const root = document.createDocumentFragment();
      root.append(lifecycle(ctx, bot));
      if (bot.state !== "archived") root.append(profileForm(ctx, bot), cloudForm(ctx, bot));
      const schedules = card(ctx, "Schedules", "Wake the bot at set times. Times follow the zone you pick.");
      for (const sched of automation.schedules) schedules.append(scheduleItem(ctx, sched));
      if (bot.state !== "archived") schedules.append(scheduleForm(ctx));
      const triggers = card(
        ctx,
        "Outside events",
        "Wake the bot from GitHub, Linear or Slack. Each is checked on a timer, not instantly. Events from the bot itself are ignored, and their text reaches the bot as untrusted data.",
      );
      for (const trig of automation.triggers) triggers.append(triggerItem(ctx, trig));
      if (bot.state !== "archived") triggers.append(triggerForm(ctx, bot));
      const where = card(ctx, "Where it works");
      where.append(
        ctx.make(
          "div",
          "bots-item-meta",
          `${bot.project_path} · branches from ${bot.base_branch} · each task in its own worktree · id ${bot.id}`,
        ),
      );
      root.append(schedules, triggers, where);
      return root;
    },
  };
})();

"use strict";
// Bots settings: what a bot looks after, what it may do and spend, how its changes go out, and what wakes it. Also the
// sheet for a new bot. Registers into RecodeBotsPanels (see bots-panels.js for the panel contract).
(() => {
  const RULES = [
    ["allow", "Without asking"],
    ["ask", "Ask me first"],
    ["deny", "Never"],
  ];
  const POLICY_ROWS = [
    ["prepare", "Start new work"],
    ["publish_pr", "Open pull requests"],
    ["act_on_events", "Act on events from GitHub, Linear and Slack"],
  ];
  // [field, name, unit]: "min" fields are stored in milliseconds.
  const LIMIT_ROWS = [
    ["max_concurrent_workers", "Tasks at the same time"],
    ["max_open_tasks", "Open tasks"],
    ["max_requests_per_day", "Model requests in a day"],
    ["max_requests_per_task", "Model requests for a task"],
    ["max_requests_per_lead_run", "Model requests to plan once"],
    ["max_attempts", "Tries for a task"],
    ["max_task_runtime_ms", "Minutes for a task", "min"],
    ["max_verify_runtime_ms", "Minutes for the checks", "min"],
  ];
  const MS_PER_MIN = 60_000;
  const MICRO = 1_000_000;
  const DEFAULT_POLL_MIN = 5;
  const CHAT_POLL_MIN = 1;
  // [kind, name]: what wakes the bot.
  const TRIGGER_KINDS = [
    ["github_issues", "New GitHub issues with a label"],
    ["github_pr_followup", "What happens on its pull requests"],
    ["linear_issues", "Linear issues with a label or given to someone"],
    ["slack_mentions", "Slack messages that mention it"],
    ["github_webhook", "A GitHub webhook"],
  ];
  const VARIABLE = "The name of an environment variable, never the secret itself.";

  const panels = (globalThis.RecodeBotsPanels = globalThis.RecodeBotsPanels || {});

  const botPath = (ctx, rest = "") => `/api/bots/${ctx.enc(ctx.botId)}${rest}`;
  const listOf = (text) => text.split(",").map((one) => one.trim()).filter(Boolean);
  const minutes = (ms) => `${Math.round(ms / MS_PER_MIN)} min`;
  const field = (value, more) => textField({ value: value ?? "", ...more });
  const dollars = (micro, more) => textField({ type: "number", value: micro == null ? "" : String(micro / MICRO), ...more });

  function pair(ctx, ...fields) {
    const row = ctx.make("div", "bots-row");
    row.append(...fields);
    return row;
  }

  /** A group of settings: its name, a sentence about it, and its fields or what is in it. */
  function group(ctx, title, about, ...content) {
    const node = ctx.make("section", "orch-config-card");
    node.append(ctx.make("h3", null, title), ctx.make("p", "orch-config-sub", about), ...content);
    return node;
  }

  /** Groups of settings with one button, which says when they were saved. `change` gives what is sent. */
  function savingForm(ctx, groups, action, change) {
    const saved = ctx.make("span", "bots-ok");
    saved.setAttribute("role", "status");
    const form = panels.panelForm(ctx, action, groups, action, async () => {
      saved.textContent = "";
      await ctx.api("POST", botPath(ctx), change());
      saved.textContent = "Saved.";
      await ctx.refreshOthers();
    });
    form.addEventListener("input", () => {
      saved.textContent = "";
    });
    form.querySelector(".sheet-actions").append(saved);
    return form;
  }

  // ---- Pause, resume, archive ----------------------------------------------------------------

  // It is drawn alone, so that what was written in the other settings stays.
  function statusGroup(ctx, bot) {
    const node = ctx.make("section", "orch-config-card");
    const draw = (state) => {
      const about =
        state === "archived"
          ? "Archived. Its history stays, and nothing runs."
          : `${state === "active" ? "Active." : "Paused."} Pausing lets running tasks finish and starts nothing new. Archiving cancels its open tasks for good, and it cannot be woken again.`;
      const { row, wrong, add, addAsking } = panels.buttonRow(ctx, "status");
      const next = state === "active" ? "paused" : "active";
      if (state !== "archived") {
        add(next === "paused" ? "Pause" : "Resume", "quiet", async () => {
          await ctx.api("POST", botPath(ctx), { state: next });
          await ctx.refreshOthers();
          draw(next);
        });
        addAsking("Archive", "Archive for good?", "danger", async () => {
          await ctx.api("POST", botPath(ctx), { state: "archived" });
          await ctx.refreshAll();
        });
      }
      node.replaceChildren(...group(ctx, "Status", about, row, wrong).childNodes);
    };
    draw(bot.state);
    return node;
  }

  // ---- Profile, model, rules and limits ------------------------------------------------------

  function profileForm(ctx, bot) {
    const f = {
      name: field(bot.name, { maxLength: 80, required: true }),
      responsibility: field(bot.responsibility, { rows: 3, required: true }),
      instructions: field(bot.instructions, { rows: 3 }),
      success: field(bot.success_criteria, { rows: 2 }),
      verify: field(bot.verify_command, { placeholder: "cargo test" }),
      repos: field(bot.repos.join(", "), { placeholder: "owner/name" }),
      provider: field(bot.model.provider, { placeholder: "claude-agent" }),
      model: field(bot.model.model, { placeholder: "opus" }),
      price: dollars(bot.limits.estimated_micro_usd_per_request, { min: "0", step: "0.0001", placeholder: "0.02" }),
    };
    const policy = Object.fromEntries(POLICY_ROWS.map(([key]) => [key, choiceField(RULES, bot.policy[key])]));
    const limits = Object.fromEntries(
      LIMIT_ROWS.map(([key, , unit]) => {
        const raw = bot.limits[key];
        const value = unit === "min" ? Math.round(raw / MS_PER_MIN) : raw;
        return [key, textField({ type: "number", min: "1", step: "1", required: true, value: String(value) })];
      }),
    );
    const groups = [
      group(
        ctx,
        "Profile",
        "What it looks after, and how you want it done.",
        sheetField("Name", f.name),
        sheetField("What it looks after", f.responsibility),
        sheetField("Instructions", f.instructions),
        sheetField("Done means", f.success),
        sheetField("GitHub repository", f.repos, "Its pull requests go there."),
        sheetField("Check command", f.verify, "Runs in the sandbox after each change."),
      ),
      group(ctx, "Model", "The model that plans and does the work.", pair(ctx, sheetField("Provider", f.provider), sheetField("Model", f.model))),
      group(ctx, "What it may do", "It never merges a pull request. You merge.", ...POLICY_ROWS.map(([key, name]) => sheetField(name, policy[key]))),
      group(
        ctx,
        "Limits",
        "The most it may do. A day is counted in UTC.",
        pair(ctx, ...LIMIT_ROWS.map(([key, name]) => sheetField(name, limits[key]))),
        sheetField("Your price for a model request ($)", f.price, "Used only to estimate the cost. It stops nothing."),
      ),
    ];
    return savingForm(ctx, groups, "Save profile and limits", () => ({
      name: f.name.value.trim(),
      responsibility: f.responsibility.value.trim(),
      instructions: f.instructions.value.trim(),
      success_criteria: f.success.value.trim(),
      verify_command: f.verify.value.trim(),
      repos: listOf(f.repos.value),
      model: { ...bot.model, provider: f.provider.value.trim() || null, model: f.model.value.trim() || null },
      policy: { ...bot.policy, ...Object.fromEntries(POLICY_ROWS.map(([key]) => [key, policy[key].value])) },
      limits: {
        ...bot.limits,
        ...Object.fromEntries(LIMIT_ROWS.map(([key, , unit]) => [key, Number(limits[key].value) * (unit === "min" ? MS_PER_MIN : 1)])),
        estimated_micro_usd_per_request: f.price.value.trim() === "" ? null : Math.round(Number(f.price.value) * MICRO),
      },
    }));
  }

  // ---- Where tasks run, what they may spend, how changes go out ------------------------------

  function deliveryForm(ctx, bot) {
    const c = bot.cloud || {};
    const orbd = c.orbd || {};
    const del = c.delivery || {};
    const ntf = c.notify || {};
    const f = {
      where: choiceField([["local", "On this computer"], ["orbd", "In Docker"]], c.backend || "local"),
      home: field(orbd.home, { placeholder: "~/.orbd" }),
      egress: field((orbd.allow_egress || []).join(", "), { placeholder: "registry.npmjs.org" }),
      service: field(orbd.portal_service, { placeholder: "web" }),
      previews: field(orbd.portal_base_url, { placeholder: "https://box.tail.ts.net:7900" }),
      taskCap: dollars(orbd.max_micro_usd_per_task, { min: "0.05", step: "0.25", placeholder: "2.00" }),
      dayCap: dollars(orbd.max_micro_usd_per_day, { min: "0.10", step: "1.00", placeholder: "10.00" }),
      how: choiceField(
        [["pr_only", "A pull request, which you merge"], ["staged_promote", "A preview, which you publish"], ["auto_deploy", "It is published by itself"]],
        del.mode || "pr_only",
      ),
      adapter: choiceField([["none", "Not chosen yet"], ["vercel", "With Vercel"], ["command", "With your own commands"]], del.adapter || "none"),
      vercel: field(del.vercel_project, { placeholder: "my-app" }),
      token: field(del.token_env, { placeholder: "VERCEL_TOKEN" }),
      stage: field(del.stage_command, { placeholder: "bin/preview" }),
      promote: field(del.promote_command, { placeholder: "bin/publish" }),
      rollback: field(del.rollback_command, { placeholder: "bin/go-back" }),
      live: field(del.production_url, { placeholder: "https://example.com" }),
      health: field(del.health_path, { placeholder: "/api/health" }),
      goBack: choiceField([["true", "Go back to the version before"], ["false", "Leave it as it is"]], String(del.auto_rollback !== false)),
      guarded: field((del.protected_globs || []).join(", "), { placeholder: "migrations/**, auth/**, payments/**" }),
      alerts: choiceField([["ntfy", "ntfy, an app for phones"], ["discord", "Discord"], ["slack", "Slack"], ["generic_json", "JSON to an address of yours"]], ntf.format || "ntfy"),
      alertUrl: field(ntf.url_env, { placeholder: "RECODE_NOTIFY_URL" }),
      opens: field(ntf.dashboard_url, { placeholder: "https://box.tail.ts.net" }),
    };
    const contract = ctx.make("p", "orch-config-sub");
    const word = (name) => ctx.make("code", null, name);
    contract.append(
      "They run on this computer, outside the sandbox. The first one prints JSON with ", word("deployment_id"), ", ", word("staged_url"), " and, to be able to go back, ", word("previous_deployment_id"),
      ". They are told what to work on in ", word("RECODE_RELEASE_COMMIT"), ", ", word("RECODE_DEPLOYMENT_ID"), " and ", word("RECODE_PREVIOUS_DEPLOYMENT_ID"), ".",
    );
    // What is asked only for one choice, with the choice that asks for it.
    const only = [
      [() => f.where.value === "orbd", [
        sheetField("Websites its tasks may reach", f.egress, "Names with commas between them. Other websites stay closed."),
        sheetField("Service that a preview shows", f.service, "The name of what runs in the container, such as its web server."),
        sheetField("Address of the previews", f.previews, "Where your phone reaches this server."),
        sheetField("Folder of the Docker service", f.home, "Where it keeps its files. Empty is the usual place."),
      ]],
      [() => f.how.value !== "pr_only", [sheetField("How it is published", f.adapter)]],
      [() => f.how.value !== "pr_only" && f.adapter.value === "vercel", [
        sheetField("Project on Vercel", f.vercel),
        sheetField("Variable with the Vercel token", f.token, VARIABLE),
      ]],
      [() => f.how.value !== "pr_only" && f.adapter.value === "command", [
        sheetField("Command that makes the preview", f.stage),
        sheetField("Command that publishes it", f.promote),
        sheetField("Command that goes back", f.rollback),
        contract,
      ]],
      [() => f.how.value !== "pr_only", [
        sheetField("Address of the live page", f.live),
        sheetField("Page that must answer", f.health, "Asked for on the preview and on the live page. Empty is the first page."),
        sheetField("If the live page does not answer", f.goBack, "Only the published pages go back, not databases or anything else outside."),
        sheetField("Files that always need a pull request", f.guarded, "Patterns with commas between them. A change to one of these files is never published by itself."),
      ]],
    ];
    const sync = () => {
      for (const [isAsked, fields] of only) for (const one of fields) one.hidden = !isAsked();
    };
    for (const choice of [f.where, f.how, f.adapter]) choice.addEventListener("change", sync);
    sync();
    const [docker, ...publishing] = only.map(([, fields]) => fields);
    const groups = [
      group(
        ctx,
        "Its tasks",
        "On this computer they use the plans and keys you are signed in with. In Docker each task has a container of its own: that needs a Linux server with Docker and nftables, and an API key, because plans do not work there.",
        sheetField("Where its tasks run", f.where),
        ...docker,
      ),
      group(
        ctx,
        "Spending",
        "Planning is not counted, only tasks. A day is counted in UTC.",
        sheetField("For one try of a task, at most ($)", f.taskCap, "Empty is no limit. In Docker, or with a limit for the day, empty is $2, or the day's limit if that is lower."),
        sheetField("For one day, at most ($)", f.dayCap, "A task starts only while its own limit still fits in the day's."),
      ),
      group(ctx, "Publishing", "What the bot does with a change that it finished and checked.", sheetField("What happens with a finished change", f.how), ...publishing.flat()),
      group(
        ctx,
        "Alerts",
        "Tell your phone or a channel how publishing goes.",
        sheetField("Send alerts with", f.alerts),
        sheetField("Variable with the address to send to", f.alertUrl, `${VARIABLE} Empty sends nothing.`),
        sheetField("Address that an alert opens", f.opens, "This page, as your phone reaches it."),
      ),
    ];
    const textOf = (input) => input.value.trim() || null;
    const microOf = (input) => (input.value.trim() === "" ? null : Math.round(Number(input.value) * MICRO));
    return savingForm(ctx, groups, "Save tasks and publishing", () => ({
      cloud: {
        backend: f.where.value,
        orbd: {
          ...orbd,
          home: textOf(f.home),
          max_micro_usd_per_task: microOf(f.taskCap),
          max_micro_usd_per_day: microOf(f.dayCap),
          allow_egress: listOf(f.egress.value),
          portal_service: textOf(f.service),
          portal_base_url: textOf(f.previews),
        },
        delivery: {
          ...del,
          mode: f.how.value,
          adapter: f.adapter.value,
          vercel_project: textOf(f.vercel),
          token_env: textOf(f.token),
          stage_command: textOf(f.stage),
          promote_command: textOf(f.promote),
          rollback_command: textOf(f.rollback),
          production_url: textOf(f.live),
          health_path: textOf(f.health),
          auto_rollback: f.goBack.value === "true",
          protected_globs: listOf(f.guarded.value),
        },
        notify: { ...ntf, format: f.alerts.value, url_env: textOf(f.alertUrl), dashboard_url: textOf(f.opens) },
      },
    }));
  }

  // ---- Schedules and events from outside -----------------------------------------------------

  /** Pause, resume and delete one that wakes the bot. `again` reads them anew. */
  function wakerCard(ctx, title, waker, state, path, again, ...content) {
    const node = panels.card(ctx, title, waker.paused ? "Paused" : state, waker.paused ? null : "ok");
    node.classList.toggle("is-muted", Boolean(waker.paused));
    const { row, wrong, add, addAsking } = panels.buttonRow(ctx, path);
    const send = (op) => async () => {
      await ctx.api("POST", botPath(ctx, path), { op });
      await again();
    };
    if (waker.paused) add("Resume", "quiet", send("resume"));
    else add("Pause", "quiet", send("pause"));
    addAsking("Delete", "Delete it?", "quiet", send("delete"));
    node.append(...content, row, wrong);
    return node;
  }

  function lastRun(ctx, sched) {
    const at = sched.last_run_at_ms ? `Last run ${ctx.when(sched.last_run_at_ms)}` : "";
    const result = sched.last_status || "";
    if (!result || result === "fired") return at;
    if (result.startsWith("fired late")) return `${at}, late`;
    if (result.startsWith("skipped")) return "The last one was skipped, because Recodeing was closed";
    return [at, result].filter(Boolean).join(": ");
  }

  function scheduleCard(ctx, sched, again) {
    const missed = sched.catch_up === "run_once" ? "A missed one runs once" : "Missed ones are skipped";
    const texts = [`${sched.spec}, ${sched.timezone}. ${missed}`, lastRun(ctx, sched)].filter(Boolean);
    const content = [ctx.make("div", "bots-item-text", sched.prompt), ...texts.map((text) => ctx.make("div", "bots-item-meta", text))];
    return wakerCard(ctx, sched.label, sched, `Next ${ctx.when(sched.next_at_ms)}`, `/schedules/${ctx.enc(sched.id)}`, again, ...content);
  }

  function openNewSchedule(ctx, again) {
    const zone = Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
    const f = {
      label: field("", { required: true, maxLength: 80, placeholder: "Morning check" }),
      spec: field("", { required: true, placeholder: "weekdays 09:00" }),
      timezone: field(zone, { required: true }),
      catchUp: choiceField([["skip", "Skip what was missed"], ["run_once", "Run once when it is open again"]]),
      prompt: field("", { rows: 2, required: true, placeholder: "Look at the checks on main and fix what broke." }),
    };
    const fields = [
      sheetField("Name", f.label),
      sheetField("Message to the bot", f.prompt),
      sheetField("When", f.spec, "every 30m, every 2h, daily 09:00, weekdays 09:00 or weekly mon 09:00"),
      sheetField("Time zone", f.timezone),
      sheetField("If Recodeing was closed then", f.catchUp),
    ];
    const form = sheetForm(fields, "Add schedule", async () => {
      await ctx.api("POST", botPath(ctx, "/schedules"), {
        label: f.label.value.trim(),
        spec: f.spec.value.trim(),
        timezone: f.timezone.value.trim(),
        catch_up: f.catchUp.value,
        prompt: f.prompt.value.trim(),
      });
      closeSheet();
      await again();
    });
    openSheet("New schedule", form);
  }

  function triggerTitle({ kind, config: cfg = {} }) {
    if (kind === "github_issues") return `Issues labelled "${cfg.label}" in ${cfg.repo}`;
    if (kind === "github_pr_followup") return `What happens on its pull requests in ${cfg.repo}`;
    if (kind === "slack_mentions") return `Slack messages that mention it in ${cfg.channel}`;
    if (kind !== "linear_issues") return "GitHub webhook";
    const who = cfg.assignee ? `given to ${cfg.assignee === "me" ? "the key's owner" : cfg.assignee}` : "";
    const tag = cfg.label ? `labelled "${cfg.label}"` : "";
    return `Linear issues ${[who, tag].filter(Boolean).join(" and ")}`;
  }

  function triggerFacts({ kind, config: cfg = {} }) {
    if (kind === "github_pr_followup") {
      return ["Failing checks and new review comments on the open pull requests it made. Fixes go to the same branch. Nothing is merged."];
    }
    if (kind === "linear_issues") {
      return [`The API key is in ${cfg.secret_env}`, cfg.comment_on_pr ? "It writes on the issue when a pull request opens" : ""];
    }
    if (kind === "slack_mentions") return [`The bot token is in ${cfg.secret_env}. It answers in the message's thread`];
    if (kind === "github_webhook") {
      return [`Signed with the secret in ${cfg.secret_env}. Events: ${(cfg.events || []).join(", ") || "issues"}`, "GitHub can reach this address only through a tunnel to this computer:"];
    }
    return [];
  }

  function triggerCard(ctx, trig, again) {
    const content = triggerFacts(trig).filter(Boolean).map((text) => ctx.make("div", "bots-item-meta", text));
    if (trig.kind === "github_webhook") content.push(ctx.make("pre", "bots-code", `${location.origin}/api/bots/webhook/${trig.id}`));
    const pace = [
      trig.kind === "github_webhook" ? "" : `Looks every ${minutes(trig.poll_every_ms)}`,
      trig.cooldown_ms ? `at most one event every ${minutes(trig.cooldown_ms)}` : "",
      trig.kind !== "github_webhook" && trig.last_polled_at_ms ? `looked ${ctx.when(trig.last_polled_at_ms)}` : "",
    ].filter(Boolean).join(", ");
    if (pace) content.push(ctx.make("div", "bots-item-meta", pace[0].toUpperCase() + pace.slice(1)));
    if (trig.last_status) content.push(ctx.make("div", "bots-item-meta", `Last result: ${trig.last_status}`));
    return wakerCard(ctx, triggerTitle(trig), trig, "On", `/triggers/${ctx.enc(trig.id)}`, again, ...content);
  }

  function openNewTrigger(ctx, bot, again) {
    const f = {
      kind: choiceField(TRIGGER_KINDS),
      repo: field(bot.repos[0], { placeholder: "owner/name" }),
      label: field("bot", { placeholder: "bot" }),
      every: textField({ type: "number", min: "1", step: "1", value: String(DEFAULT_POLL_MIN) }),
      cooldown: textField({ type: "number", min: "0", step: "1", value: "0" }),
      secret: field("", { placeholder: "RECODE_BOTS_WEBHOOK_SECRET" }),
      events: field("issues", { placeholder: "issues, issue_comment" }),
      linearKey: field("LINEAR_API_KEY", { placeholder: "LINEAR_API_KEY" }),
      assignee: field("me", { placeholder: "name@example.com" }),
      linearLabel: field("", { placeholder: "bot" }),
      comment: choiceField([["yes", "Write the link of the pull request on the issue"], ["no", "Write nothing"]]),
      slackToken: field("SLACK_BOT_TOKEN", { placeholder: "SLACK_BOT_TOKEN" }),
      channel: field("", { placeholder: "C0123ABCD" }),
    };
    const followed = bot.repos[0]
      ? `It reads the pull requests that this bot opened in ${bot.repos[0]}: failing checks and new review comments. Fixes go to the same pull request, by the rule for opening pull requests. Nothing is merged.`
      : "Set the bot's GitHub repository first.";
    const only = {
      github_issues: [sheetField("Repository", f.repo), sheetField("Label", f.label)],
      github_webhook: [
        ctx.make("p", null, "GitHub sends each event at once. It needs a tunnel to this computer, and each event is signed."),
        sheetField("Variable with the secret", f.secret, VARIABLE),
        sheetField("Events", f.events, "Names from GitHub with commas between them."),
      ],
      github_pr_followup: [ctx.make("p", null, followed)],
      linear_issues: [
        sheetField("Variable with the API key", f.linearKey, VARIABLE),
        sheetField("Given to", f.assignee, "\"me\" is the key's owner. You can also write an email address, or nothing."),
        sheetField("Label", f.linearLabel, "You can leave it empty. With both, an issue needs both."),
        sheetField("When a pull request opens", f.comment),
      ],
      slack_mentions: [
        sheetField("Variable with the bot token", f.slackToken, VARIABLE),
        sheetField("Channel ID", f.channel, "It is in the channel's details in Slack. The app must be in the channel."),
      ],
    };
    const everyField = sheetField("Minutes between two looks", f.every);
    let lastKind = f.kind.value;
    const sync = () => {
      const kind = f.kind.value;
      for (const [key, fields] of Object.entries(only)) for (const one of fields) one.hidden = key !== kind;
      everyField.hidden = kind === "github_webhook";
      // Chat is read every minute by default; the others every five.
      if (kind !== lastKind && (kind === "slack_mentions" || lastKind === "slack_mentions")) {
        f.every.value = String(kind === "slack_mentions" ? CHAT_POLL_MIN : DEFAULT_POLL_MIN);
      }
      lastKind = kind;
    };
    f.kind.addEventListener("change", sync);
    sync();
    const bodies = {
      github_issues: () => ({ repo: f.repo.value.trim(), label: f.label.value.trim() }),
      github_webhook: () => ({ secret_env: f.secret.value.trim(), events: listOf(f.events.value) }),
      github_pr_followup: () => ({}),
      linear_issues: () => ({
        secret_env: f.linearKey.value.trim(),
        assignee: f.assignee.value.trim() || null,
        label: f.linearLabel.value.trim() || null,
        comment_on_pr: f.comment.value === "yes",
      }),
      slack_mentions: () => ({ secret_env: f.slackToken.value.trim(), channel: f.channel.value.trim() }),
    };
    const fields = [
      sheetField("What wakes it", f.kind),
      ...Object.values(only).flat(),
      everyField,
      sheetField("Minutes between two events", f.cooldown, "The bot gets at most one event in this time. 0 lets every event through."),
    ];
    const form = sheetForm(fields, "Add trigger", async () => {
      const kind = f.kind.value;
      const pace = { cooldown_ms: Number(f.cooldown.value || 0) * MS_PER_MIN };
      if (kind !== "github_webhook") pace.poll_every_ms = Number(f.every.value || DEFAULT_POLL_MIN) * MS_PER_MIN;
      await ctx.api("POST", botPath(ctx, "/triggers"), { kind, ...bodies[kind](), ...pace });
      closeSheet();
      await again();
    });
    openSheet("New trigger", form);
  }

  /** What wakes the bot. It is read again after each change, and what was written in the other settings stays. */
  function wakerGroups(ctx, bot, automation) {
    const lists = [ctx.make("div", "bots-list-of"), ctx.make("div", "bots-list-of")];
    const draw = ({ schedules, triggers }) => {
      lists[0].replaceChildren(...schedules.map((one) => scheduleCard(ctx, one, again)));
      lists[1].replaceChildren(...triggers.map((one) => triggerCard(ctx, one, again)));
    };
    const again = async () => draw(await ctx.api("GET", botPath(ctx, "/automation")));
    draw(automation);
    const adding = (label, open) => {
      const { row, add } = panels.buttonRow(ctx, label);
      if (bot.state !== "archived") add(label, "quiet", open);
      return row;
    };
    return [
      group(ctx, "Schedules", "Wake the bot at set times, in the time zone you choose.", lists[0], adding("New schedule", () => openNewSchedule(ctx, again))),
      group(
        ctx,
        "Events from outside",
        "Wake the bot from GitHub, Linear or Slack. It looks from time to time, not at once. What the bot did itself is left out, and the text of an event reaches the bot as untrusted.",
        lists[1],
        adding("New trigger", () => openNewTrigger(ctx, bot, again)),
      ),
    ];
  }

  // The form for a new bot, shown in a sheet by bots.js. `onCreated(bot)` runs after a save.
  panels.createForm = (ctx, onCreated) => {
    const f = {
      name: field("", { required: true, maxLength: 80, placeholder: "Release keeper" }),
      responsibility: field("", { required: true, rows: 3, placeholder: "Keep the checks on main passing and fix flaky tests." }),
      repo: field("", { placeholder: "owner/name" }),
      verify: field("", { placeholder: "cargo test" }),
      instructions: field("", { rows: 3, placeholder: "Small changes. Never touch the release scripts." }),
      success: field("", { rows: 2, placeholder: "The checks pass and the pull request is ready to merge." }),
    };
    const fields = [
      sheetField("Name", f.name),
      sheetField("What it looks after", f.responsibility, "The bot reads this again each time it plans."),
      sheetField("GitHub repository", f.repo, "Its pull requests go there. Empty keeps its work on this computer."),
      sheetField("Check command", f.verify, "Runs in the sandbox after each change."),
      sheetField("Instructions", f.instructions),
      sheetField("Done means", f.success),
    ];
    return sheetForm(fields, "Create bot", async () => {
      const bot = await ctx.api("POST", "/api/bots", {
        name: f.name.value.trim(),
        responsibility: f.responsibility.value.trim(),
        repos: listOf(f.repo.value),
        verify_command: f.verify.value.trim(),
        instructions: f.instructions.value.trim(),
        success_criteria: f.success.value.trim(),
      });
      await onCreated(bot);
    });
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
    render(ctx, { bot, automation }) {
      const root = ctx.make("div", "bots-settings");
      root.append(statusGroup(ctx, bot));
      if (bot.state !== "archived") root.append(profileForm(ctx, bot), deliveryForm(ctx, bot));
      const where = `In ${bot.project_path}. Each task works in a copy of its own, on a branch from ${bot.base_branch}. The bot's id is ${bot.id}.`;
      root.append(...wakerGroups(ctx, bot, automation), group(ctx, "Where it works", where));
      return root;
    },
  };
})();

"use strict";
// Two sheets for work that goes on without the person: Add a project, from GitHub or a folder, and Alerts on your phone,
// through ntfy, Discord or Slack. Home shows the projects and whether the alerts are on.
(() => {
  const token = () => {
    try { return sessionStorage.getItem("recode-session-token") || ""; } catch { return ""; }
  };

  async function api(method, path, body) {
    const headers = {};
    const tok = token();
    if (tok) headers.Authorization = `Bearer ${tok}`;
    if (body !== undefined) headers["Content-Type"] = "application/json";
    const res = await fetch(path, {
      method,
      credentials: "same-origin",
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.error || data.message || `Request failed (${res.status})`);
    return data;
  }

  function make(tag, cls, text) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text !== undefined && text !== null) el.textContent = String(text);
    return el;
  }

  function btn(label, cls, onClick, title) {
    const b = make("button", cls, label);
    b.type = "button";
    if (title) b.title = title;
    if (onClick) b.addEventListener("click", () => onClick(b));
    return b;
  }

  const tell = (title, detail) => globalThis.RecodeAgentReady?.showOutcome?.(title, detail);
  const dollars = (usd) => globalThis.RecodeDollars.text(globalThis.RecodeDollars.micro(usd), "exact").replace(/\.00$/, "");

  /** For a second button of `form`: one thing at a time, and what went wrong stands above the main button. */
  const beside = (form, work) => async (b) => {
    const [main, wrong] = [form.querySelector("[type=submit]"), form.querySelector("[role=alert]")];
    if (main.disabled) return;
    main.disabled = b.disabled = true;
    wrong.hidden = true;
    try {
      await work();
    } catch (error) {
      wrong.textContent = error.message;
      wrong.hidden = false;
    } finally {
      main.disabled = b.disabled = false;
    }
  };

  // ---- projects -----------------------------------------------------------------------------------------------------

  /** What becomes of a task that is done: as a choice, and after "it". */
  const DELIVERY = {
    pr_only: ["Open a pull request", "opens a pull request"],
    staged_promote: ["Show a preview, and go live when you say so", "shows a preview and goes live when you say so"],
    auto_deploy: ["Go live when its checks pass", "goes live when its checks pass"],
  };
  const formatShipMode = (mode) => (DELIVERY[mode] ?? DELIVERY.pr_only)[1];

  // A project whose workers have no cap says so, instead of showing one that nobody set.
  const formatSpendCap = (usd) => (usd === null || usd === undefined ? "No spending limit" : `At most ${dollars(usd)} for a task`);

  /** The server opened the project `name`: the page shows that one from now on. */
  function showProject(name) {
    const folder = document.getElementById("workspace-name");
    if (folder) folder.textContent = name;
    globalThis.recodeProjectSwitched?.();
  }

  function openAddProjectModal(known, onRefresh) {
    const where = textField({ value: "", required: true, placeholder: "owner/name" });
    const name = textField({ value: "" });
    const most = choiceField([2, 5, 10, 25].map((usd) => [String(usd), dollars(usd)]), "5");
    const done = choiceField(Object.entries(DELIVERY).map(([id, [choice]]) => [id, choice]));
    openSheet("Add a project", sheetForm([
      sheetField("GitHub project or folder", where, known?.gh_authenticated
        ? `A name, an address or a folder of this computer. You are signed in to GitHub${known.gh_user ? ` as ${known.gh_user}` : ""}, so your private projects work too.`
        : "A name, an address or a folder of this computer. For a private project, run gh auth login in a terminal of this computer first."),
      sheetField("Name", name, "Empty, it is the name of the project."),
      partOf("div", "orch-field-pair", sheetField("Each task spends at most", most), sheetField("When a task is done", done)),
    ], "Add project", async () => {
      const made = await api("POST", "/api/bots/cloud/projects", {
        repo: where.value.trim(),
        name: name.value.trim() || undefined,
        spend_cap_usd: Number(most.value),
        delivery_mode: done.value,
        switch_active: true,
      });
      closeSheet();
      const added = made?.project?.name || name.value.trim() || where.value.trim();
      showProject(added);
      tell("Project added", `${added} is open now.`);
      await onRefresh?.();
    }));
  }

  function buildProjectsPanel(known, onRefresh) {
    const projects = Array.isArray(known?.projects) ? known.projects : [];
    const panel = partOf("section", "rebot-panel",
      partOf("div", "rebot-panel-head", make("h2", null, "Projects"), btn("Add a project", "button btn-xs", () => openAddProjectModal(known, onRefresh), "From GitHub or a folder")),
      partOf("div", "rebot-list", ...projects.map((one) => projectCard(one, onRefresh))));
    if (projects.length === 0) panel.append(make("div", "rebot-empty", "No projects yet. Add one from GitHub or a folder: each task in it has a spending limit, and you can start one from your phone."));
    panel.id = "rebot-sec-projects";
    return panel;
  }

  function projectCard(one, onRefresh) {
    const about = `${formatSpendCap(one.spend_cap_usd)}. When it is done it ${formatShipMode(one.delivery_mode)}.${one.alerts_enabled ? " Alerts are on." : ""}`;
    const top = partOf("div", "rebot-card-top", make("strong", "rebot-card-title", one.name));
    const card = partOf("article", "rebot-card", top, make("div", "rebot-card-meta", about));
    if (one.active) {
      top.append(make("span", "bots-pill tone-ok", "Open now"));
      return card;
    }
    const wrong = Object.assign(make("div", "rebot-card-meta"), { hidden: true });
    wrong.setAttribute("role", "alert");
    const open = btn("Open", "button btn-xs", async () => {
      open.disabled = true;
      wrong.hidden = true;
      try {
        await api("POST", `/api/bots/cloud/projects/${encodeURIComponent(one.bot_id)}/activate`, {});
        showProject(one.name);
        tell("Project open", one.name);
        await onRefresh?.();
      } catch (error) {
        wrong.textContent = error.message;
        wrong.hidden = false;
      } finally {
        open.disabled = false;
      }
    }, `Work on ${one.name}`);
    card.append(partOf("div", "rebot-card-actions", open), wrong);
    return card;
  }

  function generatePrivateNtfyUrl() {
    const bytes = new Uint8Array(8);
    if (globalThis.crypto?.getRandomValues) {
      globalThis.crypto.getRandomValues(bytes);
    } else {
      for (let i = 0; i < bytes.length; i += 1) bytes[i] = Math.floor(Math.random() * 256);
    }
    const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
    return `https://ntfy.sh/recode-${hex}`;
  }

  // ---- alerts -------------------------------------------------------------------------------------------------------

  /** Where alerts go: the name, and how to get an address there. */
  const SERVICES = {
    ntfy: ["ntfy, a free app for iPhone and Android", "Get the ntfy app, make an address here, and subscribe to it in the app. Whoever knows the address can read your alerts."],
    discord: ["Discord", "In Discord: Server settings, Integrations, Webhooks, Copy webhook URL."],
    slack: ["Slack", "In Slack: Incoming webhooks, then copy the address that begins with https://hooks.slack.com/services/."],
    generic_json: ["Another service", "It gets JSON with title, body, event_kind and url."],
  };

  function openPhoneAlertsModal(now, onRefresh) {
    const service = choiceField(Object.entries(SERVICES).map(([id, [name]]) => [id, name]), now?.format || "ntfy");
    const kept = (is) => (is ? "Saved. Write a new one to replace it" : "");
    const address = textField({ value: "", inputMode: "url", placeholder: now?.masked_url ? `Saved: ${now.masked_url}` : "https://ntfy.sh/recode-your-private-topic" });
    const secret = textField({ type: "password", value: "", autocomplete: "off", placeholder: kept(now?.has_token) });
    const page = textField({ value: now?.dashboard_url || (location.protocol === "https:" ? location.origin : ""), inputMode: "url", placeholder: "https://box.example.net" });
    const addressField = sheetField("Address", address, " ");
    const generate = btn("Make a private address", "button", () => {
      address.value = generatePrivateNtfyUrl();
      explain();
    });
    const explain = () => {
      const topic = service.value === "ntfy" && address.value.includes("ntfy.sh/") ? address.value.trim().split("/").pop() : "";
      generate.hidden = service.value !== "ntfy";
      addressField.querySelector("small").textContent = topic
        ? `In the ntfy app, press the plus sign and subscribe to ${topic}. Whoever knows it can read your alerts.`
        : SERVICES[service.value][1];
    };
    service.addEventListener("change", explain);
    address.addEventListener("input", explain);
    explain();

    const said = Object.assign(make("p"), { hidden: true });
    said.setAttribute("role", "status");
    const say = (text) => { said.textContent = text; said.hidden = !text; };
    const form = sheetForm([
      sheetField("Send them with", service),
      partOf("div", "field-with-button", addressField, generate),
      sheetField("Token", secret, "Only for an ntfy server of your own that asks for one."),
      sheetField("A press on an alert opens", page, "The address of this page, when your phone can reach it. It can stay empty."),
      said,
    ], "Save", async () => {
      say("");
      const saved = await api("POST", "/api/bots/cloud/alerts", {
        format: service.value,
        url: address.value.trim() || undefined,
        token: secret.value.trim() || undefined,
        dashboard_url: page.value.trim() || undefined,
      });
      address.value = secret.value = "";
      if (saved.masked_url) address.placeholder = `Saved: ${saved.masked_url}`;
      secret.placeholder = kept(saved.has_token);
      say("Saved. Send a test alert to see that it reaches you.");
      tell("Alerts are on", `${saved.bots_wired || 1} ${(saved.bots_wired || 1) === 1 ? "project sends" : "projects send"} them.`);
      await onRefresh?.();
    });
    const more = [btn("Send a test alert", "button", beside(form, async () => {
      say("");
      const sent = await api("POST", "/api/bots/cloud/alerts/test", { format: service.value, dashboard_url: page.value.trim() || undefined });
      say(sent.message || "The test alert is sent.");
      tell("Test alert sent", sent.message || "Look at your phone.");
    }), "Goes to the address that is saved")];
    if (now?.configured) {
      more.unshift(btn("Turn off", "button", beside(form, async () => {
        await api("POST", "/api/bots/cloud/alerts", { disable: true });
        closeSheet();
        tell("Alerts are off");
        await onRefresh?.();
      }), "Sends no more alerts"));
    }
    form.lastElementChild.prepend(...more);
    openSheet("Alerts on your phone", form);
  }

  function buildAlertsChip(now, onRefresh) {
    const on = Boolean(now?.configured);
    return btn(on ? "Alerts are on" : "Alerts on your phone…", "pill-btn", () => openPhoneAlertsModal(now, onRefresh),
      on ? "Change the alerts on your phone" : "Set up alerts on your phone");
  }

  globalThis.RecodeCloudOnboard = {
    generatePrivateNtfyUrl,
    formatShipMode,
    formatSpendCap,
    buildProjectsPanel,
    buildAlertsChip,
    openAddProject: async (onRefresh) => {
      // Without an answer nothing is said about GitHub, and the form works all the same.
      const known = await api("GET", "/api/bots/cloud/projects").catch(() => null);
      openAddProjectModal(known, onRefresh || globalThis.RecodeRebotHome?.refresh);
    },
    openPhoneAlerts: async (onRefresh) => {
      try {
        openPhoneAlertsModal(await api("GET", "/api/bots/cloud/alerts"), onRefresh || globalThis.RecodeRebotHome?.refresh);
      } catch (error) {
        // An empty form would look as if no alerts were set up.
        openSheet("Alerts on your phone", make("p", "sheet-wrong", error.message));
      }
    },
    sendTestPing: async () => {
      const sent = await api("POST", "/api/bots/cloud/alerts/test", {});
      tell("Test alert sent", sent.message || "Look at your phone.");
      return sent;
    },
  };
})();

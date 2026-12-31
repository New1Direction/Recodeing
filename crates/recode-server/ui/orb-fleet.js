"use strict";
// Remote agents: a task for an agent on a branch of its own, on another computer or in a copy on this one, and what
// starts one by itself: a GitHub issue, a Linear ticket or a call from another program.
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
    if (!res.ok) throw new Error(data.message || data.error || `HTTP ${res.status}`);
    return data;
  }

  const money = (usd) => {
    const { text, micro } = globalThis.RecodeDollars;
    return text(micro(usd), "exact");
  };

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

  /** Where an agent can run: the word in a list of choices, and in a sentence. */
  const PLACES = {
    fly: ["Fly.io", "Fly.io"],
    ssh_docker: ["Another computer, in Docker", "another computer"],
    hosted_fleet: ["An agent service", "an agent service"],
    local_orb: ["This computer, in a copy", "this computer"],
  };
  const STARTS = {
    github_issues: ["A new GitHub issue", "GitHub issues"],
    linear_issues: ["A new Linear ticket", "Linear tickets"],
    webhook: ["A call to its address", "Calls to its address"],
  };
  const PAGES = [["orbs", "Agents"], ["triggers", "Triggers"], ["connect", "Where they run"]];
  let openPage = "orbs";

  /** The choices of places. `drivers` says which are set up; without it none is marked. */
  function placeChoices(first, drivers = null) {
    const isMissing = (id) => drivers && !drivers[id]?.ready;
    return [["auto", first], ...Object.entries(PLACES).map(([id, [name]]) => [id, isMissing(id) ? `${name}, not set up` : name])];
  }

  async function refreshTopbarBadge() {
    const badge = document.getElementById("orb-fleet-badge");
    if (!badge) return;
    try {
      const st = await api("GET", "/api/orbs/status");
      const n = Number(st.active_count || 0);
      badge.hidden = n === 0;
      badge.textContent = String(n);
    } catch {}
  }

  async function open(task = "", page = "orbs") {
    openPage = page;
    const pages = make("div", "rebot-mode-seg sheet-pages");
    const body = make("div", "sheet-form");
    for (const [id, name] of PAGES) {
      const choice = btn(name, `rebot-mode-opt${id === openPage ? " is-active" : ""}`, () => {
        openPage = id;
        for (const one of pages.children) one.classList.toggle("is-active", one === choice);
        void draw(body, task);
      });
      pages.append(choice);
    }
    openSheet("Remote agents", partOf("div", "sheet-form", pages, body));
    await draw(body, task);
  }

  async function draw(body, task = "") {
    if (body.children.length === 0) body.replaceChildren(make("p", null, "Loading…"));
    try {
      const [status, list] = await Promise.all([api("GET", "/api/orbs/status"), api("GET", "/api/orbs")]);
      body.replaceChildren();
      ({ orbs: drawAgents, triggers: drawTriggers, connect: drawPlaces })[openPage](body, status, list, task);
      startInSheet();
    } catch (error) {
      body.replaceChildren(make("p", "sheet-wrong", error.message));
    }
  }

  function drawAgents(body, status, list, task) {
    const what = textField({ rows: 3, required: true, value: task, placeholder: "Say what should be done. It works alone, so name all that it needs." });
    const where = choiceField(placeChoices("Wherever is ready", status.drivers || {}), status.config?.default_driver || "auto");
    const most = choiceField([2, 5, 15, 50].map((usd) => [String(usd), money(usd)]), "5");
    body.append(sheetForm([
      sheetField("Task", what),
      partOf("div", "orch-field-pair", sheetField("Runs on", where), sheetField("Spends at most", most)),
      make("p", null, "It works on a branch of its own. On another computer it goes on when this one sleeps."),
    ], "Start agent", async () => {
      await api("POST", "/api/orbs/launch", { prompt: what.value.trim(), driver: where.value, spend_cap_usd: Number(most.value) });
      await refreshTopbarBadge();
      await draw(body);
    }));
    // One that may still spend is always here, however old it is: this is where it can be stopped.
    const agents = Array.isArray(list.orbs) ? list.orbs : [];
    const shown = agents.filter((one, i) => i < 12 || mayRun(one));
    if (shown.length > 0) body.append(partOf("div", "rebot-list", ...shown.map((one) => agentCard(one, body))));
  }

  const mayRun = (agent) => ["RUNNING", "PROVISIONING", "UNKNOWN"].includes(agent.status);

  function agentCard(agent, body) {
    const at = `/api/orbs/${encodeURIComponent(agent.id)}`;
    const says = make("pre", "agent-report-code");
    says.hidden = true;
    const say = (text) => { says.textContent = text; says.hidden = false; };
    const acts = make("div", "rebot-card-actions");
    acts.append(
      btn("Output", "button btn-xs", async () => {
        if (!says.hidden) { says.hidden = true; return; }
        const said = await api("GET", `${at}/logs`).catch((error) => ({ logs: error.message }));
        say(said.logs || "It has said nothing yet.");
      }),
      btn("Get its work", "button btn-xs", async (b) => {
        b.disabled = true;
        try {
          const got = await api("POST", `${at}/sync`, {});
          const review = () => {
            closeSheet();
            void openChangesModal("steps", { range: got.tour_range || `HEAD..${agent.branch}` });
          };
          if ((got.branch || agent.branch) === agent.branch && !got.other_branches?.length) { review(); return; }
          // The work is not, or not only, on the branch this card names: the person has to read where.
          say(got.message);
          b.replaceWith(btn("See the changes", "button btn-xs", review));
        } catch (error) {
          say(error.message);
        } finally { b.disabled = false; }
      }, "Bring its commits into this project and look at what changed"),
    );
    if (mayRun(agent)) {
      acts.append(btn("Stop", "button btn-xs", async () => {
        const said = await api("POST", `${at}/stop`, {}).catch((error) => ({ message: error.message }));
        await refreshTopbarBadge();
        // It may still run, and spend: the person has to read this.
        if (said.message) say(said.message); else await draw(body);
      }));
    }
    const state = globalThis.RecodeHomeRuns?.standing(agent.status) ?? agent.status;
    const place = PLACES[agent.driver]?.[1] ?? agent.driver;
    return partOf("article", "rebot-card",
      partOf("div", "rebot-card-top", make("div", "rebot-card-title", agent.title || agent.id), make("span", `bots-pill${mayRun(agent) ? " tone-run" : ""}`, state)),
      make("div", "rebot-card-meta", `Branch ${agent.branch}, on ${place}, at most ${money(agent.spend_cap_usd)}`),
      acts, says);
  }

  function drawTriggers(body, _status, list) {
    const starts = choiceField(Object.entries(STARTS).map(([id, [name]]) => [id, name]));
    const label = textField({ value: "recode" });
    body.append(sheetForm([
      make("p", null, "A trigger starts an agent for each new issue, ticket or call. GitHub issues are looked at when you press Check now. Everything else reaches the trigger at its address."),
      partOf("div", "orch-field-pair", sheetField("Starts on", starts), sheetField("With the label", label)),
    ], "Add trigger", async () => {
      await api("POST", "/api/orbs/triggers", { kind: starts.value, label_or_filter: label.value.trim() });
      await draw(body);
    }));
    const triggers = Array.isArray(list.triggers) ? list.triggers : [];
    if (triggers.length > 0) body.append(partOf("div", "rebot-list", ...triggers.map((one) => triggerCard(one, body))));
  }

  function triggerCard(trigger, body) {
    const at = `/api/orbs/triggers/${encodeURIComponent(trigger.id)}`;
    const said = make("div", "rebot-card-meta", `At most ${money(trigger.spend_cap_usd)} for each. ${trigger.last_status || ""}`);
    const act = (work) => async (b) => {
      b.disabled = true;
      try { await work(); await draw(body); } catch (error) { said.textContent = error.message; } finally { b.disabled = false; }
    };
    const acts = make("div", "rebot-card-actions");
    if (trigger.kind === "github_issues") acts.append(btn("Check now", "button btn-xs", act(() => api("POST", `${at}/poll`, {}))));
    acts.append(copyButton("Copy its address", `${location.origin}/api/orbs/webhook/${trigger.webhook_token}`), btn("Remove", "button btn-xs", act(() => api("DELETE", at))));
    const kind = STARTS[trigger.kind]?.[1] ?? trigger.kind;
    return partOf("article", "rebot-card",
      make("div", "rebot-card-title", trigger.label_or_filter ? `${kind} with the label ${trigger.label_or_filter}` : kind),
      said, acts);
  }

  function drawPlaces(body, status) {
    const now = status.config || {};
    const secret = (kept) => textField({ type: "password", autocomplete: "off", placeholder: kept ? "Saved. Write a new one to replace it" : "" });
    const first = choiceField(placeChoices("Wherever is ready"), now.default_driver || "auto");
    const flyApp = textField({ value: now.fly_app || "", placeholder: "my-agents" });
    const flyRegion = textField({ value: now.fly_region || "iad" });
    const flyToken = secret(status.drivers?.fly?.token_configured);
    const host = textField({ value: now.ssh_host || "", placeholder: "you@box.example.net" });
    const image = textField({ value: now.orb_image || "" });
    const service = textField({ value: now.hosted_endpoint || "", placeholder: "https://agents.example.com" });
    const serviceToken = secret(status.drivers?.hosted_fleet?.token_configured);
    body.append(sheetForm([
      sheetField("Agents run on", first),
      make("h3", null, "Fly.io"),
      partOf("div", "orch-field-pair", sheetField("App", flyApp), sheetField("Region", flyRegion)),
      sheetField("Token", flyToken, "Not needed when the fly program is signed in on this computer. Only you can read the file that keeps it."),
      make("h3", null, "Another computer, in Docker"),
      sheetField("Its address", host, "Recodeing signs in with SSH, as you do in a terminal."),
      sheetField("Image", image, "An image with recode in it. packaging/orb/Dockerfile builds one."),
      make("h3", null, "An agent service"),
      partOf("div", "orch-field-pair", sheetField("Address", service), sheetField("Token", serviceToken)),
    ], "Save", async () => {
      await api("POST", "/api/orbs/config", {
        default_driver: first.value,
        fly_app: flyApp.value,
        fly_region: flyRegion.value,
        fly_api_token: flyToken.value || undefined,
        ssh_host: host.value,
        orb_image: image.value,
        hosted_endpoint: service.value,
        hosted_api_token: serviceToken.value || undefined,
      });
      flyToken.value = "";
      serviceToken.value = "";
      showMagicToast("Saved", "New agents run there.", "ok");
    }));
  }

  function mountTopbarButton() {
    const actions = document.querySelector(".topbar .top-actions");
    if (!actions || document.getElementById("orb-fleet-trigger")) return;
    const b = make("button", "button quiet theme-trigger");
    b.type = "button";
    b.id = "orb-fleet-trigger";
    b.title = "Give a task to an agent on another computer";
    const badge = make("span", "changes-badge", "0");
    badge.id = "orb-fleet-badge";
    badge.hidden = true;
    const labelSpan = make("span", null, "Remote agents");
    globalThis.rcSetIconText?.(labelSpan, "cloud", "Remote agents", 13);
    b.append(labelSpan, badge);
    b.addEventListener("click", () => void open());
    actions.insertBefore(b, actions.firstChild);
    void refreshTopbarBadge();
  }

  function boot() {
    mountTopbarButton();
    globalThis.RecodeOrbFleet = {
      open: (task, page) => open(task || "", page || "orbs"),
      refreshBadge: refreshTopbarBadge,
    };
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else boot();
})();

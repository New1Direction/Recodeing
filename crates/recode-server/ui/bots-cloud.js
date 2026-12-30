"use strict";
// Bots, the panel "Cloud": what waits for the person, preview links, apps that stay on, and Macs for builds. Also the
// microphone of the Bots message box. Registers into RecodeBotsPanels using pure DOM nodes only.
(() => {
  const panels = (globalThis.RecodeBotsPanels = globalThis.RecodeBotsPanels || {});
  const SYSTEMS = { macos: "macOS", linux: "Linux" };
  const PROCESSORS = { aarch64: "arm64" };
  const BODY_PREVIEW = 220;

  function withToken(url, token) {
    if (!token) return url;
    const sep = url.includes("?") ? "&" : "?";
    return `${url}${sep}token=${encodeURIComponent(token)}`;
  }

  function readAloud(text) {
    window.speechSynthesis.cancel();
    const spoken = new SpeechSynthesisUtterance(text);
    spoken.rate = 1.05;
    window.speechSynthesis.speak(spoken);
  }

  /** A microphone before the other buttons of `container`, where the browser can listen. `onResult` gets a whole sentence. */
  function attachVoiceButton(container, input, onResult) {
    const SpeechRec = window.SpeechRecognition || window.webkitSpeechRecognition;
    if (!SpeechRec) return null;
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "pill-btn mic-pill";
    btn.title = "Voice dictation (click to start or stop)";
    btn.setAttribute("aria-label", "Voice dictation");
    btn.append(globalThis.rcIcon?.("voice", 16) || "Dictate");
    let activeRec = null;
    const done = () => {
      activeRec = null;
      btn.classList.remove("is-recording");
    };
    btn.addEventListener("click", () => {
      if (activeRec) {
        activeRec.stop();
        done();
        return;
      }
      const rec = new SpeechRec();
      rec.lang = navigator.language || "en-US";
      rec.interimResults = true;
      rec.continuous = false;
      activeRec = rec;
      btn.classList.add("is-recording");
      const startVal = input.value;
      rec.onresult = (event) => {
        let transcript = "";
        for (let i = event.resultIndex; i < event.results.length; i += 1) {
          transcript += event.results[i][0]?.transcript || "";
        }
        const combined = `${startVal ? `${startVal.trimEnd()} ` : ""}${transcript.trim()}`.trim();
        input.value = combined;
        input.dispatchEvent(new Event("input", { bubbles: true }));
        if (onResult && event.results[event.results.length - 1]?.isFinal) onResult(combined);
      };
      rec.onend = done;
      rec.onerror = (event) => {
        done();
        if (["not-allowed", "service-not-allowed"].includes(event.error)) {
          showMagicToast("Microphone blocked", "Allow microphone access for this page to dictate.", "");
        }
      };
      try {
        rec.start();
      } catch {
        done();
      }
    });
    container.prepend(btn);
    return btn;
  }

  // The chat's message box takes dictation too.
  panels.enhanceComposer = (actionsEl, inputEl, _formEl, syncSend) => {
    attachVoiceButton(actionsEl, inputEl, () => {
      if (syncSend) syncSend();
    });
  };

  // Marks an element as part of a labs feature: hidden until the labs switch is on (labs.js).
  const labsOnly = (el) => { el.dataset.labs = ""; return el; };

  /** A part of the panel: its name, how to add to it, and what is in it or else what it is for. */
  function makeSection(ctx, title, cards, { empty = "", add = [] } = {}) {
    const wrap = ctx.make("section", "bots-cloud-sec");
    const head = ctx.make("div", "bots-item-top");
    const adding = panels.buttonRow(ctx, title);
    head.append(ctx.make("h3", "bots-section-title", title));
    if (add.length) {
      adding.add(...add);
      head.append(adding.row);
    }
    wrap.append(head, adding.wrong, ...cards);
    if (!cards.length) wrap.append(ctx.make("div", "bots-item-text", empty));
    return wrap;
  }

  async function resolveBotId(ctx) {
    if (ctx.botId) return ctx.botId;
    const res = await ctx.api("POST", "/api/bots/cloud/ensure-bot", {});
    return res?.bot?.id || null;
  }

  function renderRebotCard(ctx, data) {
    const { needs_you: asked = 0, staged_promote: ready = 0 } = data.counts || {};
    const waiting = asked + ready;
    const card = panels.card(ctx, "What needs me?", waiting > 0 ? `${waiting} waiting` : "", "wait");
    const reply = ctx.make("div", "bots-item-text");
    reply.dataset.keep = "cloud reply";
    reply.setAttribute("role", "status");
    const input = textField({ value: "", placeholder: "For example: what needs me?" });
    input.dataset.keep = "cloud question";
    const form = panels.panelForm(ctx, "cloud question", [sheetField("Ask something, or give a task", input)], "Send", async () => {
      const text = input.value.trim();
      if (!text) throw new Error("Write a question or a task first.");
      const res = await ctx.api("POST", "/api/bots/cloud/rebot", { text, bot_id: ctx.botId || undefined });
      reply.textContent = res.reply || "Done.";
      input.value = "";
      if (!res.handled_locally) await ctx.refreshAll();
      else await ctx.refresh();
    });
    const actions = form.querySelector(".sheet-actions");
    if ("speechSynthesis" in window && data.summary) actions.append(ctx.button("Read aloud", "quiet", () => readAloud(data.summary)));
    attachVoiceButton(actions, input, () => form.requestSubmit());
    card.append(ctx.make("div", "bots-item-text", data.summary || "Nothing waits for you."), form, reply);
    return card;
  }

  function releaseCard(ctx, rel) {
    const card = panels.card(ctx, `${rel.bot_name} has a new version`, "Ready to publish", "wait", "wait");
    const { row, wrong, add } = panels.buttonRow(ctx, `release ${rel.id}`);
    if (rel.staged_url) row.append(panels.outLink(ctx, "Open preview", rel.staged_url, "button quiet btn-xs"));
    add("Publish", "primary", async () => {
      await ctx.api("POST", `/api/bots/${ctx.enc(rel.bot_id)}/releases/${ctx.enc(rel.id)}/promote`, {});
      await ctx.refreshAll();
    });
    card.append(row, wrong);
    return card;
  }

  function askedCard(ctx, item) {
    const card = panels.card(ctx, item.title, panels.ASK_KINDS[item.kind] || item.kind, "wait", "wait");
    if (item.body) card.append(ctx.make("div", "bots-item-text", item.body.slice(0, BODY_PREVIEW)));
    const { row, add } = panels.buttonRow(ctx, `asked ${item.id}`);
    add("Answer", "quiet", () => ctx.openBot(item.bot_id, "inbox"));
    card.append(ctx.make("div", "bots-item-meta", item.bot_name), row);
    return card;
  }

  function renderNeedsSection(ctx, data) {
    const staged = (data.releases || []).filter((rel) => rel.state === "awaiting_promote");
    const cards = [...staged.map((rel) => releaseCard(ctx, rel)), ...(data.needs_you || []).map((item) => askedCard(ctx, item))];
    return cards.length ? [makeSection(ctx, "Waits for you", cards)] : [];
  }

  function renderPortalsSection(ctx, data, discoveredPorts) {
    const cards = (data.portals || []).map((p) => {
      const card = panels.card(ctx, p.name, "Live", "ok");
      const { row, wrong, add } = panels.buttonRow(ctx, `preview ${p.id}`);
      row.append(panels.outLink(ctx, "Open and comment", withToken(p.url, ctx.getToken()), "button primary btn-xs"));
      add("Stop", "quiet", async () => {
        await ctx.api("POST", `/api/bots/${ctx.enc(p.bot_id)}/portals/${ctx.enc(p.id)}/stop`, {});
        await ctx.refresh();
      });
      card.append(ctx.make("div", "bots-item-meta", `Port ${p.target_port}, comments go to ${p.bot_name}`), row, wrong);
      return card;
    });
    return makeSection(ctx, "Preview links", cards, {
      empty: "See a page from your dev server on your phone, and tap it to leave a comment.",
      add: ["New preview link", "quiet", () => openNewPortalSheet(ctx, discoveredPorts)],
    });
  }

  function boxCard(ctx, b) {
    const isRunning = b.state === "running";
    const isSilent = isRunning && b.last_health_ok === false;
    const tone = isSilent ? "wait" : isRunning ? "ok" : b.state === "failed" ? "bad" : null;
    const card = panels.card(ctx, b.name, isSilent ? "Not answering" : globalThis.RecodeHomeRuns?.standing(b.state) ?? b.state, tone, b.state === "failed" ? "bad" : null);
    const { row, wrong, add } = panels.buttonRow(ctx, `app ${b.slug}`);
    const ask = (op) => async () => {
      await ctx.api("POST", `/api/bots/cloud/boxes/${ctx.enc(b.slug)}/${op}`, {});
      await ctx.refresh();
    };
    const started = ctx.make("div", "bots-item-meta", `${b.bot_name} looks after it. It starts with `);
    started.append(ctx.make("code", null, b.command));
    card.append(ctx.make("div", "bots-item-meta", `/box/${b.slug}/, port ${b.port}`), started);
    if (b.last_health_ok === true) card.append(ctx.make("div", "bots-item-meta", "It answered the last check."));
    else if (b.last_health_ok === false) card.append(ctx.make("div", "bots-error", `It did not answer the last check${b.last_error ? `: ${b.last_error}` : "."}`));
    else if (b.last_error) card.append(ctx.make("div", "bots-error", b.last_error));
    if (isRunning) row.append(panels.outLink(ctx, "Open", withToken(b.url, ctx.getToken()), "button primary btn-xs"));
    add("Change by chat", "quiet", () => openBoxEditSheet(ctx, b));
    add(isRunning ? "Restart" : "Start", "quiet", ask(isRunning ? "restart" : "start"));
    if (isRunning) add("Stop", "quiet", ask("stop"));
    add("Check it", "quiet", ask("health"));
    add("Logs", "quiet", async () => {
      const { logs } = await ctx.api("GET", `/api/bots/cloud/boxes/${ctx.enc(b.slug)}/logs`);
      const body = logs ? panels.codeBlock(ctx.make, logs, false) : ctx.make("p", null, "The app has not written anything yet.");
      openSheet(`Logs of ${b.name}`, body, { wide: true });
    });
    card.append(row, wrong);
    return card;
  }

  function renderBoxesSection(ctx, data) {
    return makeSection(ctx, "Always-on apps", (data.boxes || []).map((b) => boxCard(ctx, b)), {
      empty: "Keep a dashboard or a small web app running on your server.",
      add: ["New app", "quiet", () => openNewBoxSheet(ctx)],
    });
  }

  function macCard(ctx, sat) {
    const away = sat.state === "Revoked" ? "Removed" : "Offline";
    const card = panels.card(ctx, sat.name, sat.online ? "Online" : away, sat.online ? "ok" : "wait");
    const system = sat.os_version || SYSTEMS[sat.os] || sat.os || "macOS";
    const builds = Array.isArray(sat.operations) ? sat.operations.map((name) => name.replaceAll("_", " ")).join(", ") : "";
    card.append(
      ctx.make("div", "bots-item-meta", `${system} on ${PROCESSORS[sat.arch] || sat.arch || "arm64"}, ${sat.busy || 0} at work`),
      ctx.make("div", "bots-item-meta", builds ? `It can do: ${builds}` : "No build tools were found on it"),
    );
    return card;
  }

  function renderSatellitesSection(ctx, data) {
    return makeSection(ctx, "Macs for builds", (data.satellites || []).map((sat) => macCard(ctx, sat)), {
      empty: "Build for macOS and iOS on a Mac that is reached over Tailscale.",
      add: ["Connect a Mac", "quiet", () => openConnectMacSheet(ctx)],
    });
  }

  // ---- The four sheets that Home has as well ---------------------------------------------------

  function openNewPortalSheet(ctx, discoveredPorts) {
    const form = ctx.make("form", "bots-form");
    const nameIn = ctx.make("input", "bots-input");
    nameIn.placeholder = "Preview name (e.g. Checkout App)";
    nameIn.required = true;
    const portIn = ctx.make("input", "bots-input");
    portIn.type = "number";
    portIn.min = "1024";
    portIn.max = "65535";
    portIn.placeholder = "Local dev port (e.g. 3000 or 5173)";
    portIn.required = true;
    const pillsRow = ctx.make("div", "bots-item-actions");
    for (const p of discoveredPorts || []) {
      pillsRow.append(
        ctx.button(`:${p.port}`, "quiet", () => {
          portIn.value = String(p.port);
          if (!nameIn.value.trim()) nameIn.value = `Dev :${p.port}`;
        }),
      );
    }
    const errEl = ctx.make("div", "bots-error");
    errEl.hidden = true;
    const submit = ctx.button("Open preview link", "primary");
    submit.type = "submit";
    form.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      errEl.hidden = true;
      try {
        const botId = await resolveBotId(ctx);
        if (!botId) throw new Error("Could not set up the project assistant.");
        await ctx.api("POST", `/api/bots/${ctx.enc(botId)}/portals`, {
          name: nameIn.value.trim(),
          target_port: Number(portIn.value),
        });
        ctx.closeSheet();
        await (ctx.refreshAll ? ctx.refreshAll() : ctx.refresh());
      } catch (err) {
        errEl.textContent = err.message;
        errEl.hidden = false;
      }
    });
    form.append(nameIn, portIn);
    if (pillsRow.childNodes.length) {
      form.append(ctx.make("div", "bots-item-meta", "Detected listening ports:"), pillsRow);
    }
    form.append(errEl, submit);
    ctx.openSheet("New preview link", form);
  }

  function openNewBoxSheet(ctx) {
    const form = ctx.make("form", "bots-form");
    const nameIn = ctx.make("input", "bots-input");
    nameIn.placeholder = "App name (e.g. On-Call Wiki)";
    nameIn.required = true;
    const slugIn = ctx.make("input", "bots-input");
    slugIn.placeholder = "URL slug (e.g. oncall-wiki → /box/oncall-wiki/)";
    slugIn.required = true;
    const cmdIn = ctx.make("input", "bots-input");
    cmdIn.placeholder = "Start command (uses $PORT, e.g. python3 -m http.server $PORT)";
    cmdIn.required = true;
    const dirIn = ctx.make("input", "bots-input");
    dirIn.placeholder = "Working directory (blank = project root)";
    const errEl = ctx.make("div", "bots-error");
    errEl.hidden = true;
    const submit = ctx.button("Create and start app", "primary");
    submit.type = "submit";
    form.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      errEl.hidden = true;
      try {
        const botId = await resolveBotId(ctx);
        if (!botId) throw new Error("Could not set up the project assistant.");
        await ctx.api("POST", `/api/bots/${ctx.enc(botId)}/boxes`, {
          name: nameIn.value.trim(),
          slug: slugIn.value.trim(),
          command: cmdIn.value.trim(),
          workdir: dirIn.value.trim() || undefined,
          auto_start: true,
        });
        ctx.closeSheet();
        await (ctx.refreshAll ? ctx.refreshAll() : ctx.refresh());
      } catch (err) {
        errEl.textContent = err.message;
        errEl.hidden = false;
      }
    });
    form.append(nameIn, slugIn, cmdIn, dirIn, errEl, submit);
    ctx.openSheet("New always-on app", form);
  }

  function openBoxEditSheet(ctx, box) {
    const form = ctx.make("form", "bots-form");
    const area = ctx.make("textarea", "bots-input");
    area.rows = 3;
    area.placeholder = `Tell ${box.bot_name} how to update ${box.name}…`;
    const actions = ctx.make("div", "bots-item-actions");
    const send = ctx.button("Send Edit to Bot", "primary");
    send.type = "submit";
    actions.append(send);
    attachVoiceButton(actions, area);
    form.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      const instruction = area.value.trim();
      if (!instruction) return;
      await ctx.act(send, async () => {
        await ctx.api("POST", `/api/bots/cloud/boxes/${ctx.enc(box.slug)}/edit`, { instruction });
        ctx.closeSheet();
        ctx.selectBot?.(box.bot_id);
        await ctx.refreshAll();
      });
    });
    form.append(area, actions);
    ctx.openSheet(`Edit ${box.name} by Chat`, form);
  }

  async function openConnectMacSheet(ctx) {
    const minted = await ctx.api("POST", "/api/bots/cloud/satellites/token", {
      name: "mac-mini",
      ttl_secs: 1800,
    });
    const body = ctx.make("div", "bots-form");
    body.append(
      ctx.make("div", "bots-item-body", "Run this one-time command on your Mac Mini (connected to Tailscale) to connect it as a macOS/iOS build machine:"),
      panels.codeBlock(ctx.make, minted.command, false),
    );
    ctx.openSheet("Connect a Mac mini for builds", body, true);
  }

  panels.cloud = {
    live: true,
    global: true,
    async load(ctx) {
      const [home, portsRes] = await Promise.all([
        ctx.api("GET", "/api/bots/cloud/home"),
        ctx.api("GET", "/api/bots/cloud/ports").catch(() => ({ ports: [] })),
      ]);
      return { home, ports: portsRes.ports || [] };
    },
    render(ctx, payload) {
      const root = ctx.make("div", "bots-cloud-view");
      root.append(
        renderRebotCard(ctx, payload.home),
        ...renderNeedsSection(ctx, payload.home),
        labsOnly(renderPortalsSection(ctx, payload.home, payload.ports)),
        renderBoxesSection(ctx, payload.home),
        renderSatellitesSection(ctx, payload.home),
      );
      return root;
    },
  };
})();

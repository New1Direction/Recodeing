"use strict";
// Cloud control room panel (Rebot Home, Push-to-Talk Voice, Live Portals with
// Tap-to-Comment, 1-Click Always-On Boxes, and Mac Mini / Remote orbd-runner Satellites).
// Registers into RecodeBotsPanels using pure DOM nodes only.
(() => {
  const panels = (globalThis.RecodeBotsPanels = globalThis.RecodeBotsPanels || {});

  function withToken(url, token) {
    if (!token) return url;
    const sep = url.includes("?") ? "&" : "?";
    return `${url}${sep}token=${encodeURIComponent(token)}`;
  }

  function speakText(text) {
    if (!("speechSynthesis" in window) || !text) return false;
    try {
      window.speechSynthesis.cancel();
      const utt = new SpeechSynthesisUtterance(text);
      utt.rate = 1.05;
      window.speechSynthesis.speak(utt);
      return true;
    } catch {
      return false;
    }
  }

  function attachVoiceButton(container, input, onResult) {
    const SpeechRec = window.SpeechRecognition || window.webkitSpeechRecognition;
    if (!SpeechRec) return null;
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "button quiet bots-voice-btn";
    btn.textContent = "Voice";
    btn.title = "Dictate with your microphone";
    let activeRec = null;
    btn.addEventListener("click", () => {
      if (activeRec) {
        try { activeRec.stop(); } catch {}
        activeRec = null;
        btn.classList.remove("is-listening");
        btn.textContent = "Voice";
        return;
      }
      const rec = new SpeechRec();
      rec.lang = navigator.language || "en-US";
      rec.interimResults = true;
      rec.continuous = false;
      activeRec = rec;
      btn.classList.add("is-listening");
      btn.textContent = "Listening…";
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
      const done = () => {
        activeRec = null;
        btn.classList.remove("is-listening");
        btn.textContent = "Voice";
      };
      rec.onend = done;
      rec.onerror = done;
      try {
        rec.start();
      } catch {
        done();
      }
    });
    container.prepend(btn);
    return btn;
  }

  // Enhance the existing Bots chat composer with push-to-talk Voice.
  panels.enhanceComposer = (actionsEl, inputEl, _formEl, syncSend) => {
    attachVoiceButton(actionsEl, inputEl, () => {
      if (syncSend) syncSend();
    });
  };

  // Marks an element as part of a labs feature: hidden until the labs switch is on (labs.js).
  const labsOnly = (el) => { el.dataset.labs = ""; return el; };

  function makeCard(ctx, title, badgeText, badgeTone) {
    const card = ctx.make("article", "bots-item");
    const top = ctx.make("div", "bots-item-top");
    top.append(ctx.make("div", "bots-item-title", title));
    if (badgeText) top.append(ctx.pill(badgeText, badgeTone));
    card.append(top);
    return card;
  }

  async function resolveBotId(ctx) {
    if (ctx.botId) return ctx.botId;
    const res = await ctx.api("POST", "/api/bots/cloud/ensure-bot", {});
    return res?.bot?.id || null;
  }

  function renderRebotCard(ctx, data) {
    const counts = data.counts || {};
    const needsCount = (counts.needs_you || 0) + (counts.staged_promote || 0);
    const card = makeCard(ctx, "What needs me?", `${needsCount} waiting`, needsCount > 0 ? "wait" : "ok");
    const stats = ctx.make("div", "bots-cloud-stats");
    const statItems = [
      { label: "Needs you", value: needsCount, cls: needsCount > 0 ? "is-alert" : "" },
      { label: "Working", value: counts.working || 0, cls: (counts.working || 0) > 0 ? "is-live" : "" },
      { label: "Preview links", value: counts.portals || 0, cls: (counts.portals || 0) > 0 ? "is-live" : "" },
      { label: "Always-on apps", value: counts.boxes_running || 0, cls: (counts.boxes_running || 0) > 0 ? "is-live" : "" },
    ];
    for (const st of statItems) {
      const box = ctx.make("div", `bots-cloud-stat${st.cls ? ` ${st.cls}` : ""}`);
      box.append(ctx.make("strong", null, String(st.value)), ctx.make("span", null, st.label));
      stats.append(box);
    }
    const summary = ctx.make("div", "bots-item-body", data.summary || "All quiet.");
    const replyEl = ctx.make("div", "bots-item-meta");
    const form = ctx.make("form", "bots-puck-form");
    const input = ctx.make("input", "bots-input");
    input.type = "text";
    input.placeholder = 'Ask Rebot ("what needs me?") or dictate a task…';
    const actions = ctx.make("div", "bots-item-actions");
    const askBtn = ctx.button("Send", "primary");
    askBtn.type = "submit";
    const speakBtn = ctx.button("Brief me", "quiet", () => speakText(data.summary));
    actions.append(askBtn, speakBtn);
    attachVoiceButton(actions, input, () => form.requestSubmit());
    form.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      const text = input.value.trim();
      if (!text) return;
      await ctx.act(askBtn, async () => {
        const res = await ctx.api("POST", "/api/bots/cloud/rebot", {
          text,
          bot_id: ctx.botId || undefined,
        });
        replyEl.textContent = res.reply || "Done.";
        input.value = "";
        if (!res.handled_locally) await ctx.refreshAll();
        else await ctx.refresh();
      });
    });
    form.append(input, actions);
    card.append(stats, summary, form, replyEl);
    return card;
  }

  function renderNeedsSection(ctx, data) {
    const wrap = ctx.make("section", "bots-cloud-sec");
    wrap.append(ctx.make("h3", "bots-section-title", "Needs you now"));
    const items = data.needs_you || [];
    const staged = (data.releases || []).filter((r) => r.state === "awaiting_promote");
    if (!items.length && !staged.length) {
      wrap.append(ctx.make("div", "bots-item-meta", "Nothing waiting on your approval right now."));
      return wrap;
    }
    for (const rel of staged) {
      const card = makeCard(ctx, `${rel.bot_name} · Staged Preview`, "Ready to Ship", "wait");
      const actions = ctx.make("div", "bots-item-actions");
      if (rel.staged_url) {
        const link = ctx.make("a", "button quiet", "Open Preview");
        link.href = rel.staged_url;
        link.target = "_blank";
        link.rel = "noopener noreferrer";
        actions.append(link);
      }
      actions.append(
        ctx.button("Promote to Prod", "primary", (btn) =>
          ctx.act(btn, async () => {
            await ctx.api("POST", `/api/bots/${ctx.enc(rel.bot_id)}/releases/${ctx.enc(rel.id)}/promote`, {});
            await ctx.refreshAll();
          }),
        ),
      );
      card.append(actions);
      wrap.append(card);
    }
    for (const item of items) {
      const card = makeCard(ctx, `${item.bot_name} · ${item.title}`, item.kind, "wait");
      if (item.body) card.append(ctx.make("div", "bots-item-body", item.body.slice(0, 220)));
      const actions = ctx.make("div", "bots-item-actions");
      actions.append(
        ctx.button("Open Bot", "quiet", () => ctx.selectBot?.(item.bot_id)),
      );
      card.append(actions);
      wrap.append(card);
    }
    return wrap;
  }

  function renderPortalsSection(ctx, data, discoveredPorts) {
    const wrap = ctx.make("section", "bots-cloud-sec");
    const head = ctx.make("div", "bots-item-top");
    head.append(ctx.make("h3", "bots-section-title", "Preview links (tap to comment)"));
    head.append(
      ctx.button("+ New preview link", "quiet", () => openNewPortalSheet(ctx, discoveredPorts)),
    );
    wrap.append(head);
    const portals = data.portals || [];
    const token = ctx.getToken ? ctx.getToken() : "";
    if (!portals.length) {
      wrap.append(
        ctx.make(
          "div",
          "bots-item-meta",
          "Expose any dev server port on this box over Tailscale HTTPS with a tap-to-comment overlay.",
        ),
      );
      return wrap;
    }
    for (const p of portals) {
      const card = makeCard(ctx, `${p.name} (:${p.target_port})`, p.bot_name, "run");
      const actions = ctx.make("div", "bots-item-actions");
      const openLink = ctx.make("a", "button primary", "Open & Comment");
      openLink.href = withToken(p.url, token);
      openLink.target = "_blank";
      openLink.rel = "noopener noreferrer";
      const stopBtn = ctx.button("Stop", "quiet", (btn) =>
        ctx.act(btn, async () => {
          await ctx.api("POST", `/api/bots/${ctx.enc(p.bot_id)}/portals/${ctx.enc(p.id)}/stop`, {});
          await ctx.refresh();
        }),
      );
      actions.append(openLink, stopBtn);
      card.append(actions);
      wrap.append(card);
    }
    return wrap;
  }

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

  function renderBoxesSection(ctx, data) {
    const wrap = ctx.make("section", "bots-cloud-sec");
    const head = ctx.make("div", "bots-item-top");
    head.append(ctx.make("h3", "bots-section-title", "Always-on apps"));
    head.append(ctx.button("+ New app", "quiet", () => openNewBoxSheet(ctx)));
    wrap.append(head);
    const boxes = data.boxes || [];
    const token = ctx.getToken ? ctx.getToken() : "";
    if (!boxes.length) {
      wrap.append(
        ctx.make(
          "div",
          "bots-item-meta",
          "Host persistent internal tools (wikis, dashboards, APIs) on this server with a live Bot attached to edit them by chat.",
        ),
      );
      return wrap;
    }
    for (const b of boxes) {
      const tone = b.state === "running" ? (b.last_health_ok === false ? "wait" : "ok") : b.state === "failed" ? "bad" : null;
      const card = makeCard(ctx, `${b.name} (/box/${b.slug}/)`, b.state, tone);
      card.append(ctx.make("div", "bots-item-meta", `Bot: ${b.bot_name} · :${b.port} · ${b.command}`));
      const actions = ctx.make("div", "bots-item-actions");
      if (b.state === "running") {
        const openLink = ctx.make("a", "button primary", "Open");
        openLink.href = withToken(b.url, token);
        openLink.target = "_blank";
        openLink.rel = "noopener noreferrer";
        actions.append(openLink);
      }
      actions.append(
        ctx.button("Edit by Chat", "quiet", () => openBoxEditSheet(ctx, b)),
        ctx.button(b.state === "running" ? "Restart" : "Start", "quiet", (btn) =>
          ctx.act(btn, async () => {
            const op = b.state === "running" ? "restart" : "start";
            await ctx.api("POST", `/api/bots/cloud/boxes/${ctx.enc(b.slug)}/${op}`, {});
            await ctx.refresh();
          }),
        ),
      );
      if (b.state === "running") {
        actions.append(
          ctx.button("Stop", "quiet", (btn) =>
            ctx.act(btn, async () => {
              await ctx.api("POST", `/api/bots/cloud/boxes/${ctx.enc(b.slug)}/stop`, {});
              await ctx.refresh();
            }),
          ),
        );
      }
      actions.append(
        ctx.button("Health", "quiet", (btn) =>
          ctx.act(btn, async () => {
            await ctx.api("POST", `/api/bots/cloud/boxes/${ctx.enc(b.slug)}/health`, {});
            await ctx.refresh();
          }),
        ),
        ctx.button("Logs", "quiet", async () => {
          const res = await ctx.api("GET", `/api/bots/cloud/boxes/${ctx.enc(b.slug)}/logs`);
          ctx.openSheet(`App logs · ${b.name}`, panels.codeBlock(ctx.make, res.logs || "(no logs yet)", false), true);
        }),
      );
      card.append(actions);
      wrap.append(card);
    }
    return wrap;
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

  function renderSatellitesSection(ctx, data, satInfo) {
    const wrap = ctx.make("section", "bots-cloud-sec");
    const head = ctx.make("div", "bots-item-top");
    head.append(ctx.make("h3", "bots-section-title", "Macs and remote machines for builds"));
    head.append(
      ctx.button("+ Enroll Mac Mini", "quiet", async (btn) => {
        await ctx.act(btn, async () => {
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
        });
      }),
    );
    wrap.append(head);
    const sats = data.satellites || [];
    if (!sats.length) {
      wrap.append(
        ctx.make(
          "div",
          "bots-item-meta",
          `No build machines connected yet${satInfo?.control_url ? ` · runnerd control: ${satInfo.control_url}` : ""}. Click "+ Enroll Mac Mini" to connect macOS/Xcode builds over Tailscale.`,
        ),
      );
      return wrap;
    }
    for (const sat of sats) {
      const card = makeCard(
        ctx,
        `${sat.name} (${sat.os || "?"}/${sat.arch || "?"})`,
        sat.online ? "Online" : sat.state || "Offline",
        sat.online ? "ok" : "wait",
      );
      const ops = Array.isArray(sat.operations) ? sat.operations.join(", ") : "";
      card.append(ctx.make("div", "bots-item-meta", `${sat.os_version || ""} · ops: ${ops || "none"} · busy: ${sat.busy || 0}`));
      wrap.append(card);
    }
    return wrap;
  }

  panels.cloud = {
    live: true,
    global: true,
    async load(ctx) {
      const [home, portsRes, satInfo] = await Promise.all([
        ctx.api("GET", "/api/bots/cloud/home"),
        ctx.api("GET", "/api/bots/cloud/ports").catch(() => ({ ports: [] })),
        ctx.api("GET", "/api/bots/cloud/satellites").catch(() => ({})),
      ]);
      return { home, ports: portsRes.ports || [], satInfo };
    },
    render(ctx, payload) {
      const root = ctx.make("div", "bots-cloud-view");
      root.append(
        renderRebotCard(ctx, payload.home),
        renderNeedsSection(ctx, payload.home),
        labsOnly(renderPortalsSection(ctx, payload.home, payload.ports)),
        renderBoxesSection(ctx, payload.home),
        renderSatellitesSection(ctx, payload.home, payload.satInfo),
      );
      return root;
    },
  };
})();

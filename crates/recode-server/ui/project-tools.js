"use strict";
// v1 extensions contribute draft commands. Never evaluate a project file as code.
(() => {
  const commands = new Map();
  const key = "recode.project.commands.v1";
  function validate(value) {
    if (value?.version !== 1 || !/^[a-z][a-z0-9-]{0,47}$/.test(value.id) ||
        typeof value.id !== "string" || typeof value.label !== "string" ||
        !value.label.trim() || value.label.length > 60 || typeof value.prompt !== "string" ||
        !value.prompt.trim() || value.prompt.length > 4000) {
      throw new Error("Expected a v1 command with an id, label and prompt.");
    }
    return Object.freeze({ version: 1, id: value.id, label: value.label, prompt: value.prompt });
  }
  function register(value) {
    const item = validate(value);
    if (commands.has(item.id)) throw new Error("Command already registered.");
    commands.set(item.id, item);
    return () => { if (commands.get(item.id) === item) commands.delete(item.id); };
  }
  const list = () => Array.from(commands.values());
  globalThis.RecodeExtensions = Object.freeze({ version: 1, register, list });
  try {
    for (const item of JSON.parse(sessionStorage.getItem(key) || "[]")) register(item);
  } catch { /* The tab may have storage disabled. */ }

  function button(label, action) {
    const node = document.createElement("button");
    node.type = "button";
    node.className = "button quiet btn-xs";
    node.textContent = label;
    node.onclick = action;
    return node;
  }

  function pick(accept, callback) {
    const file = document.createElement("input");
    file.type = "file";
    file.accept = accept;
    file.onchange = async () => {
      if (!file.files.length) return;
      try { await callback(file.files[0]); }
      catch (e) { window.alert(e.message); }
    };
    file.click();
  }

  function mount(host, area) {
    const row = document.createElement("div");
    row.className = "rebot-card-actions";
    host.append(row);
    function save() {
      render();
      try { sessionStorage.setItem(key, JSON.stringify(list())); }
      catch { window.alert("Commands will be lost on reload."); }
    }
    function render() {
      row.replaceChildren(button("Import command", () => pick(".json", async file => {
        if (file.size > 32768 || commands.size >= 24) throw new Error("Limit of 24 commands, 32 KB each.");
        register(JSON.parse(await file.text()));
        save();
      })));
      for (const item of list()) {
        row.append(button(item.label, () => {
          area.value = [area.value, item.prompt].filter(Boolean).join("\n");
          area.dispatchEvent(new Event("input", { bubbles: true }));
          area.focus();
        }), button("Remove " + item.id, () => { commands.delete(item.id); save(); }));
      }
    }
    render();
  }
  let panels = null;
  function loadPanels() {
    return panels ||= new Promise((resolve, reject) => {
      const style = Object.assign(document.createElement("link"), { rel: "stylesheet", href: "/panels.css" });
      const script = Object.assign(document.createElement("script"), { src: "/panels.js", onload: resolve });
      script.onerror = () => { panels = null; script.remove(); reject(new Error("panels.js did not load")); };
      document.head.append(style, script);
    });
  }

  // Draws Home anew around the panels, which stay where they are: a frame that is moved starts again.
  // They come after what needs the person, and before the shortcuts and lists.
  function placeHome(view, shell, deps) {
    const parts = Array.from(shell.children);
    const at = parts.findIndex(node => node.classList.contains("rebot-starters"));
    const rest = document.createElement("div");
    rest.className = "rebot-shell is-rest";
    rest.append(...(at < 0 ? [] : parts.slice(at)));
    const drawn = Array.from(view.children).filter(node => node.classList.contains("rebot-shell"));
    if (drawn.length) { drawn[0].replaceWith(shell); drawn[1].replaceWith(rest); return; }
    const slot = document.createElement("section");
    slot.className = "home-panels";
    slot.id = "home-panels";
    slot.setAttribute("aria-label", "Panels");
    view.replaceChildren(shell, slot, rest);
    loadPanels().then(() => globalThis.RecodePanels.mount(slot, deps))
      .catch(error => { slot.textContent = `Panels did not open: ${error.message}`; });
  }

  async function launchTeam(args, ui) {
    const here = globalThis.stayHere?.() ?? ((run) => run());
    const api = await ensureSwarmsLoaded().catch((error) => {
      showMagicToast("Swarms did not open", error.message, "error");
      return null;
    });
    if (api?.launchFromChat) {
      try {
        const launched = await api.launchFromChat(args);
        if (launched?.coordinatorPrompt) {
          await here(() => submitPromptText(launched.coordinatorPrompt));
        }
      } catch (error) {
        // The server may already have created the team. Never retry a write automatically.
        showMagicToast("Check Swarms before retrying", error.message, "error");
        here(() => {
          if (ui.prompt.value) return;
          ui.prompt.value = "/swarm " + args;
          ui.prompt.dispatchEvent?.(new Event("input", { bubbles: true }));
        });
      }
    }
  }

  function createBoard({api, refreshHome, isHomeOpen, jumpTo, make, makePanel, makeCard, btn, pill, extLink}) {
    let watching = false, prStatus = null, nextCheck = 0, watchId = 0;
    async function checkBranch() {
      if (!watching || Date.now() < nextCheck) return;
      const id = ++watchId;
      nextCheck = Date.now() + 60000;
      const result = await api("GET", "/api/changes/pr-status").catch(() => null);
      if (id !== watchId) return;
      const failures = failedChecks(result?.pr);
      if (failures.length && JSON.stringify(failures) !== JSON.stringify(failedChecks(prStatus?.pr))) {
        if (typeof showMagicToast === "function") showMagicToast("CI failed", failures.map(c => c.name).join(", "), "error");
      }
      prStatus = result || { error: true };
      if (isHomeOpen() && !document.activeElement?.classList?.contains("rebot-prompt-area")) void refreshHome();
    }

    function showBotTab(tab) {
      globalThis.RecodeBots?.requestTab?.(tab);
      jumpTo("nav-bots");
    }

    function failedChecks(pr) {
      return (pr?.checks || []).filter(c => /^(FAILURE|ERROR|TIMED_OUT|CANCELLED|ACTION_REQUIRED)$/i.test(c.conclusion || c.state));
    }

    function openRun(item) {
      jumpTo("nav-walkaway");
      void globalThis.RecodeWalkAway?.ensureLoaded().then(() => globalThis.RecodeWalkAwayApp?.selectRun(item.id, true));
    }

    function projectBoard(shell, data) {
      const { sec, list } = makePanel("project-board", "Project board",
        btn("Schedules", "button quiet btn-xs", () => showBotTab("settings")), true);
      const rows = [];
      for (const [label, items, open] of [
        ["Swarm", data.teams, (item) => {
          jumpTo("nav-swarms");
          void ensureSwarmsLoaded().then(api => api.selectSwarm(item.id));
        }],
        ["Remote", data.remote, () => globalThis.RecodeOrbFleet?.open?.("", "orbs")],
        ["Walk Away", data.runs, openRun],
      ]) {
        if (!Array.isArray(items)) {
          list.append(make("div", "rebot-card-meta", label + " status unavailable"));
          continue;
        }
        for (const item of items) {
          const status = String(item.state || item.status || "unknown").toLowerCase();
          const active = ["running","provisioning","resumed","queued","fuse_blown","waiting"].includes(status) || item.working_count > 0;
          rows.push({ active, card: makeCard(item.title || item.prompt || item.id, status,
            active ? "run" : "", label + (item.branch ? " · " + item.branch : ""),
            [btn("Open " + label, "button quiet btn-xs", () => open(item))]) });
        }
      }
      rows.sort((a,b) => Number(b.active) - Number(a.active));
      const more = make("details");
      for (const [i,row] of rows.entries()) {
        if (i < 5 || row.active) list.append(row.card);
        else more.append(row.card);
      }
      if (more.childElementCount) {
        more.prepend(make("summary", null, "Earlier work"));
        list.append(more);
      }
      if (!rows.length) list.append(make("div","rebot-card-meta","Give the coordinator a goal to start a team."));
      const pr = prStatus?.pr;
      const checks = pr?.checks || [];
      const failed = failedChecks(pr);
      const summary = pr ? [pr.state, pr.review, ...checks.map(c => c.name + " · " + (c.conclusion || c.state || "unknown"))].filter(Boolean).join(" / ")
        : !watching ? "Poll this branch through GitHub CLI every minute while this tab is open."
        : !prStatus ? "Checking…" : !prStatus.gh_available ? "Check GitHub CLI and repository access." : "No pull request found or lookup failed.";
      list.append(makeCard(pr ? "#" + pr.number + " " + pr.title : "Pull requests & CI",
        failed.length ? failed.length + " failed" : watching ? "Watching" : "Off", failed.length ? "wait" : "", summary,
        [btn(watching ? "Stop watching" : "Watch branch", "button quiet btn-xs", () => {
          watching = !watching;
          watchId++;
          prStatus = null;
          nextCheck = 0;
          void checkBranch();
          void refreshHome();
        })]));
      shell.append(sec);
    }

    setInterval(checkBranch, 10000);
    function render(shell, data, { cloudMode, home, needsCount, fieldPending, reviews, pending, inbox, trippedRuns }) {
      if (!cloudMode && !data.inbox) shell.append(make("div", "rebot-card-meta", "Bot inbox unavailable"));
      if (needsCount > 0) {
        const { sec, list } = makePanel("rebot-sec-needs", "Needs your decision", pill(`${needsCount} waiting`, "wait"), true);
        if (fieldPending) list.append(makeCard("Browser tool approval", "Field", "wait", null,
          [btn("Review tool", "button primary btn-xs", () => jumpTo("nav-field"))]));
        for (const thread of reviews) list.append(makeCard(thread.title || thread.id, "Worktree", "wait",
          thread.status === "verified_ready" ? "Ready to merge" : "Review findings",
          [btn("Review thread", "button primary btn-xs", () => jumpTo("nav-sessions"))]));
        if (pending) list.append(makeCard(document.getElementById("question-title")?.textContent || "Agent question",
          "Chat", "wait", null, [btn("Review", "button primary btn-xs", () => jumpTo("nav-session"))]));
        for (const entry of inbox) list.append(makeCard(entry.item.title, entry.bot_name, "wait", entry.item.kind,
          [btn("Review & Answer", "button primary btn-xs", () => showBotTab("inbox"))]));
        for (const r of trippedRuns) {
          list.append(makeCard(
            r.title || r.prompt || r.id, "Spend fuse tripped", "wait",
            "Walk Away paused cleanly at your hard spend cap.",
            [btn("Inspect & Bump Cap", "button primary btn-xs", () => openRun(r))],
          ));
        }
        for (const rel of (home.releases || []).filter((r) => r.state === "awaiting_promote")) {
          const acts = [];
          if (rel.staged_url) acts.push(extLink("Open Preview", rel.staged_url, "button quiet btn-xs"));
          acts.push(btn("Promote to Prod", "button primary btn-xs", async (b) => {
            b.disabled = true;
            try {
              await api("POST", `/api/bots/${encodeURIComponent(rel.bot_id)}/releases/${encodeURIComponent(rel.id)}/promote`, {});
              await refreshHome();
            } finally { b.disabled = false; }
          }));
          list.append(makeCard(`${rel.bot_name} · Staged Preview`, "Ready to ship", "wait", null, acts));
        }
        for (const item of home.needs_you || []) {
          list.append(makeCard(
            `${item.bot_name} · ${item.title}`, item.kind || "question", "wait",
            item.body ? String(item.body).slice(0, 220) : null,
            [btn("Review & Answer", "button primary btn-xs", () => showBotTab("inbox"))],
          ));
        }
        shell.append(sec);
      }

      projectBoard(shell, data);
    }
    return { render };
  }

  globalThis.RecodeProjectTools = { mount, createBoard, launchTeam, placeHome };

  async function annotate(file) {
    if (!["image/png","image/jpeg","image/webp"].includes(file.type) || file.size > 16000000)
      throw new Error("Choose a PNG, JPEG or WebP up to 16 MB.");
    const image = await createImageBitmap(file);
    const scale = Math.min(1, 2048 / Math.max(image.width, image.height));
    const canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.round(image.width * scale));
    canvas.height = Math.max(1, Math.round(image.height * scale));
    const ctx = canvas.getContext("2d");
    const dialog = document.createElement("dialog");
    dialog.className = "project-annotation";
    dialog.setAttribute("aria-label", "Draw on screenshot");
    const paths = [];
    let pointer = null;
    function paint() {
      ctx.clearRect(0, 0, canvas.width, canvas.height);
      ctx.drawImage(image, 0, 0, canvas.width, canvas.height);
      ctx.lineCap = ctx.lineJoin = "round";
      for (const path of paths) {
        ctx.beginPath();
        for (const [x,y] of path) ctx.lineTo(x,y);
        ctx.strokeStyle = "#fff";
        ctx.lineWidth = Math.max(4, canvas.width / 240);
        ctx.stroke();
        ctx.strokeStyle = "#e02c45";
        ctx.lineWidth *= 0.6;
        ctx.stroke();
      }
    }
    function draw(e) {
      if (pointer !== e.pointerId) return;
      const box = canvas.getBoundingClientRect();
      paths.at(-1).push([(e.clientX-box.left)*canvas.width/box.width, (e.clientY-box.top)*canvas.height/box.height]);
      paint();
    }
    canvas.onpointerdown = e => {
      if (pointer !== null || e.button !== 0) return;
      pointer = e.pointerId;
      canvas.setPointerCapture(pointer);
      paths.push([]);
      draw(e);
    };
    canvas.onpointermove = draw;
    canvas.onlostpointercapture = () => { pointer = null; };
    const attach = button("Attach markup", () => {
      attach.disabled = true;
      canvas.toBlob(blob => {
        if (!dialog.open) return;
        if (!blob) { attach.disabled = false; return; }
        attachImageFile(new File([blob], "annotated.png", { type: "image/png" }));
        dialog.close();
      });
    });
    dialog.append(canvas, button("Undo", () => { if (pointer === null) paths.pop(); paint(); }),
      button("Cancel", () => dialog.close()), attach);
    dialog.onclose = () => { image.close(); dialog.remove(); };
    document.body.append(dialog);
    paint();
    dialog.showModal();
  }
  const attach = document.getElementById("composer-attach-btn");
  if (attach && !document.getElementById("composer-annotate")) {
    const annotateButton = button("", () => pick("image/png,image/jpeg,image/webp", annotate));
    annotateButton.id = "composer-annotate";
    annotateButton.className = "plus-choice";
    annotateButton.setAttribute("role", "menuitem");
    annotateButton.title = "Draw on a picture before you attach it";
    const pen = globalThis.rcIcon?.("pen", 16);
    if (pen) annotateButton.append(pen);
    annotateButton.append(Object.assign(document.createElement("span"), { textContent: "Draw on a picture" }));
    attach.after(annotateButton);
  }
})();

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

  /** The person's own commands, after the first steps that everybody gets. `foot` has the button that adds one. */
  function mount(steps, foot, area) {
    const own = document.createElement("span");
    own.className = "home-own-steps";
    steps.append(own);
    function save() {
      render();
      try { sessionStorage.setItem(key, JSON.stringify(list())); }
      catch { window.alert("Commands will be lost on reload."); }
    }
    function render() {
      own.replaceChildren(...list().flatMap((item) => {
        const use = button(item.label, () => {
          area.value = [area.value, item.prompt].filter(Boolean).join("\n");
          area.dispatchEvent(new Event("input", { bubbles: true }));
          area.focus();
        });
        use.className = "suggestion";
        const drop = button("Remove", () => { commands.delete(item.id); save(); });
        drop.className = "pill-btn";
        drop.setAttribute?.("aria-label", `Remove ${item.label}`);
        return [use, drop];
      }));
    }
    const add = button("Import a command…", () => pick(".json", async (file) => {
      if (file.size > 32768 || commands.size >= 24) throw new Error("Limit of 24 commands, 32 KB each.");
      register(JSON.parse(await file.text()));
      save();
    }));
    add.className = "pill-btn";
    add.title = "A prompt of your own as a button here, from a .json file";
    foot.append(add);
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
  // They come after what needs the person and what is in progress, and before the lists.
  function placeHome(view, shell, deps) {
    const parts = Array.from(shell.children);
    const at = parts.findIndex(node => node.classList.contains("home-rest"));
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

  function createBoard({api, refreshHome, isHomeOpen, jumpTo, make, makePanel, makeCard, btn, pill, extLink, row, section, standing}) {
    let watching = false, prStatus = null, nextCheck = 0, watchId = 0;
    async function checkBranch() {
      if (!watching || Date.now() < nextCheck) return;
      const id = ++watchId;
      nextCheck = Date.now() + 60000;
      const result = await api("GET", "/api/changes/pr-status").catch(() => null);
      if (id !== watchId) return;
      const failures = failedChecks(result?.pr);
      if (failures.length && JSON.stringify(failures) !== JSON.stringify(failedChecks(prStatus?.pr))) {
        if (typeof showMagicToast === "function") showMagicToast("A check failed", failures.map(c => c.name).join(", "), "error");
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

    /** The runs, swarms and remote agents of this project, and what could not be read. */
    function workOf(data) {
      const work = [], unread = [];
      for (const [label, many, items, open] of [
        ["Swarm", "the swarms", data.teams, (item) => {
          jumpTo("nav-swarms");
          void ensureSwarmsLoaded().then(api => api.selectSwarm(item.id));
        }],
        ["Remote agent", "the remote agents", data.remote, () => globalThis.RecodeOrbFleet?.open?.("", "orbs")],
        ["Background run", "the background runs", data.runs, openRun],
      ]) {
        if (!Array.isArray(items)) { unread.push(many); continue; }
        for (const item of items) {
          const status = String(item.state || item.status || "unknown").toLowerCase();
          const active = ["running", "provisioning", "resumed", "queued", "waiting"].includes(status) || item.working_count > 0;
          // One that stopped at its limit is among what needs the person.
          if (status === "fuse_blown") continue;
          work.push({ active, line: row({
            title: item.title || item.prompt || item.id, meta: [label, item.branch].filter(Boolean).join(", "),
            side: active && !["queued", "waiting", "provisioning"].includes(status) ? "Working" : standing(status), tone: active ? "run" : "",
          }, () => open(item)) });
        }
      }
      return { work, unread };
    }

    function watchBranch() {
      watching = !watching;
      watchId++;
      prStatus = null;
      nextCheck = 0;
      void checkBranch();
      void refreshHome();
    }

    /** The pull request of this branch, while it is watched. */
    function branchLine() {
      const pr = prStatus?.pr;
      const failed = failedChecks(pr).length;
      const line = make("div", "home-row is-still");
      const known = pr ? [pr.state, pr.review, ...(pr.checks || []).map(c => `${c.name}: ${c.conclusion || c.state || "unknown"}`)].filter(Boolean).join(", ")
        : !prStatus ? "Asking GitHub…" : !prStatus.gh_available ? "GitHub's program gh is not here or not signed in." : "No pull request was found.";
      const end = make("span", "home-row-side", failed ? `${failed} failed` : "Watching");
      if (failed) end.dataset.tone = "bad";
      line.append(make("span", "home-row-title", pr ? `#${pr.number} ${pr.title}` : "Pull request of this branch"),
        make("span", "home-row-meta", known), end, btn("Stop watching", "pill-btn", watchBranch));
      return line;
    }

    /** What is over, below the lists, and at the foot what can be switched on. */
    function renderRest(shell, foot, data) {
      const past = workOf(data).work.filter(({ active }) => !active);
      if (past.length) {
        const more = make("details", "home-past");
        const list = make("div", "home-rows");
        list.append(...past.slice(0, 20).map(({ line }) => line));
        more.append(make("summary", null, `Earlier runs and swarms (${past.length})`), list);
        shell.append(more);
      }
      if (watching) return;
      const watch = btn("Watch this branch's pull request", "pill-btn", watchBranch);
      watch.title = "Asks GitHub every minute, while this page is open, and says when a check fails";
      foot.append(watch);
    }

    setInterval(checkBranch, 10000);
    function render(shell, data, { home, needsCount, fieldPending, reviews, pending, inbox, trippedRuns }) {
      const { work, unread } = workOf(data);
      if (!data.inbox) unread.push("the inbox");
      if (unread.length) {
        const all = unread.length > 1 ? `${unread.slice(0, -1).join(", ")} and ${unread.at(-1)}` : unread[0];
        shell.append(make("p", "home-unread", `Could not read ${all}. This page asks again in a few seconds.`));
      }
      if (needsCount > 0) {
        const lines = [];
        const needs = (title, meta, side, open) => lines.push(row({ title, meta, side, tone: "wait" }, open));
        if (fieldPending) needs("A tool of the browser wants to run", "Browser", "Review", () => jumpTo("nav-field"));
        for (const thread of reviews) {
          needs(thread.title || thread.id, "In a copy of the project", thread.status === "verified_ready" ? "Ready to merge" : "Has findings", () => jumpTo("nav-sessions"));
        }
        if (pending) needs(document.getElementById("question-title")?.textContent || "The agent asks something", "Chat", "Answer", () => jumpTo("nav-session"));
        for (const entry of inbox) needs(entry.item.title, entry.bot_name, "Answer", () => showBotTab("inbox"));
        for (const r of trippedRuns) needs(r.title || r.prompt || r.id, "Background run", standing("fuse_blown"), () => openRun(r));
        for (const item of home.needs_you || []) needs(item.title, item.bot_name, "Answer", () => showBotTab("inbox"));
        const releases = (home.releases || []).filter((r) => r.state === "awaiting_promote").map((rel) => {
          const acts = [];
          if (rel.staged_url) acts.push(extLink("Open preview", rel.staged_url, "button quiet btn-xs"));
          acts.push(btn("Publish", "button primary btn-xs", async (b) => {
            b.disabled = true;
            try {
              await api("POST", `/api/bots/${encodeURIComponent(rel.bot_id)}/releases/${encodeURIComponent(rel.id)}/promote`, {});
              await refreshHome();
            } finally { b.disabled = false; }
          }));
          return makeCard(`${rel.bot_name} has a new version`, "Ready to publish", "wait", null, acts);
        });
        shell.append(section("Needs you", lines), ...releases);
      }
      const now = work.filter(({ active }) => active).map(({ line }) => line);
      if (watching) now.push(branchLine());
      if (now.length) shell.append(section("In progress", now));
    }
    return { render, renderRest };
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

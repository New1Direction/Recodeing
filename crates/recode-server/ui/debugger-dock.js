"use strict";
// What the debugger is made of: its bar, the timeline, the list of steps, the tabs with the details, and how much room each
// of them has. What a press does is up to debugger.js, which makes it.
(() => {
  const Time = globalThis.RecodeDebuggerTime;

  const SPEEDS = [1, 2, 5, 10, 50];
  const KEPT = "recode-debugger";
  /** Below this width the list of steps is one of the tabs. */
  const NARROW = 640;
  const LEAST_HEIGHT = 260;
  /** The height of its bar, and what the list and the details have at least while the person has not divided it. */
  const BAR = 41;
  const LEAST_BELOW = 165;
  /** What always stays below it: the message box, and some lines of the chat. */
  const LEAST_CHAT = 260;
  /** How long the details wait for the next step while many go by, in milliseconds. */
  const CALM = 150;

  /** The tabs: their name, the file and the name of what fills them, and whether it has looks of its own. */
  const TABS = {
    step: ["Step", "debugger-step", "RecodeDebuggerStep"],
    context: ["Context", "debugger-context", "RecodeDebuggerContext"],
    profile: ["Profile", "debugger-profile", "RecodeDebuggerProfile"],
    problems: ["Problems", "debugger-problems", "RecodeDebuggerProblems"],
    branches: ["Branches", "debugger-branches", "RecodeDebuggerBranches", true],
  };

  /** Drawings of 16 by 16. The ones with `true` are filled. */
  const PICTURES = {
    play: ["M5 3.4v9.2l7.6-4.6z", true],
    pause: ["M4.4 3.2h2.5v9.6H4.4zM9.1 3.2h2.5v9.6H9.1z", true],
    back: ["M12 3.8v8.4L6.2 8zM3.6 3.8h1.6v8.4H3.6z", true],
    on: ["M4 3.8v8.4L9.8 8zM10.8 3.8h1.6v8.4h-1.6z", true],
    lastWrong: ["M5.4 4.6L2 8l3.4 3.4M8.6 5.4l5.2 5.2M13.8 5.4l-5.2 5.2"],
    nextWrong: ["M10.6 4.6L14 8l-3.4 3.4M2.2 5.4l5.2 5.2M7.4 5.4l-5.2 5.2"],
    nearer: ["M8 3.6v8.8M3.6 8h8.8"],
    farther: ["M3.6 8h8.8"],
    all: ["M2.6 4v8M13.4 4v8M5 8h6M6.6 6.2L4.8 8l1.8 1.8M9.4 6.2L11.2 8 9.4 9.8"],
    fold: ["M4 9.8L8 5.8l4 4"],
    unfold: ["M4 6.2l4 4 4-4"],
    close: ["M4.2 4.2l7.6 7.6M11.8 4.2l-7.6 7.6"],
  };

  const make = (tag, className, ...content) => {
    const node = document.createElement(tag);
    if (className) node.className = className;
    node.append(...content);
    return node;
  };

  function drawing(tag, facts, ...content) {
    const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
    for (const [name, value] of Object.entries(facts)) node.setAttribute(name, String(value));
    node.append(...content);
    return node;
  }

  function picture(name) {
    const [line, isFull] = PICTURES[name];
    const how = isFull ? { fill: "currentColor" } : { fill: "none", stroke: "currentColor", "stroke-width": 1.5, "stroke-linecap": "round", "stroke-linejoin": "round" };
    return drawing("svg", { width: 16, height: 16, viewBox: "0 0 16 16", "aria-hidden": "true", ...how }, drawing("path", { d: line }));
  }

  function press(className, run, ...content) {
    const button = make("button", className, ...content);
    button.type = "button";
    button.addEventListener("click", run);
    return button;
  }

  /** A button of the bar with a picture. */
  function tool(name, which, keys, run) {
    const button = press("button icon-btn", run, picture(which));
    button.setAttribute("aria-label", name);
    button.title = keys ? `${name} (${keys})` : name;
    return button;
  }

  function putText(node, text) {
    if (node.textContent !== text) node.textContent = text;
  }

  /** Something that is moved with the pointer or the arrow keys to give a part more room. `change(by)` in pixels. */
  function handle(className, name, isUpright, change) {
    const node = make("div", className);
    node.tabIndex = 0;
    node.setAttribute("role", "separator");
    node.setAttribute("aria-label", name);
    node.setAttribute("aria-orientation", isUpright ? "vertical" : "horizontal");
    const place = (event) => (isUpright ? event.clientX : event.clientY);
    node.addEventListener("pointerdown", (event) => {
      if (event.button !== 0) return;
      event.preventDefault();
      node.setPointerCapture?.(event.pointerId);
      let last = place(event);
      const move = (next) => {
        change(place(next) - last);
        last = place(next);
      };
      const end = () => node.removeEventListener("pointermove", move);
      node.addEventListener("pointermove", move);
      node.addEventListener("pointerup", end, { once: true });
      node.addEventListener("pointercancel", end, { once: true });
    });
    node.addEventListener("keydown", (event) => {
      const by = { ArrowUp: -24, ArrowLeft: -24, ArrowDown: 24, ArrowRight: 24 }[event.key];
      if (!by) return;
      event.preventDefault();
      event.stopPropagation();
      change(by);
    });
    return node;
  }

  /** The part of the height that the timeline can have, so that both it and what is below it can be seen. */
  const shareOf = (share) => Math.min(0.8, Math.max(0.15, share));

  /** `does` says what the presses do, and `hands` what the parts in the tabs can do. */
  function dock(does, hands) {
    let settings = { height: 0, lanes: 0, split: 0.42, speed: 1, isFolded: false };
    try {
      settings = { ...settings, ...JSON.parse(localStorage.getItem(KEPT) || "{}") };
    } catch {
      // What cannot be read is as good as nothing.
    }
    const keep = (more) => {
      settings = { ...settings, ...more };
      localStorage.setItem(KEPT, JSON.stringify(settings));
    };
    let seat = null;

    // ---- the bar ----

    const lastWrong = tool("Previous failure", "lastWrong", "[", () => does.toFailure(-1));
    const back = tool("Step back", "back", "←", () => does.step(-1));
    const playing = tool("Play", "play", "Space", does.play);
    const on = tool("Step forward", "on", "→", () => does.step(1));
    const nextWrong = tool("Next failure", "nextWrong", "]", () => does.toFailure(1));
    const speed = press("button icon-btn dbg-speed", (event) => {
      const at = SPEEDS.indexOf(settings.speed) + (event.shiftKey ? -1 : 1);
      keep({ speed: SPEEDS[(at + SPEEDS.length) % SPEEDS.length] });
      does.redraw();
    });
    speed.title = "Speed. With Shift it gets slower";
    const time = make("span", "dbg-time");
    const live = press("button btn-xs dbg-live", does.goLive);
    const note = make("span", "dbg-note");
    const farther = tool("Zoom out", "farther", "-", () => does.zoom(1.6));
    const all = tool("Show all of it", "all", "0", does.showAll);
    const nearer = tool("Zoom in", "nearer", "+", () => does.zoom(1 / 1.6));
    for (const button of [farther, all, nearer]) button.classList.add("is-zoom");
    const fold = tool("Show only the timeline", "fold", "", () => {
      keep({ isFolded: !settings.isFolded });
      sizeUp();
      if (!settings.isFolded && seat) void openTab(seat.tab);
      does.redraw();
    });
    const bar = make("div", "dbg-bar",
      make("div", "dbg-tools", lastWrong, back, playing, on, nextWrong, speed), time, live, note,
      make("div", "dbg-tools dbg-tools-end", farther, all, nearer, fold, tool("Close the debugger", "close", "⌘J", does.close)));
    bar.setAttribute("role", "toolbar");
    bar.setAttribute("aria-label", "Playback");
    const needChat = [lastWrong, nextWrong, playing, farther, all, nearer];

    function drawBar() {
      const { thread, picked, head, isPlaying, isFollowing } = seat ?? {};
      const isThere = Boolean(seat?.isReady && thread.count > 0);
      for (const button of needChat) button.disabled = !isThere;
      back.disabled = !isThere || picked?.id === 1;
      on.disabled = !isThere || picked?.id === thread.count;
      const which = isPlaying ? "pause" : "play";
      if (playing.dataset.now !== which) {
        const name = isPlaying ? "Pause" : "Play";
        playing.dataset.now = which;
        playing.replaceChildren(picture(which));
        playing.setAttribute("aria-label", name);
        playing.title = `${name} (Space)`;
      }
      putText(speed, `${settings.speed}×`);
      speed.setAttribute("aria-label", `Speed, ${settings.speed} times`);
      putText(time, isThere ? Time.timeOfDay(head === null ? thread.now : thread.clock.time(head), 10_000) : "");
      const isRunning = isThere && thread.isOpen;
      live.hidden = !isThere || (!isRunning && isFollowing);
      live.classList.toggle("is-live", isRunning && isFollowing);
      live.setAttribute("aria-pressed", String(isRunning && isFollowing));
      putText(live, isRunning ? (isFollowing ? "Live" : "Go live") : "Latest");
      const said = seat?.isReady ? (seat.error ? `Not up to date: ${seat.error.message}` : thread.isBehind ? "Still reading" : "") : "";
      putText(note, said);
      note.hidden = !said;
      const isBad = isThere && thread.failures > 0;
      const { problems } = tabs;
      if (problems.classList.contains("is-bad") === isBad) return;
      problems.classList.toggle("is-bad", isBad);
      if (isBad) problems.setAttribute("aria-label", "Problems, something failed");
      else problems.removeAttribute("aria-label");
    }

    // ---- what is said when there is nothing to show ----

    const [stateTitle, stateText] = [make("strong"), make("p")];
    const again = press("button btn-xs", does.retry, "Try again");
    const state = make("div", "dbg-state", stateTitle, stateText, again);

    function whyEmpty() {
      if (!seat) return ["Nothing to look at yet", "Send a message, or open a saved chat. What the agent does then shows here, step by step."];
      const { error, isReady, thread } = seat;
      if (isReady) return thread.count === 0 ? ["Nothing has happened yet", "What the agent does shows here, step by step."] : null;
      if (error?.code === "not_saved" || error?.code === "take_not_found") return ["This chat is not saved", "The debugger reads what Recodeing keeps of a chat, and it keeps nothing of this one."];
      return error ? ["This could not be read", error.message] : ["Reading this chat", ""];
    }

    /** Whether there is nothing to look at, and not only nothing yet. */
    const isBare = () => !seat || (seat.isReady ? seat.thread.count === 0 : ["not_saved", "take_not_found"].includes(seat.error?.code));

    /** True when there is something to show. */
    function drawState() {
      const said = whyEmpty();
      state.hidden = !said;
      body.hidden = Boolean(said);
      if (node.classList.contains("is-bare") !== isBare()) sizeUp();
      if (!said) return true;
      putText(stateTitle, said[0]);
      putText(stateText, said[1]);
      again.hidden = !seat?.error;
      return false;
    }

    // ---- the tabs ----

    const parts = {};
    const tabs = {};
    const row = make("div", "wa-tabs dbg-tabs");
    row.setAttribute("role", "tablist");
    row.setAttribute("aria-label", "Details");
    for (const [name, [title]] of Object.entries({ steps: ["Steps"], ...TABS })) {
      const button = press("wa-tab-btn", () => { void openTab(name); }, title);
      button.dataset.tab = name;
      button.setAttribute("role", "tab");
      tabs[name] = button;
      row.append(button);
    }
    row.addEventListener("keydown", (event) => {
      const by = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
      if (!by) return;
      event.preventDefault();
      event.stopPropagation();
      const seen = [...row.children].filter((button) => button.dataset.tab !== "steps" || node.classList.contains("is-narrow"));
      const next = seen[(seen.indexOf(document.activeElement) + by + seen.length) % seen.length];
      next.focus();
      next.click();
    });
    const panel = make("div", "dbg-panel");
    panel.setAttribute("role", "tabpanel");

    let calm = 0;
    let isCalling = false;

    /** Shows the details of what is at hand. While many steps go by, only some of them get theirs. */
    function details() {
      if (settings.isFolded || !seat || !node.isConnected) return;
      if (calm) {
        isCalling = true;
        return;
      }
      parts[seat.tab]?.show(seat);
      calm = setTimeout(() => {
        calm = 0;
        if (!isCalling) return;
        isCalling = false;
        details();
      }, CALM);
    }

    async function openTab(name) {
      if (!seat) return;
      const mine = seat;
      mine.tab = name;
      for (const button of row.children) {
        const isIt = button.dataset.tab === name;
        button.classList.toggle("active", isIt);
        button.setAttribute("aria-selected", String(isIt));
        button.tabIndex = isIt ? 0 : -1;
      }
      below.classList.toggle("is-at-list", name === "steps");
      if (name === "steps") return does.redraw();
      const [title, file, part, hasStyle] = TABS[name];
      panel.setAttribute("aria-label", title);
      if (!parts[name]) {
        try {
          await loadPart(file, { hasStyle });
          parts[name] ??= globalThis[part].tab(hands);
        } catch (error) {
          panel.replaceChildren(make("p", "dbg-none", `This could not be opened. ${error.message}`));
          return;
        }
      }
      if (seat !== mine || mine.tab !== name) return;
      if (panel.firstElementChild !== parts[name].node) panel.replaceChildren(parts[name].node);
      parts[name].show(seat, true);
    }

    // ---- the branch that is looked at in place of the chat ----

    const visited = make("strong", "");
    const visiting = make("div", "dbg-visit", visited, press("button tiny", does.endVisit, "Back to the chat"));
    visiting.hidden = true;

    /** Nobody looks at the chat any more, so the parts need not hear of it. */
    const leave = () => { for (const part of Object.values(parts)) part.leave?.(); };

    // ---- all of it, and how much room it has ----

    const lanes = globalThis.RecodeDebuggerLanes.timeline(does, does.redraw);
    const list = globalThis.RecodeDebuggerList.steps({ pick: does.pick, narrow: does.redraw, fail: does.fail });
    const split = handle("dbg-split", "Width of the list", true, (by) => {
      keep({ split: Math.min(0.7, Math.max(0.2, settings.split + by / Math.max(1, below.clientWidth))) });
      sizeUp();
      does.redraw();
    });
    const below = make("div", "dbg-below", list.node, split, make("section", "dbg-details", row, panel));
    const between = handle("dbg-between", "Height of the timeline", false, (by) => {
      const share = (lanes.node.offsetHeight + by) / Math.max(1, body.clientHeight);
      keep({ lanes: shareOf(share) });
      sizeUp();
      does.redraw();
    });
    const body = make("div", "dbg-body", lanes.node, between, below);
    const grip = handle("dbg-grip", "Height of the debugger", false, (by) => {
      keep({ height: Math.max(LEAST_HEIGHT, node.offsetHeight + by) });
      sizeUp();
      does.redraw();
    });
    const spoken = make("p", "dbg-spoken");
    spoken.setAttribute("role", "status");
    const node = make("section", "dbg", bar, visiting, state, body, grip, spoken);
    node.id = "debugger";
    node.tabIndex = -1;
    node.setAttribute("aria-label", "Debugger");

    function sizeUp() {
      // On a phone the column is as long as the chat.
      const column = Math.min(node.parentElement?.clientHeight || 0, globalThis.innerHeight || Infinity);
      const most = Math.max(LEAST_HEIGHT, column - LEAST_CHAT);
      const height = Math.min(most, Math.max(LEAST_HEIGHT, settings.height || Math.min(680, column / 2)));
      // Without a step it is only as high as what it says.
      node.classList.toggle("is-bare", isBare());
      node.style.height = settings.isFolded || isBare() ? "" : `${Math.round(height)}px`;
      const usual = Math.min(0.46, 1 - LEAST_BELOW / (height - BAR));
      node.style.setProperty("--dbg-lanes", `${(shareOf(settings.lanes || usual) * 100).toFixed(1)}%`);
      below.style.setProperty("--dbg-split", `${(settings.split * 100).toFixed(1)}%`);
      node.classList.toggle("is-folded", settings.isFolded);
      fold.replaceChildren(picture(settings.isFolded ? "unfold" : "fold"));
      fold.setAttribute("aria-label", settings.isFolded ? "Show the steps" : "Show only the timeline");
      fold.setAttribute("aria-expanded", String(!settings.isFolded));
    }

    // What had the keys may be gone once something is drawn anew. Then they go to what stands there now under the same name,
    // or stay with the debugger, so that the next key still steps.
    let held = null;
    const called = (one) => one.getAttribute("aria-label") || (one.closest("label") ?? one).textContent;
    node.addEventListener("focusin", ({ target }) => { held = target; });
    node.addEventListener("focusout", ({ target }) => {
      queueMicrotask(() => { if (held === target && target.isConnected && !node.contains(document.activeElement)) held = null; });
    });
    new MutationObserver(() => {
      if (!held || held.isConnected || !node.isConnected) return;
      const gone = held;
      held = null;
      if (document.activeElement && document.activeElement !== document.body) return;
      const alike = [...node.querySelectorAll(gone.localName)].find((one) => one.className === gone.className && called(one) === called(gone));
      (alike ?? node).focus({ preventScroll: true });
    }).observe(node, { childList: true, subtree: true });

    const isSeen = () => node.isConnected;
    if (typeof ResizeObserver === "function") {
      new ResizeObserver(([{ contentRect }]) => {
        if (!isSeen()) return;
        const isNarrow = contentRect.width > 0 && contentRect.width < NARROW;
        if (node.classList.contains("is-narrow") !== isNarrow) {
          node.classList.toggle("is-narrow", isNarrow);
          if (!isNarrow && seat?.tab === "steps") void openTab("step");
        }
        lanes.refresh();
      }).observe(node);
    }
    // Another theme has other colours, which the drawings do not get by themselves.
    new MutationObserver(() => { if (isSeen()) lanes.refresh(); }).observe(document.documentElement, { attributes: true });
    addEventListener("resize", () => { if (isSeen()) sizeUp(); });

    return {
      node, lanes, list, details, openTab, sizeUp, leave,
      /** Says whose steps are seen when these are not those of the chat below. */
      visit(name) {
        putText(visited, name);
        visiting.hidden = !name;
      },
      get speed() { return settings.speed; },
      get isFolded() { return settings.isFolded; },
      play: playing,
      /** What is shown from now on, or that there is nothing. */
      take(next) {
        if (next !== seat) leave();
        seat = next;
        list.show(seat?.isReady ? seat : null);
      },
      /** Draws the bar. True when there is something to show below it. */
      draw() {
        drawBar();
        return drawState();
      },
      /** Says something for a moment, also to those who only hear the page. */
      say(text) {
        spoken.textContent = "";
        spoken.textContent = text;
        showMagicToast(text, "", "info");
      },
    };
  }

  globalThis.RecodeDebuggerDock = { dock, TABS };
})();

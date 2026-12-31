"use strict";
// The debugger of a chat: what its agent did, when and why, above the chat itself. This file opens and closes it, and holds
// what the person plays and looks at. Nothing that is looked at here is done again: the playhead moves over what was
// recorded, and all that is asked for is read.
(() => {
  /** The chats whose place in the debugger is kept. */
  const SEATS = 8;
  /** A chat that took no longer than this is shown as a whole at first, in microseconds. */
  const SHORT_CHAT = 120_000_000;
  const WRONG = encodeURIComponent(JSON.stringify({ states: ["failed", "unknown"] }));

  let Time;
  let Data;
  /** The parts of the page, made when it is opened for the first time. */
  let dock = null;
  let isOpen = false;
  /** The place in the chat on the screen, or null when that has nothing to show. */
  let seat = null;
  const seats = new Map();
  /** The saved id of the chat on the screen. While another chat gets news, the variables of the page hold that one's. */
  const onScreen = () => stateOf(shown).takeId ?? null;
  /** The branch that is looked at in place of the chat `of`, which stays on the screen: `{ take, name, of }`. */
  let visit = null;
  /** Whose steps are to be seen. */
  function lookedAt() {
    if (visit && visit.of !== onScreen()) visit = null;
    return visit?.take ?? onScreen();
  }

  // ---- what is looked at ------------------------------------------------------------------------

  function seatOf(take) {
    let mine = seats.get(take);
    if (!mine) {
      mine = { take, thread: null, view: null, mode: "all", head: null, picked: null, range: null, against: null, filter: {}, list: null, group: null, tab: "step", isReady: false, isFollowing: false, isUntouched: true, isPlaying: false, error: null };
      mine.thread = Data.threadOf(take, { changed: (what) => heard(mine, what), failed: (error) => wrong(mine, error) });
    }
    seats.delete(take);
    seats.set(take, mine);
    if (seats.size > SEATS) {
      const [first, old] = seats.entries().next().value;
      old.thread.close();
      seats.delete(first);
    }
    return mine;
  }

  const whole = () => ({ from: 0, until: Math.max(Time.NEAREST, seat.thread.clock.length) });

  /** Where to begin: all of a short chat, and of a long one its last turn. */
  function begin(mine) {
    const { thread } = mine;
    mine.isReady = true;
    mine.isFollowing = thread.isOpen;
    if (thread.clock.length <= SHORT_CHAT) return;
    const turn = [...thread.all.events.values()].filter((event) => event.kind === "turn").at(-1);
    if (!turn) return;
    const from = thread.clock.place(turn.start);
    const room = Math.max(Time.NEAREST, thread.clock.length - from);
    mine.view = Time.within(from - room * 0.02, room * 1.02, { from: 0, until: thread.clock.length });
    mine.mode = "end";
  }

  /** Shows the chat `take`, or that there is none. */
  async function show(take, of) {
    if (seat && seat.take !== take) {
      seat.isPlaying = false;
      seat.thread.close();
    }
    seat = take ? seatOf(take) : null;
    const mine = seat;
    dock.visit(visit?.name ?? "");
    letGoOfRow();
    dock.take(mine);
    draw();
    if (!mine) return;
    try {
      const isNew = !mine.isReady;
      if (isNew) {
        await mine.thread.load();
        begin(mine);
      }
      mine.error = null;
      if (mine !== seat || !isOpen) return;
      void mine.thread.follow();
      dock.take(mine);
      // The parts have to be in sight before a step can be brought into it.
      draw();
      if (of) await pickOf(of);
      else if (isNew && !mine.isFollowing) await pickFirst(mine);
      else if (mine.isFollowing) followNewest(mine);
      else if (mine.picked) look(mine.picked, { isQuiet: true });
    } catch (error) {
      wrong(mine, error);
    }
    if (mine !== seat || !isOpen) return;
    draw();
    void dock.openTab(mine.tab);
  }

  /** What is looked at first in a chat that has ended: what went wrong last if that is how it ended, or its last step. */
  async function pickFirst(mine) {
    const { thread } = mine;
    const last = await thread.event(thread.count);
    if (!last || mine !== seat) return;
    const turn = last.kind === "turn" ? last : await thread.event(last.turn ?? 0);
    const found = Time.isBad(turn?.state) ? await failure(mine, -1, thread.count + 1) : null;
    if (mine !== seat) return;
    look(found?.turn === (turn?.id ?? null) ? found : last, { isQuiet: true });
    mine.isUntouched = true;
  }

  /** There is something new in a chat. */
  function heard(mine, { events, isAll }) {
    if (mine !== seat || !isOpen || !mine.isReady) return;
    mine.error = null;
    if (isAll) dock.list.take(null);
    for (const event of events ?? []) dock.list.take(event);
    // As long as nobody looked at a step of their own choice, what begins now is looked at.
    if (mine.isUntouched && mine.thread.isOpen) mine.isFollowing = true;
    if (mine.isFollowing) {
      followNewest(mine);
    } else if (mine.picked) {
      const now = events?.find((event) => event.id === mine.picked.id);
      // A step that has ended has more to say.
      if (now) look(now, { isQuiet: true, isSame: true });
    }
    redraw();
  }

  function wrong(mine, error) {
    mine.error = error;
    if (mine === seat && isOpen) redraw();
  }

  /** While a chat runs and nobody looks at something else, the newest step is the one at hand. */
  async function followNewest(mine) {
    const newest = await mine.thread.event(mine.thread.count).catch(() => null);
    if (!newest || mine !== seat || !mine.isFollowing) return;
    mine.picked = newest;
    mine.head = null;
    dock.list.mark(newest);
    dock.details();
    redraw();
  }

  /** Looks at a step. `isQuiet`: the chat below stays where it is. `isSame`: it is the same step, with more to say. */
  function look(event, { isQuiet = false, isSame = false } = {}) {
    if (!seat || !event) return;
    const { clock } = seat.thread;
    seat.picked = event;
    if (!isSame) {
      Object.assign(seat, { isFollowing: false, isUntouched: false });
      seat.against = null;
      seat.head = clock.place(event.start);
      intoView(event);
      dock.list.mark(event);
      if (!isQuiet) toRow(event);
    }
    dock.details();
    redraw();
  }

  /** The same, by a press of the person: what plays stops there. */
  function pick(event) {
    if (seat) seat.isPlaying = false;
    look(event);
  }

  /** Moves the view just as far as it has to, so that a step is in sight. */
  function intoView(event) {
    const { clock } = seat.thread;
    const view = seat.view ?? whole();
    const [from, until] = [clock.place(event.start), clock.place(event.end ?? seat.thread.now)];
    const room = view.until - view.from;
    const isIn = from >= view.from && from <= view.until;
    if (isIn || seat.mode === "all") return;
    const start = until - from > room || from < view.from ? from - room * 0.1 : until - room * 0.9;
    see(Time.within(start, room, whole()));
  }

  /** The step whose id in the chat is `of`: that of a call, a message or a reply. In older chats several calls can have one
      id, and the row in the chat is the last of them. */
  async function pickOf(of) {
    const mine = seat;
    const { all } = mine.thread;
    const known = all.crowds.length ? [] : [...all.events.values()].filter((event) => event.of === of && event.kind !== "helper");
    known.sort((one, other) => one.by - other.by || other.id - one.id);
    const event = known[0] ?? await mine.thread.ask(`/find?of=${encodeURIComponent(of)}`);
    if (!event?.id || mine !== seat) return false;
    mine.isPlaying = false;
    look(event, { isQuiet: true });
    return true;
  }

  // ---- moving about -----------------------------------------------------------------------------

  /** Shows this part of the time. A view that reaches the end of a chat that runs goes on with it. */
  function see(view) {
    if (!seat) return;
    const all = whole();
    const isAll = view.from <= 0 && view.until >= all.until;
    seat.view = view;
    seat.mode = isAll ? "all" : seat.thread.isOpen && view.until >= all.until ? "end" : "free";
    redraw();
  }

  function zoom(factor) {
    if (!seat?.view) return;
    const { view, head } = seat;
    const isIn = head !== null && head >= view.from && head <= view.until;
    see(Time.zoomed(view, isIn ? head : seat.isFollowing ? view.until : (view.from + view.until) / 2, factor, whole()));
  }

  /** The last place that was asked for while the server looked for the one before. */
  let nextPlace = null;
  let isFinding = false;

  /** Puts the playhead at a place, and looks at what was going on there. */
  async function scrub(place, { isPlaying = false } = {}) {
    const mine = seat;
    if (!mine) return;
    Object.assign(mine, { head: place, isFollowing: false, isUntouched: false, isPlaying });
    redraw();
    const time = Math.round(mine.thread.clock.time(place));
    const sheet = mine.thread.best(mine.view ?? whole());
    const isCrowded = sheet.crowds.some((crowd) => crowd.start <= time && crowd.until >= time - 1_000_000);
    if (!isCrowded) return at(mine, sheet.at(time));
    // Among very many steps only the server knows which one it was. One question at a time, and the last one counts.
    nextPlace = time;
    if (isFinding) return;
    isFinding = true;
    try {
      while (nextPlace !== null) {
        const asked = nextPlace;
        nextPlace = null;
        const event = await mine.thread.ask(`/jump?time=${asked}&to=here`);
        if (mine === seat && !mine.isFollowing) at(mine, event?.id ? event : null);
      }
    } catch (error) {
      wrong(mine, error);
    } finally {
      isFinding = false;
    }
  }

  /** `event` is what was going on at the playhead. */
  function at(mine, event) {
    if (!event || event.id === mine.picked?.id) return;
    mine.picked = event;
    dock.list.mark(event);
    toRow(event);
    dock.details();
    redraw();
  }

  async function step(by) {
    const mine = seat;
    if (!mine) return;
    mine.isPlaying = false;
    const from = mine.picked?.id ?? (by > 0 ? 0 : mine.thread.count + 1);
    const event = await mine.thread.event(Math.min(Math.max(from + by, 1), mine.thread.count));
    if (event && mine === seat) look(event);
  }

  /** The next thing that went wrong, or the one before. A command says the same as the call that ran it, and a turn the same
   *  as what failed in it, so those are passed over. */
  async function failure(mine, by, from) {
    const { thread } = mine;
    for (let id = from; ;) {
      const found = await thread.ask(`/jump?from=${id}&to=${by > 0 ? "next" : "previous"}&filter=${WRONG}`);
      if (!found?.id) return null;
      const call = found.kind === "command" && found.parent ? await thread.event(found.parent) : null;
      const inside = found.kind === "turn" ? await thread.ask(`/jump?from=${found.id}&to=next&filter=${WRONG}`) : null;
      if (!Time.isBad(call?.state) && inside?.turn !== found.id) return found;
      id = found.id;
    }
  }

  async function toFailure(by) {
    const mine = seat;
    if (!mine) return;
    mine.isPlaying = false;
    try {
      const found = await failure(mine, by, mine.picked?.id ?? (by > 0 ? 0 : mine.thread.count + 1));
      if (mine !== seat) return;
      if (found) look(found);
      else dock.say(by > 0 ? "Nothing went wrong after this." : "Nothing went wrong before this.");
    } catch (error) {
      wrong(mine, error);
    }
  }

  /** Goes to the end, and stays there while the chat goes on. */
  function goLive() {
    if (!seat) return;
    Object.assign(seat, { isPlaying: false, isFollowing: true, head: null });
    if (seat.mode !== "all") {
      const { from, until } = seat.view;
      see(Time.within(Infinity, until - from, whole()));
    }
    void followNewest(seat);
  }

  let lastTick = 0;

  function play() {
    if (!seat) return;
    if (seat.isPlaying) {
      seat.isPlaying = false;
      return redraw();
    }
    const end = seat.thread.clock.length;
    const start = seat.head === null || seat.head >= end - 1 ? seat.view?.from ?? 0 : seat.head;
    lastTick = 0;
    void scrub(start, { isPlaying: true });
    requestAnimationFrame(tick);
  }

  function tick(now) {
    const mine = seat;
    if (!isOpen || !mine?.isPlaying) return;
    // After the page was hidden for a while it goes on where it was.
    const passed = lastTick ? Math.min(now - lastTick, 100) : 0;
    lastTick = now;
    const end = mine.thread.clock.length;
    const place = Math.min(end, mine.head + passed * 1000 * dock.speed);
    if (place >= end) {
      void scrub(end);
      return mine.thread.isOpen ? goLive() : undefined;
    }
    const { view } = mine;
    const room = view.until - view.from;
    if (mine.mode !== "all" && (place > view.from + room * 0.85 || place < view.from)) see(Time.within(place - room * 0.5, room, whole()));
    void scrub(place, { isPlaying: true });
    requestAnimationFrame(tick);
  }

  /** Chooses a part of the time, whose totals the profile then shows. */
  function mark(range) {
    if (!seat) return;
    seat.range = range && range.until - range.from > 0 ? range : null;
    dock.details();
    redraw();
  }

  /** Marks the time of a step. What is marked already grows to it, so two steps mark all that is between them. */
  function markStep(event) {
    if (!seat?.isReady || !event) return;
    const { clock, now } = seat.thread;
    const from = clock.place(event.start);
    // What took no time is still a place to begin at.
    const until = Math.max(clock.place(event.end ?? now), from + 1);
    const { range } = seat;
    mark(range ? { from: Math.min(range.from, from), until: Math.max(range.until, until) } : { from, until });
  }

  // ---- the chat below ---------------------------------------------------------------------------

  let markedRow = null;
  /** What was unfolded in the chat to show a row. It is folded again. */
  const unfolded = new Set();

  const rowWith = (of) => {
    const call = toolRowMap.get(of)?.row;
    if (call) return call;
    const id = CSS.escape(of);
    return ui.timeline.querySelector(`[data-reply-id="${id}"]`) ?? ui.timeline.querySelector(`[data-message-id="${id}"]`);
  };

  /** The row of the chat that a step belongs to. What has none of its own is where the step above it is. */
  function rowOf(event) {
    const { thread } = seat;
    let one = event;
    for (let steps = 0; one && steps < 12; steps += 1) {
      const row = one.of ? rowWith(one.of) : null;
      if (row?.isConnected) return row;
      if (one.kind === "request") {
        // A reply without words is only seen by the calls it made.
        const { id } = one;
        const call = [...(thread.sheet ?? thread.all).events.values()].find((other) => other.parent === id && other.of && rowWith(other.of));
        if (call) return rowWith(call.of);
      }
      one = one.parent ? thread.known(one.parent) : null;
    }
    return null;
  }

  function letGoOfRow(next = null) {
    markedRow?.classList.remove("is-at-step");
    markedRow = null;
    for (const fold of unfolded) {
      if (next && fold.contains(next)) continue;
      fold.open = false;
      unfolded.delete(fold);
    }
  }

  /** Brings the row of a step in sight in the chat. */
  function toRow(event) {
    const row = rowOf(event);
    if (row === markedRow) return Boolean(row);
    letGoOfRow(row);
    if (!row) return false;
    markedRow = row;
    row.classList.add("is-at-step");
    for (let above = row.parentElement; above && above !== ui.timeline; above = above.parentElement) {
      if (above.tagName !== "DETAILS" || above.open) continue;
      above.open = true;
      unfolded.add(above);
    }
    timelineFollowing = false;
    const isCalm = matchMedia("(prefers-reduced-motion: reduce)").matches || seat.isPlaying;
    row.scrollIntoView({ block: "nearest", behavior: isCalm ? "auto" : "smooth" });
    return true;
  }

  /** A press on something in the chat finds it here. What the press does in the chat stays the same. */
  function fromChat(event) {
    if (!isOpen || !seat?.isReady || !ui.timeline.contains(event.target)) return;
    const marked = getSelection();
    if (marked && !marked.isCollapsed) return;
    const row = event.target.closest(".entry");
    if (!row) return;
    const of = row.dataset.replyId || row.dataset.messageId || [...toolRowMap].find(([, call]) => call.row === row)?.[0];
    if (of) void pickOf(of).catch((error) => wrong(seat, error));
  }

  // ---- drawing ----------------------------------------------------------------------------------

  let frame = 0;
  let later = 0;

  function redraw() {
    if (isOpen && !frame) frame = requestAnimationFrame(draw);
  }

  function draw() {
    if (frame) cancelAnimationFrame(frame);
    clearTimeout(later);
    frame = 0;
    if (!dock || !isOpen) return;
    if (!dock.draw()) return;
    const { thread } = seat;
    const { clock } = thread;
    if (thread.isOpen) clock.reach(thread.now);
    const all = whole();
    if (seat.mode === "all" || !seat.view) seat.view = all;
    else if (seat.mode === "end") seat.view = Time.within(Infinity, seat.view.until - seat.view.from, all);
    thread.need(seat.view);
    const { view, head, picked, range, filter } = seat;
    const isDim = globalThis.RecodeDebuggerList.isEmpty(filter) ? null : (event) => !dock.list.matches(filter, event);
    dock.lanes.draw({ view, head, picked, range, clock, lanes: thread.lanes, sheet: thread.best(view), all: thread.all, now: thread.now }, isDim);
    if (!dock.isFolded) dock.list.draw();
    if (!thread.isOpen || document.hidden) return;
    // What runs grows. It is drawn again when that can be seen, and not before.
    const halfAPixel = (view.until - view.from) / Math.max(1, dock.lanes.width) / 2000;
    later = setTimeout(redraw, Math.min(1000, Math.max(16, halfAPixel)));
  }

  function endVisit() {
    visit = null;
    void show(onScreen());
  }

  /** What the parts in the tabs can do. */
  const hands = {
    get seat() { return seat; },
    pick,
    look,
    see,
    mark,
    markStep,
    redraw,
    openTab: (name) => dock.openTab(name),
    /** Shows what a model was given for a step. With `earlier` it is compared with what one was given for that step. */
    compare(event, earlier = null) {
      pick(event);
      seat.against = earlier;
      return dock.openTab("context");
    },
    /** Marks just the time that a step took, and shows what it adds up to. */
    totals(event) {
      mark(null);
      markStep(event);
      return dock.openTab("profile");
    },
    /** Asks how to go on from a step in other ways, and then shows the branches. */
    async fork(event, how = {}) {
      const mine = seat;
      const begun = (group) => {
        mine.group = group.id;
        if (mine === seat) void dock.openTab("branches");
      };
      try {
        // What is started there is followed in the tab, and the two share their looks.
        await Promise.all([loadPart("debugger-fork"), loadPart("debugger-branches", { hasStyle: true })]);
        await globalThis.RecodeDebuggerFork.open(mine, event, { ...how, pick, begun });
      } catch (error) {
        dock.say(error.message);
      }
    },
    /** Looks at the steps of a branch, at the one that is called `of` in its chat when there is one. The chat on the screen
     *  stays there. */
    visit(take, name, of) {
      visit = { take, name, of: onScreen() };
      void show(take, of);
    },
    endVisit,
    toChat: (event) => toRow(event),
    inSight: (from, until) => {
      const { clock } = seat.thread;
      const room = Math.max(Time.NEAREST, (clock.place(until) - clock.place(from)) * 1.1);
      see(Time.within(clock.place(from) - room * 0.05, Math.min(room, whole().until), whole()));
    },
    say: (text) => dock.say(text),
    narrowTo: (filter) => dock.list.use(filter),
  };

  function onKey(event) {
    const isTyping = /^(?:INPUT|TEXTAREA|SELECT)$/.test(event.target.tagName) && event.target.type !== "checkbox";
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    // Keys that are pressed here are for this only. Elsewhere on the page some of them answer a question of the agent.
    if (event.key !== "Tab") event.stopPropagation();
    if (event.key === "Escape") {
      if (seat?.range) mark(null);
      else ui.prompt.focus();
      return;
    }
    if (isTyping) return;
    const isOnButton = event.target.tagName === "BUTTON" || event.target.tagName === "SUMMARY" || event.target.tagName === "A";
    const run = {
      " ": isOnButton ? null : play,
      ArrowLeft: () => (event.shiftKey ? toFailure(-1) : step(-1)),
      ArrowRight: () => (event.shiftKey ? toFailure(1) : step(1)),
      "[": () => toFailure(-1),
      "]": () => toFailure(1),
      "+": () => zoom(1 / 1.6),
      "=": () => zoom(1 / 1.6),
      "-": () => zoom(1.6),
      0: () => see(whole()),
      l: goLive,
      r: () => markStep(seat?.picked),
      "/": () => dock.list.search.focus(),
    }[event.key.length === 1 ? event.key.toLowerCase() : event.key];
    if (!run) return;
    dock.lanes.hideTip();
    event.preventDefault();
    void run();
  }

  // ---- opening and closing ----------------------------------------------------------------------

  /** Loads the files of the debugger, which nothing else on the page needs, and makes its parts. */
  async function build() {
    await Promise.all(["debugger-time", "debugger-words"].map((name) => loadPart(name)));
    await Promise.all([
      ...["debugger-data", "debugger-lanes", "debugger-list", "debugger-dock"].map((name) => loadPart(name)),
      // The tabs are made of these parts. The first one is seen at once, the others load when they are opened.
      loadPart("debugger-parts", { hasStyle: true }).then(() => loadPart("debugger-step")),
    ]);
    ({ RecodeDebuggerTime: Time, RecodeDebuggerData: Data } = globalThis);
    const does = {
      play, step, toFailure, goLive, zoom, close, pick, see, mark, redraw,
      endVisit,
      showAll: () => see(whole()),
      scrub: (place) => { void scrub(place); },
      retry: () => { void show(seat?.take ?? null); },
      fail: (error) => { if (seat) wrong(seat, error); },
    };
    dock = globalThis.RecodeDebuggerDock.dock(does, hands);
    dock.node.addEventListener("keydown", onKey);
    // A press on a drawing does not give it the keys by itself.
    dock.node.addEventListener("pointerdown", () => {
      if (!dock.node.contains(document.activeElement)) dock.node.focus({ preventScroll: true });
    });
    document.addEventListener("visibilitychange", redraw);
    ui["session-view"].addEventListener("click", fromChat);
  }

  let building = null;

  async function open(of) {
    building ??= build();
    await building;
    if (currentView !== "session") switchView("session");
    isOpen = true;
    ui["session-view"].prepend(dock.node);
    dock.sizeUp();
    await show(lookedAt(), of);
    if (isOpen) (dock.play.disabled ? dock.node : dock.play).focus({ preventScroll: true });
  }

  function close() {
    if (!isOpen) return;
    isOpen = false;
    clearTimeout(later);
    if (seat) {
      seat.isPlaying = false;
      seat.thread.close();
    }
    letGoOfRow();
    dock.leave();
    const hadFocus = dock.node.contains(document.activeElement);
    dock.node.remove();
    if (hadFocus) ui.prompt.focus();
  }

  globalThis.RecodeDebugger = {
    /** Opens the debugger, or closes it. With the id of a message or a call it opens, and that is what is looked at. */
    async toggle(of) {
      if (isOpen && !of) return close();
      if (isOpen) return void await pickOf(of);
      return open(of);
    },
    /** Another chat may be on the screen, or this one has been saved for the first time. */
    changeChat() {
      if (isOpen && (seat?.take ?? null) !== lookedAt()) void show(lookedAt());
    },
    get isOpen() { return isOpen; },
  };
})();

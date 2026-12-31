"use strict";
// The branches of a chat in the debugger: what each of them does or has done, and what can be done with them. They stand in
// one table, those that a check has passed first. What an agent says of its own work is shown as that, and counts for
// nothing in the order.
(() => {
  const Time = globalThis.RecodeDebuggerTime;
  const Words = globalThis.RecodeDebuggerWords;
  const Data = globalThis.RecodeDebuggerData;
  const { make, press, text, place, steady, tick, amount, inFives } = globalThis.RecodeDebuggerParts;

  const CHANGES = { added: "New", deleted: "Deleted", changed: "", permissions: "Permissions" };

  const AT_WORK = ["preparing", "working", "checking"];
  const HALTED = ["stopped", "interrupted"];
  /** Why the next one does not start yet. */
  const WAITS = {
    memory: "The next one waits until this computer has more memory free.",
    disk: "The next one waits until there is more room on the disk.",
    room: "The next one waits until another agent has ended.",
    limit: "The next one waits until one at work has ended, because what is left of the limit is not enough for another.",
  };
  /** What a branch came to: its sort, the words for it, the tone of its tag, and its place among the others. */
  const RESULTS = {
    passed: ["passed", "Passed", "ok", 0],
    doubtful: ["passed", "Passed, changed tests", "wait", 1],
    unchecked: ["unchecked", "Not checked", "", 2],
    failed: ["failed", "Failed", "bad", 3],
    error: ["failed", "Ended with an error", "bad", 4],
    stopped: ["not_done", "Stopped", "wait", 5],
    interrupted: ["not_done", "Interrupted", "wait", 5],
    at_work: ["not_done", "", "", 6],
    waiting: ["not_done", "Waits", "", 7],
  };
  const SORTS = { all: "All", passed: "Passed", failed: "Failed", unchecked: "Not checked", not_done: "Not done" };

  const isAtWork = (group) => group.state === "preparing" || group.state === "working";
  const hasEnded = ({ state }) => state !== "waiting" && !AT_WORK.includes(state);
  const branches = (count) => Words.many(count, "branch", "branches");
  const dollars = (micro) => globalThis.RecodeDollars.text(micro, "exact");
  /** What was spent of what may be. */
  const spentOf = ({ spent_micro_usd: spent, ceiling_micro_usd: most }) => `${globalThis.RecodeDollars.text(spent, "cents")} of ${dollars(most)}`;

  function resultOf({ state, verdict, files }) {
    if (state === "waiting") return RESULTS.waiting;
    if (AT_WORK.includes(state)) return RESULTS.at_work;
    if (state !== "done") return RESULTS[state === "failed" ? "error" : state];
    if (verdict?.state === "passed") return files?.tests.length ? RESULTS.doubtful : RESULTS.passed;
    return verdict?.state === "failed" ? RESULTS.failed : RESULTS.unchecked;
  }

  /** What a branch is doing just now. */
  function nowOf({ state, doing, totals, is_made: isMade }) {
    if (state === "preparing") return "Getting its copy";
    if (state === "checking") return "Running the check";
    if (isMade) return "Keeping what it changed";
    if (!doing) return totals ? "Working" : "Beginning";
    const { title, about } = Words.named({ ...doing, state: "open", by: 0 });
    return `${title} ${about}`.trim();
  }

  /** What a branch came to as a tag, or what it is doing. */
  function tagOf(branch) {
    const [, says, tone] = resultOf(branch);
    return tone ? make("span", `bots-pill tone-${tone}`, says) : make("span", `dbg-now${says ? "" : " is-busy"}`, says || nowOf(branch));
  }

  /** What can make a check that passed worth less, and what is missing. */
  function doubtsOf({ files }) {
    const names = (list) => list.flatMap((path, at) => [at ? ", " : "", make("code", "", path)]);
    return [
      ...(files?.tests.length ? [make("p", "dbg-aside", "It changed ", ...names(files.tests), " itself, so a check that passes says less.")] : []),
      ...(files?.missing.length ? [make("p", "dbg-aside", "Of ", ...names(files.missing), " there is no copy.")] : []),
    ];
  }

  /** What happened to a file of a branch, in a few words. */
  const noteOf = ({ what, added, removed, is_test: isTest }) => [CHANGES[what], added === null ? "" : `+${added} −${removed}`, isTest ? "a test" : ""].filter(Boolean).join(", ");

  /** How long it has worked, in microseconds, or null when it has not begun or nobody saw its end. */
  function timeOf(branch) {
    const until = branch.ended_ms ?? (hasEnded(branch) ? null : Date.now());
    return branch.started_ms === null || until === null ? null : (until - branch.started_ms) * 1000;
  }
  /** Whether its agent is done and only the check is missing, as when somebody stopped that. */
  const isUnchecked = ({ state, is_made: isMade }) => HALTED.includes(state) && isMade;
  const costOf = ({ totals }) => totals?.cost_micro_usd ?? null;
  const linesOf = ({ files }) => (files ? files.added + files.removed : null);

  /** The facts of a branch as `[name, value, isNothing, note]`: one that is as in the chat, or none at all, need not be said.
   *  Its cost is counted from the price list, as everywhere. */
  function factsOf(branch) {
    const { totals, model, effort, without, files } = branch;
    const time = timeOf(branch);
    const asInChat = (value) => (value ? [value, false] : ["As in the chat", true]);
    const count = (value) => [value.toLocaleString("en-US"), value === 0];
    const tokens = (value) => (value === null ? ["Not known", false] : [`${Words.tokens(value)} tokens`, false]);
    const known = (value, say) => (value === null || value === undefined ? ["Not known", true] : [say(value), false]);
    const none = ["", true];
    const of = (say) => (totals ? say(totals) : none);
    return [
      ["Model", ...asInChat(model && Words.modelOf(model))],
      ["Effort", ...asInChat(effort && (Words.EFFORTS[effort] ?? effort))],
      ["Tools", ...asInChat(without.length ? `Without ${without.join(", ")}` : null)],
      ["Changed", ...(files ? [`${Words.many(files.changed, "file")}${files.changed ? `, +${files.added} −${files.removed}` : ""}`, false] : none)],
      ["Time", ...(time === null ? none : [`${Time.duration(time)}${branch.ended_ms === null ? " so far" : ""}`, false])],
      ["Cost", ...of((it) => [Words.money(it.cost_micro_usd), false]), "By the price list and the tokens that the provider reported. The provider does not report a cost."],
      ["Limit", ...(!branch.limit_micro_usd ? none : [Words.money(branch.limit_micro_usd), false]), "What it can spend, with room for the most that its next request can cost. A request is only sent when as much is left."],
      ["Read", ...of((it) => tokens(it.input))],
      ["From the cache", ...of((it) => (it.cache_read === 0 ? ["0", true] : known(it.cache_read, (value) => `${Words.tokens(value)} tokens`)))],
      ["Wrote", ...of((it) => tokens(it.output))],
      ["Requests", ...of((it) => [it.requests.toLocaleString("en-US"), false])],
      ["Calls", ...of((it) => [it.calls.toLocaleString("en-US"), false])],
      ["Failed calls", ...of((it) => count(it.failures))],
      ["Repeated calls", ...of((it) => count(it.repeated))],
      ["Most memory", ...of((it) => known(it.peak_bytes, Words.bytes))],
      ["Processor", ...of((it) => known(it.cpu_ms, (value) => Time.duration(value * 1000)))],
    ];
  }
  const nothing = "";
  /** The columns: what a branch is put in order by, and what stands in its cell. What is not known says so once it has ended. */
  const COLUMNS = [
    ["Branch", ({ n }) => n],
    ["Check", (one) => resultOf(one)[3]],
    ["Lines", linesOf, ({ files }) => (files ? `+${files.added} −${files.removed}` : nothing)],
    ["Cost", costOf, (one) => (one.totals ? Words.money(costOf(one)) : nothing)],
    ["Time", timeOf, (one) => (one.started_ms === null ? nothing : Time.duration(timeOf(one)) || "Not known")],
    ["Memory", ({ totals }) => totals?.peak_bytes ?? null, ({ totals }) => (totals ? Words.bytes(totals.peak_bytes) : nothing)],
  ];

  /** In order by a number, with what has none at the end both ways. */
  const byNumber = (of, isDown) => (a, b) => {
    const [one, other] = [of(a), of(b)];
    if (one === null || other === null) return (one === null) - (other === null) || a.n - b.n;
    return (isDown ? other - one : one - other) || a.n - b.n;
  };
  /** Those that passed their check first, and of these the ones that cost least. */
  function byBest(a, b) {
    const rank = (one) => resultOf(one)[3];
    return rank(a) - rank(b) || byNumber(costOf, false)(a, b);
  }

  /** How far a group is, in a sentence. */
  function progressOf(group) {
    const { branches: all } = group;
    const count = (test) => all.filter(test).length;
    const spent = `${spentOf(group)} spent${group.has_unknown_cost ? ", with the whole limit of those whose cost nobody knows" : ""}.`;
    if (group.state === "preparing") return `Getting the files ready. ${spent}`;
    if (isAtWork(group)) {
      const parts = [[count(({ state }) => AT_WORK.includes(state)), "at work"], [count(({ state }) => state === "waiting"), "waiting"], [count(hasEnded), "done"]];
      return `${parts.filter(([many]) => many).map(([many, what]) => `${many} ${what}`).join(", ")}. ${spent}`;
    }
    return `${group.check ? `${passedOf(all)} of ${all.length} passed the check` : "Nothing checked them"}. ${spent}`;
  }
  const passedOf = (all) => all.filter((one) => resultOf(one)[0] === "passed").length;

  // ---- what asks first --------------------------------------------------------------------------

  /** A limit that is enough for another try of `all`: what is spent, for each as much as the dearest one has cost so far, and the
   *  most that a request can cost for as many as can work at once. One that is only checked needs none. */
  function enoughFor(group, all, how) {
    const which = all.filter((one) => how === "afresh" || !isUnchecked(one));
    const highest = (all, of) => Math.max(0, ...all.map((one) => of(one) ?? 0));
    const each = inFives(Math.max(1, highest(group.branches, costOf)));
    const room = highest(which, (one) => one.room_micro_usd) * Math.min(which.length, group.at_once);
    return Math.max(group.ceiling_micro_usd, inFives(group.spent_micro_usd + each * which.length + room));
  }

  /** Asks how to go on, and for the money again: what was agreed to before was for what has ended. A check costs nothing. */
  function askToGoOn(group, branch, send) {
    const which = branch ? [branch] : group.branches.filter(({ state }) => HALTED.includes(state));
    const isHalted = which.every(({ state }) => HALTED.includes(state));
    // When all are meant, one that never began does so now.
    const canGoOn = isHalted && which.every((one) => one.is_made || one.folder || (!branch && !one.take));
    const isFree = () => how.value === "go_on" && which.every(isUnchecked);
    const isOne = which.length === 1;
    const names = branch ? `Branch ${branch.n}` : branches(which.length);
    const how = choiceField([...(canGoOn ? [["go_on", "Where it stopped"]] : []), ["afresh", "From the beginning, in a new copy"]]);
    const limit = amount(enoughFor(group, which, how.value));
    const agreed = tick("");
    const say = () => {
      agreed.said.textContent = limit.micro === null ? "All of them may spend that" : `All ${branches(group.branches.length)} may spend up to ${dollars(limit.micro)} together`;
    };
    let isOwn = false;
    limit.field.addEventListener("input", () => { isOwn = true; agreed.box.checked = false; say(); });
    const about = text("");
    const spend = sheetField("Spend at most, in dollars, with what is spent already", limit.field);
    const form = sheetForm([about, ...(canGoOn ? [sheetField("Go on", how)] : []), spend, agreed.node], "Go on", async () => {
      if (isFree()) {
        await send({ branch: branch?.n ?? null, how: how.value, ceiling_micro_usd: null, is_agreed: false });
        return closeSheet();
      }
      if (limit.micro === null) throw new Error("Say in dollars how much they may spend.");
      if (!agreed.box.checked) throw new Error("Agree first to what this may cost.");
      await send({ branch: branch?.n ?? null, how: how.value, ceiling_micro_usd: limit.micro, is_agreed: true });
      return closeSheet();
    });
    const ofTheCopies = () => {
      if (isHalted && !canGoOn) return ` What ${isOne ? "it" : "some of them"} worked in is gone, so ${isOne ? "it" : "they"} can only begin again.`;
      if (how.value !== "go_on") return "";
      return isOne ? " Its copy of the project stays for a week after it ended." : " Their copies of the project stay for a week after they ended.";
    };
    const draw = () => {
      const toCheck = group.check ? "is done but for the check, which costs nothing" : "is done, and what is still missing costs nothing";
      about.textContent = isFree() ? `${names} ${isOne ? toCheck : toCheck.replace("is done", "are done")}.`
        : `${names} ${isOne ? "has not ended by itself" : "have not ended by themselves"}. ${spentOf(group)} are spent.${ofTheCopies()}`;
      [spend.hidden, agreed.node.hidden] = [isFree(), isFree()];
      form.querySelector("button[type=submit]").textContent = how.value === "afresh" ? "Begin afresh" : isFree() && group.check ? "Run the check" : "Go on";
    };
    how.addEventListener("change", () => {
      const before = limit.micro;
      if (!isOwn) limit.put(enoughFor(group, which, how.value));
      if (limit.micro !== before) agreed.box.checked = false;
      say();
      draw();
    });
    draw();
    say();
    openSheet("Go on with what was stopped", form);
  }

  function askToDelete(group, send) {
    const count = branches(group.branches.length);
    openSheet(`Delete ${count}?`, sheetForm([
      text("Their copies of the project and what they changed are gone then. What you brought into the folder stays."),
    ], `Delete ${count}`, async () => { await send(); closeSheet(); }));
  }

  // ---- the tab ----------------------------------------------------------------------------------

  function tab(hands) {
    const node = make("div", "dbg-branches");
    /** What is known of the branches of each chat, by its saved id. */
    const chats = new Map();
    let shown = null;
    /** The rows of the table, by the number of the branch. */
    let rows = new Map();
    let table = null;

    const chatOf = (seat) => {
      if (!chats.has(seat.take)) chats.set(seat.take, { seat, groups: null, chosen: null, filter: "all", order: null, isDown: false, open: null, line: null, error: null, refused: "", trouble: "" });
      return chats.get(seat.take);
    };
    const current = (chat) => chat.groups?.find(({ id }) => id === (chat.seat.group ?? chat.chosen)) ?? chat.groups?.[0] ?? null;
    const isShown = (chat) => chat === shown && node.isConnected;

    // ---- what the server knows ----

    /** Takes in what is new of some groups. */
    function take(chat, groups) {
      for (const group of groups) {
        const place = chat.groups.findIndex(({ id }) => id === group.id);
        const before = chat.groups[place];
        if (place < 0) chat.groups.unshift(group);
        else chat.groups[place] = group;
        if (before && isAtWork(before) && !isAtWork(group)) {
          const all = group.branches;
          const passed = group.check ? ` ${passedOf(all)} passed the check.` : "";
          hands.say(all.length === 1 ? `The branch has ended.${passed}` : `The ${all.length} branches have ended.${passed}`);
        }
        globalThis.RecodeDebuggerCompare?.update(group);
      }
      listen(chat);
      if (isShown(chat)) draw();
    }

    /** Hears what is new for as long as something works. */
    function listen(chat) {
      const isNeeded = chat.groups.some(isAtWork);
      if (isNeeded === Boolean(chat.line)) return;
      if (!isNeeded) return leaveLine(chat);
      chat.line = new AbortController();
      goOnWithTime(chat, chat.line);
      void Data.follow(`${Data.placeOf(chat.seat.take)}/branches/live`, ({ groups = [], message = "" }) => {
        chat.trouble = message;
        take(chat, groups);
      }, chat.line.signal);
    }
    /** The time of those at work goes on, also when nothing else is new. */
    function goOnWithTime(chat, line) {
      setTimeout(() => {
        if (chat.line !== line) return;
        if (isShown(chat) && node.isConnected && !document.hidden) draw();
        goOnWithTime(chat, line);
      }, 1000);
    }
    function leaveLine(chat) {
      chat.line?.abort();
      chat.line = null;
    }

    async function read(chat) {
      chat.error = null;
      try {
        const { groups } = await Data.call(`${Data.placeOf(chat.seat.take)}/branches`);
        chat.groups = groups;
        chat.trouble = "";
        if (chat === shown) listen(chat);
      } catch (error) {
        // What is known stays in sight.
        if (chat.groups) chat.trouble = error.message;
        else chat.error = error;
      }
      if (isShown(chat)) draw();
    }

    /** Has something done with a group, and says it when that is refused. */
    async function change(chat, address, body, method = "POST") {
      const said = await Data.call(`/branches/${encodeURIComponent(address)}`.replaceAll("%2F", "/"), { method, body });
      chat.refused = "";
      return said;
    }
    async function stop(chat, group, n = null) {
      try {
        take(chat, [await change(chat, `${group.id}/stop`, { branch: n })]);
      } catch (error) {
        chat.refused = error.message;
        draw();
      }
    }
    const goOn = (chat, group, branch = null) => askToGoOn(group, branch, async (asked) => take(chat, [await change(chat, `${group.id}/again`, asked)]));
    const forget = (chat, group) => askToDelete(group, async () => {
      await change(chat, group.id, undefined, "DELETE");
      Object.assign(chat, { open: null, chosen: null });
      chat.seat.group = null;
      await read(chat);
    });

    // ---- what opens a sheet of its own ----

    const toStart = (chat, group) => {
      closeSheet();
      void chat.seat.thread.event(group.event).then((event) => {
        if (!event) return;
        hands.pick(event);
        void hands.openTab("step");
      });
    };
    async function bring(chat, group, branch) {
      if (!globalThis.RecodeDebuggerBring) await loadPart("debugger-bring");
      await globalThis.RecodeDebuggerBring.open(group, branch, { changed: () => { void read(chat); } });
    }
    /** The branch that this one is compared with first: the best of the others. */
    const rivalOf = (group, branch) => group.branches.filter((one) => one.take && one.n !== branch.n).sort(byBest)[0];
    /** Whether there is something to compare: two that have begun, and one of them has come to an end. */
    const canCompare = (group) => group.branches.filter(({ take }) => take).length > 1 && group.branches.some(hasEnded);
    async function compare(chat, group, branch) {
      if (!globalThis.RecodeDebuggerCompare) await loadPart("debugger-compare");
      globalThis.RecodeDebuggerCompare.open(group, [branch, rivalOf(group, branch)], {
        bring: (one) => { void bring(chat, group, one); },
        step: () => toStart(chat, group),
        look(one, event) {
          closeSheet();
          visit(one, event.of);
        },
      });
    }

    const visit = (branch, of) => hands.visit(branch.take, `Branch ${branch.n}, ${branch.name}`, of);

    // ---- drawing ----

    const wrong = (what) => {
      const said = make("p", "dbg-why is-failed", what);
      said.setAttribute("role", "alert");
      return said;
    };

    /** For those who look at the steps of a branch. */
    const ofBranch = () => make("div", "dbg-empty", make("strong", "", "This is a branch itself"),
      make("p", "", "The others are with the chat that it comes from. New ones begin there too."), press("button btn-xs", hands.endVisit, "Back to the chat"));

    function empty(chat) {
      return make("div", "dbg-empty", make("strong", "", "No branches yet"),
        make("p", "", "Go on from an earlier step in other ways. Each branch works in a copy of the project of its own, and you keep the one that turns out best."),
        press("button btn-xs", () => { if (chat.seat.picked) void hands.fork(chat.seat.picked); }, "Fork from this step…"));
    }

    /** What a group can be told to do, and whether it can just now. */
    const canDo = (group) => ({ compare: canCompare(group), stop: isAtWork(group), goOn: !isAtWork(group) && group.branches.some(({ state }) => HALTED.includes(state)), forget: !isAtWork(group) });

    function head(chat, group) {
      const { groups } = chat;
      const can = canDo(group);
      const nameOf = (one) => `${branches(one.branches.length)} from step ${one.event}, ${Time.timeOfDay(one.made_ms * 1000, 60_000_000)}`;
      const step = press("dbg-link", () => toStart(chat, group), `Step ${group.event}`);
      let name = make("h3", "", branches(group.branches.length), " from ", step);
      if (groups.length > 1) {
        const choice = choiceField(groups.map((one) => [one.id, nameOf(one)]), group.id);
        choice.classList.add("dbg-choice");
        choice.setAttribute("aria-label", "Which branches");
        choice.addEventListener("change", () => {
          chat.seat.group = null;
          Object.assign(chat, { chosen: choice.value, open: null, filter: "all", order: null });
          draw();
        });
        name = make("div", "dbg-which", choice, step);
      }
      const best = ({ branches: all }) => all.filter(({ take }) => take).sort(byBest)[0];
      return make("div", "dbg-head-line",
        name, make("span", "dbg-room"),
        can.compare && press("button tiny", () => { void compare(chat, current(chat), best(current(chat))); }, "Compare…"),
        can.stop && press("button tiny", () => { void stop(chat, group); }, "Stop all"),
        can.goOn && press("button tiny", () => goOn(chat, current(chat)), "Go on…"),
        can.forget && press("button quiet tiny", () => forget(chat, group), "Delete…"));
    }

    /** How many of the group there are of each sort of result. */
    const countsOf = (group) => Object.keys(SORTS).map((sort) => [sort, group.branches.filter((one) => sort === "all" || resultOf(one)[0] === sort).length]);

    /** What of the group is shown: all, or one sort of result. */
    function filters(chat, group) {
      const box = make("div", "rebot-mode-seg", ...countsOf(group).filter(([sort, count]) => sort === "all" || count).map(([sort, count]) => {
        const button = press("rebot-mode-opt", () => { chat.filter = sort; draw(); }, `${SORTS[sort]} ${count}`);
        button.classList.toggle("is-active", chat.filter === sort);
        button.setAttribute("aria-pressed", String(chat.filter === sort));
        return button;
      }));
      box.setAttribute("role", "group");
      box.setAttribute("aria-label", "Which of them");
      return box;
    }

    /** What stands in the cell for the check: a tag when it has ended, and else what it is doing. */
    function sayResult(cell, one) {
      const tag = tagOf(one);
      const says = tag.textContent;
      if (cell.dataset.says === says) return;
      cell.dataset.says = says;
      cell.title = one.error ?? one.verdict?.why ?? says;
      cell.replaceChildren(tag);
    }

    function newRow(chat, one) {
      const name = press("dbg-link", () => {}, one.name);
      const kept = make("span", "dbg-kept");
      const first = make("th", "", make("span", "dbg-number", String(one.n)), " ", name, " ", kept);
      first.scope = "row";
      const cells = COLUMNS.slice(1).map(() => make("td", ""));
      const row = make("tr", "", first, ...cells);
      row.addEventListener("click", () => {
        chat.open = one.n;
        draw();
        node.querySelector("button")?.focus();
      });
      return { row, cells, name, kept };
    }

    /** Draws the table. Rows that are there already stay, so that nothing is lost of what the person does with them. */
    function drawTable(chat, group) {
      if (!table || table.of !== group.id) {
        rows = new Map();
        const columns = COLUMNS.map(([name], at) => {
          const cell = make("th", "", press("dbg-link", () => {
            chat.isDown = chat.order === at && !chat.isDown;
            chat.order = at;
            draw();
          }, name));
          cell.scope = "col";
          return cell;
        });
        const body = make("tbody", "");
        table = { of: group.id, columns, body, node: make("table", "dbg-table dbg-crew", make("thead", "", make("tr", "", ...columns)), body) };
      }
      const { order, isDown } = chat;
      for (const [at, cell] of table.columns.entries()) {
        if (at === order) cell.setAttribute("aria-sort", isDown ? "descending" : "ascending");
        else cell.removeAttribute("aria-sort");
      }
      // While they work they stand by number, so that no row moves away from under the pointer.
      const inOrder = order !== null ? byNumber(COLUMNS[order][1], isDown) : isAtWork(group) ? (a, b) => a.n - b.n : byBest;
      const wanted = group.branches.filter((one) => chat.filter === "all" || resultOf(one)[0] === chat.filter).sort(inOrder);
      const nodes = wanted.map((one) => {
        if (!rows.has(one.n)) rows.set(one.n, newRow(chat, one));
        const { row, cells, kept } = rows.get(one.n);
        const isKept = one.kept ? "Brought in" : "";
        if (kept.textContent !== isKept) kept.textContent = isKept;
        sayResult(cells[0], one);
        for (const [at, [, , say]] of COLUMNS.slice(2).entries()) {
          const said = say(one);
          if (cells[at + 1].textContent !== said) cells[at + 1].textContent = said;
        }
        return row;
      });
      place(table.body, nodes);
      return table.node;
    }

    function meter({ spent_micro_usd: spent, ceiling_micro_usd: most }) {
      const part = make("span", "look-models");
      part.style.width = `${(Math.min(1, spent / Math.max(1, most)) * 100).toFixed(1)}%`;
      return make("div", "dbg-meter", part);
    }

    let page = null;
    const part = steady();

    /** One branch, in place of the table. */
    async function drawBranch(chat, group, branch) {
      if (!globalThis.RecodeDebuggerBranch) await loadPart("debugger-branch");
      if (!isShown(chat) || chat.open !== branch.n || current(chat)?.id !== group.id) return;
      const does = {
        back() {
          chat.open = null;
          draw();
          rows.get(branch.n)?.name.focus();
        },
        stop: () => stop(chat, group, branch.n),
        goOn: () => goOn(chat, group, branch),
        look: () => visit(branch),
        bring: () => { void bring(chat, group, branch); },
        compare: branch.take && canCompare(group) ? () => { void compare(chat, group, branch); } : null,
      };
      const key = `${group.id} ${branch.n}`;
      if (page?.key !== key) page = { key, ...globalThis.RecodeDebuggerBranch.page() };
      page.show(group, branch, does, chat.refused);
      if (node.firstElementChild !== page.node) node.replaceChildren(page.node);
    }

    function draw() {
      const chat = shown;
      const { error, groups } = chat;
      const only = (name, shows, anew) => place(node, [part(name, [chat.seat.take, shows], anew)]);
      if (error) return only("error", error.message, () => make("div", "", wrong(`The branches could not be read. ${error.message}`), press("button btn-xs", () => { void read(chat); }, "Try again")));
      if (!groups) return only("reading", 0, () => text("Reading"));
      const group = current(chat);
      if (!group) return only("empty", 0, () => empty(chat));
      const open = group.branches.find(({ n }) => n === chat.open);
      if (open) return void drawBranch(chat, group, open).catch((failure) => node.replaceChildren(wrong(`This could not be opened. ${failure.message}`)));
      page = null;
      const { id, spent_micro_usd: spent, ceiling_micro_usd: most } = group;
      const progress = [progressOf(group), isAtWork(group) && WAITS[group.waits]].filter(Boolean).join(" ");
      const line = part("line", 0, () => make("div", "dbg-crew-line"));
      place(line, [part("progress", progress, () => make("p", "dbg-aside", progress)), part("filters", [id, chat.filter, countsOf(group)], () => filters(chat, group))]);
      place(node, [
        part("head", [id, groups.map((one) => [one.id, one.branches.length]), canDo(group)], () => head(chat, group)),
        ...[chat.trouble, chat.refused, group.error].map((what, at) => part(`wrong ${at}`, what || null, () => (what ? wrong(what) : null))),
        line, part("meter", [spent, most], () => meter(group)), drawTable(chat, group),
      ].filter(Boolean));
      return undefined;
    }

    return {
      node,
      /** Shows the branches of a chat. `isOpened`: the person has just opened the tab. */
      show(seat, isOpened = false) {
        if (seat.thread.isBranch) {
          this.leave();
          node.replaceChildren(ofBranch());
          return;
        }
        const chat = chatOf(seat);
        const isOther = shown !== chat;
        if (isOther && shown) leaveLine(shown);
        shown = chat;
        // A group that was started just now, here or in another window, is not in what was read before.
        const isUnread = isOpened || !chat.groups || (seat.group && !chat.groups.some(({ id }) => id === seat.group));
        if (isUnread && !chat.isReading) {
          chat.isReading = true;
          void read(chat).finally(() => { chat.isReading = false; });
        }
        if (isOther && chat.groups) listen(chat);
        // What came while another tab was open is not drawn yet.
        draw();
      },
      /** Nobody looks at the chat any more. */
      leave() {
        if (shown) leaveLine(shown);
        shown = null;
      },
    };
  }

  globalThis.RecodeDebuggerBranches = { tab, resultOf, tagOf, timeOf, hasEnded, isUnchecked, factsOf, noteOf, doubtsOf, AT_WORK, HALTED };
})();

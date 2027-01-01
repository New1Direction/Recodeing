"use strict";
// Where the time, the tokens and the money of a chat went, or of the part of it that is marked on the timeline. A sum says what
// it leaves out, and what nobody reported is not known.
(() => {
  const Time = globalThis.RecodeDebuggerTime;
  const Words = globalThis.RecodeDebuggerWords;
  const { make, press, text, fold, section, line, facts, percent, shares, table, following } = globalThis.RecodeDebuggerParts;

  /** How many of the longest steps are named. */
  const LONGEST = 6;

  /** What a turn can wait for: its name, and the colour of its lane. */
  const WAITS_FOR = {
    first_word: ["Waiting for the first word", "models-less"],
    writing: ["Writing the replies", "models"],
    tool: ["Tools", "tools"],
    question: ["Waiting for you", "approvals"],
    own: ["Between them", "grey-less"],
  };

  const isKnown = (one) => one !== null && one !== undefined;
  /** A sum that leaves something out is at least as much. When it is nothing so far, it is not known. */
  const orMore = (value, isAll) => (isAll ? value : /[1-9]/.test(value) ? `${value} or more` : "not known");
  const tokens = (count) => (isKnown(count) ? `${Words.tokens(count)} tokens` : "not known");

  /** All that went to a model, from the cache or not. */
  function read({ input, cache_read, cache_write }) {
    const parts = [input, cache_read, cache_write].filter(isKnown);
    return parts.length ? parts.reduce((sum, one) => sum + one, 0) : null;
  }

  function tab(hands) {
    const node = make("div", "dbg-profile");

    function sums({ totals, busy }) {
      const isAll = totals.without_tokens === 0;
      const sum = (count) => orMore(tokens(count), isAll);
      const without = [
        totals.without_cost > 0 && `${totals.without_cost} of the ${Words.many(totals.requests, "request")} ${totals.without_cost === 1 ? "has" : "have"} no known cost.`,
        totals.without_tokens > 0 && `${totals.without_tokens} of the ${Words.many(totals.requests, "request")} did not say how many tokens ${totals.without_tokens === 1 ? "it" : "they"} used.`,
      ].filter(Boolean);
      return [
        facts([
          ["Time it worked", Time.duration(busy), "How long its turns took. The time between them does not count."],
          ["Cost", orMore(Words.money(totals.cost), totals.without_cost === 0)],
          ["Model requests", totals.requests.toLocaleString("en-US")],
          ["Read, new", sum(totals.input)],
          ["Read from the cache", sum(totals.cache_read)],
          ["Written to the cache", sum(totals.cache_write)],
          ["Wrote", sum(totals.output)],
          ["Of that, thinking", sum(totals.reasoning)],
          ["Processor", isKnown(totals.cpu) ? Time.duration(totals.cpu) : "not known", "What the commands used, all together"],
          ["Most memory", isKnown(totals.peak) ? Words.bytes(totals.peak) : "not known", "What the largest command used"],
        ]),
        text(["The cost is worked out from the price list and the tokens that were reported. No provider says what it charged.", ...without, without.length && "The sums are without them."].filter(Boolean).join(" ")),
      ];
    }

    function way({ path }, steps, seat) {
      if (!path) return section("What the time went into", text("There is too much in this part to say what the turns waited for. Mark a shorter one."));
      if (!path.sums.length) return null;
      const order = Object.keys(WAITS_FOR);
      const list = [...path.sums].sort(([a], [b]) => order.indexOf(a) - order.indexOf(b))
        .map(([what, time]) => ({ name: WAITS_FOR[what][0], look: WAITS_FOR[what][1], value: time, shown: Time.duration(time) }));
      const longest = path.steps.filter((one) => one.what !== "own").sort((a, b) => (b.until - b.from) - (a.until - a.from)).slice(0, LONGEST);
      const byId = new Map(steps.map((slim) => [slim[0], slim]));
      const rows = longest.filter((one) => byId.has(one.event)).map(({ event, from, until }) => {
        const it = Time.eventOf(byId.get(event));
        const [some, all] = [until - from, (it.end ?? seat.thread.now) - it.start];
        return line(it, seat.thread.now, hands.pick, "", some < all * 0.98 ? `${Time.duration(some)} of ${Time.duration(all)}` : Time.duration(all));
      });
      return section(
        "What the time went into", shares("What the time went into", list),
        text("What the turns waited for, one after the other. Making something faster that is not in it does not make them faster."),
        rows.length ? make("div", "dbg-rows-of", ...rows) : null,
      );
    }

    function speed({ first_word: first, writing }) {
      const row = (name, it) => it && { name, cells: [it.median, it.p95, it.sum].map(Time.duration) };
      const rows = [row("To the first word", first), row("From there to the end", writing)].filter(Boolean);
      return rows.length ? section("How fast the replies came", table(["Name", "Half of them", "95 of 100", "Together"], rows)) : null;
    }

    /** Models, tools or agents with what each had of it. A press on a name shows only its steps in the list. `rest` is what all others had
     *  together, and what they are called. */
    function parts(name, list, look, columns, { called, about = () => "", only, cells, rest = null }) {
      if (!list.length) return null;
      const most = Math.max(...list.map((one) => one.time), 1);
      const said = (one, also) => [also, one.failed && `${one.failed} failed`].filter(Boolean).join(", ");
      const rows = list.map((one) => ({
        name: called(one), look, share: one.time / most, cells: cells(one), run: () => hands.narrowTo(only(one)), about: said(one, about(one)),
      }));
      if (rest) rows.push({ name: rest.called, cells: cells(rest.of), about: said(rest.of, "") });
      return section(name, table(columns, rows));
    }

    const ofRequests = (one) => [
      one.count.toLocaleString("en-US"), Time.duration(one.time), orMore(Words.tokens(read(one)), !one.without_tokens), orMore(Words.tokens(one.output), !one.without_tokens),
      orMore(Words.money(one.cost), !one.without_cost),
    ];
    const REQUESTS = ["Name", "Requests", "Time", "Read", "Wrote", "Cost"];

    function waits({ waits: it }) {
      const said = [
        it.questions > 0 && `${Words.many(it.questions, "question")} took ${Time.duration(it.question_time)} to be answered.`,
        it.queued > 0 && `${Words.many(it.queued, "call")} waited ${Time.duration(it.queue_time)} for others.`,
      ].filter(Boolean);
      return said.length ? section("Waiting", ...said.map((one) => make("p", "dbg-sentence", one))) : null;
    }

    function sideBySide({ together: it }) {
      if (!it.groups) return null;
      const times = it.work / Math.max(1, it.wall);
      return section("Side by side", make("p", "dbg-sentence", [
        `${Words.many(it.calls, "call")} in ${Words.many(it.groups, "group")}.`,
        `One by one they took ${Time.duration(it.work)}, side by side ${Time.duration(it.wall)}, which is ${times < 1.05 ? "no faster" : `${times.toFixed(1)} times as fast`}.`,
        `Each of them ran for ${percent(it.work / Math.max(1, it.room))} of that time.`,
      ].join(" ")));
    }

    function again({ repeated }, seat) {
      if (!repeated.length) return null;
      const rows = repeated.map((one) => {
        const answer = { true: "always the same answer", false: "other answers" }[one.is_same_answer];
        const row = press("dbg-row lane-tools", () => { void seat.thread.event(one.first).then((event) => event && hands.pick(event)); },
          make("span", "dbg-dot"), make("span", "dbg-row-title", Words.verbOf(one.tool, false)), make("code", "dbg-row-about", one.label),
          make("span", "dbg-row-facts", [`${one.count} times`, answer, one.failed && `${one.failed} failed`, Time.duration(one.time)].filter(Boolean).join(", ")));
        row.title = one.label;
        return row;
      });
      return section("Done more than once", make("div", "dbg-rows-of", ...rows));
    }

    const disk = (it) => fold("On this computer", { isFolded: true }, facts([
      ["Recording", Words.bytes(it.recording), "What happened, and when"], ["Instructions and texts", Words.bytes(it.texts)],
      ["Versions of files", Words.bytes(it.contents)], ["Index", Words.bytes(it.index), "It is made again when it is needed"],
    ]));

    function draw(seat, said) {
      const { profile } = said;
      const { range } = seat;
      node.replaceChildren(...[
        make("header", "dbg-head", make("div", "dbg-head-line",
          make("h3", "", range ? `${Time.duration(profile.until - profile.from)} of the chat` : "The whole chat"), make("span", "dbg-room"),
          range && press("button tiny", () => hands.mark(null), "Whole chat")),
        make("p", "dbg-about", range ? `From ${Time.timeOfDay(profile.from, 1000)} to ${Time.timeOfDay(profile.until, 1000)}` : "To measure a part of it, drag over the timeline with Shift, or press R at a step.")),
        ...sums(profile),
        way(profile, said.steps, seat),
        speed(profile),
        parts("Models", profile.models, "models", REQUESTS, { called: (one) => Words.modelOf(one.name), only: (one) => ({ kinds: ["request"], names: [one.name] }), cells: ofRequests }),
        parts("Tools", profile.tools, "tools", ["Name", "Calls", "Each", "Time"], {
          called: (one) => Words.verbOf(one.name, false), about: (one) => one.name, only: (one) => ({ kinds: ["tool"], names: [one.name] }),
          cells: (one) => [one.count.toLocaleString("en-US"), Time.duration(one.time / Math.max(1, one.count)), Time.duration(one.time)],
        }),
        profile.agents.length > 1 ? parts("Agents", profile.agents, "models", REQUESTS, {
          called: (one) => (one.by ? `Helper ${one.by}` : "Main agent"), about: (one) => one.name, only: (one) => ({ by: [one.by] }), cells: ofRequests,
          rest: profile.more_agents && { called: Words.many(profile.more_agents.agents, "more helper"), of: profile.more_agents },
        }) : null,
        waits(profile), sideBySide(profile), again(profile, seat),
        range ? null : disk(said.disk),
      ].filter(Boolean));
    }

    const address = ({ range, thread: { clock } }) => `/profile${range ? `?from=${Math.floor(clock.time(range.from))}&until=${Math.ceil(clock.time(range.until))}` : ""}`;
    return { node, show: following(hands, node, address, draw) };
  }

  globalThis.RecodeDebuggerProfile = { tab };
})();

"use strict";
// What went wrong in a chat: what failed, what failed again, what nobody knows the end of, and what was unusual. Each problem
// leads to its step, and to what the model knew then.
(() => {
  const Time = globalThis.RecodeDebuggerTime;
  const Words = globalThis.RecodeDebuggerWords;
  const { make, press, text, fold, line, following } = globalThis.RecodeDebuggerParts;

  /** How many problems are read at once, and the most that are read again while the agent works. */
  const PAGE = 200;
  const MOST = 1000;

  /** What went wrong, and what is known of it. */
  const WRONG = {
    call: ["A call failed"],
    check: ["A check failed"],
    request: ["A request to the model failed"],
    helper: ["A helper failed"],
    in_a_row: ["The same tool failed again and again", ({ amount }) => `${amount} times in a row, not always with the same input.`],
    repeated: ["The same call failed again", ({ amount }) => `It failed ${amount} times with the same input.`],
    stalled: ["It took very long", ({ amount }, { kind }) => `${kind === "request" ? "Nothing came for" : "It ran for"} ${Time.duration(amount)}.`],
    conflict: ["An edit was refused", () => "The file had changed after the agent read it. Nothing was overwritten."],
    forgotten: ["Messages were forgotten", ({ amount }) => (amount === 1
      ? "1 message of the request before is not in this one, and no summary stands in its place."
      : `${amount.toLocaleString("en-US")} messages of the request before are not in this one, and no summary stands in their place.`)],
    no_result: ["Nobody knows how it ended", () => "It can have done its work, or a part of it. Look at what is there before it runs again."],
    cost: ["An expensive request", ({ amount }) => `It cost ${Words.money(amount)}, at least five times what is usual in this chat.`],
    interrupted: ["The turn was interrupted", () => "It ended before the agent was done."],
  };

  /** A call that failed again is one problem: the first attempt also tells of the last one. */
  function joined(findings) {
    const attempts = new Map(findings.filter(({ wrong }) => wrong === "call" || wrong === "check").map((one) => [one.event, { ...one }]));
    return findings.flatMap((one) => {
      const first = one.wrong === "repeated" ? attempts.get(one.other) : null;
      if (first) first.last = one.event;
      return first ? [] : [attempts.get(one.event)?.id === one.id ? attempts.get(one.event) : one];
    });
  }

  function tab(hands) {
    const node = make("div", "dbg-problems");
    let found = [];
    const events = new Map();

    function problem(seat, it, isFirst) {
      const event = events.get(it.event);
      if (!event) return null;
      const [title, about = () => ""] = WRONG[it.wrong] ?? ["Something went wrong"];
      const [settled, last, other] = [it.settled, it.last, it.other].map((id) => (id ? events.get(id) ?? seat.thread.known(id) ?? id : null));
      const said = [about(it, event), it.amount > 1 && (it.wrong === "call" || it.wrong === "check") && WRONG.repeated[1](it), it.settled && "Later in this turn it went well."];
      const compare = async () => {
        const read = (one) => (typeof one === "number" ? seat.thread.event(one) : one);
        // What the model knew when it went well, or at the last attempt, against what it knew when it failed first.
        const [now, before] = await Promise.all((settled ? [settled, event] : last ? [last, event] : [event, other]).map(read));
        if (hands.seat === seat && now) void hands.compare(now, before);
      };
      /** The first failure: what comes before it is where it can still go another way. */
      const start = (it.wrong === "repeated" || it.wrong === "in_a_row") && other ? other : event;
      const fork = async (how) => {
        const from = typeof start === "number" ? await seat.thread.event(start) : start;
        if (hands.seat === seat && from) void hands.fork(from, how);
      };
      const compares = settled ? "What the model was given when it went well, against when it failed" : last ? "What the model was given at the last attempt, against the first"
        : "What the model was given for this, against the request before";
      return make("article", "dbg-problem",
        make("div", "dbg-head-line", make("h4", "", title), isFirst && make("span", "dbg-row-facts", "The first of this turn"), make("span", "dbg-room"),
          press("button tiny", () => { hands.pick(event); void hands.openTab("step"); }, "Inspect"),
          Object.assign(press("button tiny", () => { void compare(); }, "Compare"), { title: compares }),
          !seat.thread.isBranch && press("button tiny", () => { void fork({ title: "Fork before this" }); }, "Fork before this…"),
          !seat.thread.isBranch && !it.settled && Object.assign(press("button tiny", () => { void fork({ title: "Retry in a copy", isAgain: true }); }, "Retry in a copy…"),
            { title: "The agent tries once more from before this, in a copy of the folder. Nothing in the folder changes." })),
        make("div", "dbg-rows-of", line(event, seat.thread.now, hands.pick)),
        ...said.filter(Boolean).length ? [make("p", "dbg-aside", said.filter(Boolean).join(" "))] : []);
    }

    function draw(seat, { findings, events: about, is_behind: isBehind }, before = []) {
      found = [...before, ...findings];
      for (const event of about) events.set(event.id, event);
      const all = joined(found);
      const turns = new Map();
      for (const one of all) turns.set(one.turn, [...(turns.get(one.turn) ?? []), one]);
      const isFull = findings.length >= PAGE;
      const more = press("button tiny", async () => {
        more.disabled = true;
        try {
          draw(seat, await seat.thread.ask(`/findings?limit=${PAGE}&after=${found.at(-1).id}`), found);
        } catch (error) {
          more.replaceWith(text(`The rest could not be read. ${error.message}`));
        }
      }, "Show more");
      const title = all.length ? `${Words.many(all.length, "problem")}${turns.size > 1 ? ` in ${turns.size} turns` : ""}${isFull ? ", and there are more" : ""}` : "No problems";
      node.replaceChildren(
        make("header", "dbg-head", make("div", "dbg-head-line", make("h3", "", title), isBehind && make("span", "dbg-row-facts", "Still searching"))),
        ...(all.length || isBehind ? [] : [text("Nothing went wrong that was recorded. Whether an answer is right is not something that a recording can tell.")]),
        ...[...turns].map(([id, those]) => {
          const turn = seat.thread.known(id);
          const first = those.length > 1 ? those.reduce((one, other) => (other.event < one.event ? other : one)) : null;
          const name = turn ? `Turn at ${Time.timeOfDay(turn.start, 1e6)}: ${Words.named(turn).about}` : "A turn";
          const part = fold(name, { key: `Turn ${seat.take} ${id}` }, ...those.map((one) => problem(seat, one, one === first)).filter(Boolean));
          part.classList.add("dbg-turn");
          return part;
        }),
        ...(isFull ? [more] : []),
      );
      return isBehind;
    }

    const address = () => `/findings?limit=${Math.min(MOST, Math.max(PAGE, found.length))}`;
    return { node, show: following(hands, node, address, draw) };
  }

  globalThis.RecodeDebuggerProblems = { tab };
})();

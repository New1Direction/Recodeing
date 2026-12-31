"use strict";
// Two branches of a chat beside each other: what they were told, what a check said of them, what they took and how they went
// about it, their files against each other or against those they began with, and what only one of their models was given.
(() => {
  const Time = globalThis.RecodeDebuggerTime;
  const Words = globalThis.RecodeDebuggerWords;
  const Data = globalThis.RecodeDebuggerData;
  const { tagOf, timeOf, hasEnded, factsOf, noteOf } = globalThis.RecodeDebuggerBranches;
  const { make, press, text, place, steady, fold, code, fileChange, percent } = globalThis.RecodeDebuggerParts;

  /** How many steps of each are drawn at most, one by one. What is closer together than that is drawn as one. */
  const MOST_STEPS = 150;
  /** What is drawn of the steps: these take turns, so they fit on one line. */
  const LOOKS = { models: "models", tools: "tools", approvals: "approvals" };

  /** What is open, so that it follows its branches while they work. */
  let opened = null;
  /** How the person last wanted to see files, for as long as the page is open. */
  let isBeside = null;

  /** What two instructions have in common, from the first paragraph on, and what is left of each. */
  function apart(one, other) {
    const [a, b] = [one, other].map((words) => words.split("\n\n"));
    let same = 0;
    while (same < Math.min(a.length, b.length) && a[same] === b[same]) same += 1;
    return [a.slice(0, same), a.slice(same), b.slice(same)].map((parts) => parts.join("\n\n"));
  }

  const nameOf = ({ n, name }) => `${n} ${name}`;

  /** A piece of a table. A narrow page lays its lines out anew, and a browser then no longer says by itself what they are. */
  function piece(tag, role, ...content) {
    const it = make(tag, tag === "table" ? "dbg-beside" : "", ...content);
    it.setAttribute("role", role);
    return it;
  }
  /** A line, with what is said of the one and of the other. */
  function row(name, cells) {
    const head = piece("th", "rowheader", name);
    head.scope = "row";
    return piece("tr", "row", head, ...cells.map((cell) => piece("td", "cell", ...[cell].flat())));
  }
  const heads = (names) => piece("tr", "row", piece("td", "cell"), ...names.map((name) => piece("th", "columnheader", name)));

  /** The steps of a branch on a line. Its length is its part of the longest time, so that two can be compared. */
  async function drawSteps(cell, branch, longest) {
    const took = timeOf(branch);
    if (took === null) return;
    const from = branch.started_ms * 1000;
    const line = make("div", "dbg-strip-of");
    line.style.width = `${((took / longest) * 100).toFixed(1)}%`;
    line.setAttribute("role", "img");
    try {
      const said = await Data.ask(branch.take, `/window?from=${from}&until=${from + took}&most=${MOST_STEPS}`);
      let count = 0;
      let failed = 0;
      const bar = (lane, start, until, isBad, says) => {
        const it = make("i", `look-${isBad ? "bad" : LOOKS[lane]}`);
        const at = (time) => Math.min(100, Math.max(0, ((time - from) / took) * 100));
        it.style.left = `${at(start).toFixed(2)}%`;
        it.style.width = `${Math.max(0.4, at(until) - at(start)).toFixed(2)}%`;
        it.title = says;
        line.append(it);
      };
      for (const event of said.shown.map(Time.eventOf).filter(({ lane }) => LOOKS[lane])) {
        const { title, about } = Words.named(event);
        const until = event.end ?? said.now;
        count += 1;
        if (event.state === "failed") failed += 1;
        bar(event.lane, event.start, until, event.state === "failed", `${title} ${about}`.trim() + `, ${Time.duration(until - event.start)}`);
      }
      for (const crowd of said.crowds.map(Time.crowdOf).filter(({ lane }) => LOOKS[lane])) {
        count += crowd.count;
        failed += crowd.failed;
        bar(crowd.lane, crowd.start, crowd.until, crowd.failed > 0, Words.many(crowd.count, "step"));
      }
      line.setAttribute("aria-label", `${branch.n} ${branch.name}: ${Words.many(count, "step")} in ${Time.duration(took)}, ${failed} failed`);
      cell.replaceChildren(line);
    } catch (error) {
      cell.replaceChildren(text(`Not read. ${error.message}`));
    }
  }

  /** The chat of a branch, as far as its messages lead to steps. */
  function chatOf({ take }) {
    const events = new Map();
    const thread = { ask: (rest) => Data.ask(take, rest), known: (id) => events.get(id), now: Date.now() * 1000 };
    /** Reads the steps that these messages are about, so that they can be called by their names. */
    const learn = async (items) => {
      const ids = items.flatMap(({ pieces }) => pieces).map(({ event }) => event).filter(Boolean);
      if (!ids.length) return;
      const { events: all } = await thread.ask(`/events?after=${Math.min(...ids) - 1}&limit=500`);
      for (const event of all) events.set(event.id, event);
    };
    return { thread, learn };
  }

  /** What the first or the last request of each had that the other's had not. `look(branch, event)` leads to a step. */
  async function givenOf(pair, isFirst, look) {
    const { messageRow, messagesAt, requestsBy, settingOf, sizeOf, SETTINGS, INSTRUCTIONS, PAGE } = globalThis.RecodeDebuggerContext;
    const chats = pair.map(chatOf);
    const found = await Promise.all(chats.map(({ thread }) => thread.ask(`/jump?${isFirst ? "from=0&to=next" : "to=previous"}&filter=${requestsBy(0)}`)));
    const without = pair.find((_, which) => !found[which]);
    if (without) return [text(`${nameOf(without)} sent no request to a model.`)];
    const said = await Promise.all([
      chats[0].thread.ask(`/requests/${found[0].id}`),
      chats[1].thread.ask(`/requests/${found[1].id}?against=${found[0].id}&of=${encodeURIComponent(pair[0].take)}`),
    ]);
    const { difference: it } = said[1];

    const lists = await Promise.all([it.gone, it.added].map(async (places, which) => {
      if (!places.length) return "Nothing more";
      const { thread, learn } = chats[which];
      const items = await messagesAt({ thread }, found[which], places);
      await learn(items);
      const rows = items.map((item) => messageRow(item, { thread }, found[which], (event) => look(pair[which], event)));
      return [places.length > PAGE && text(`The last ${PAGE} of ${places.length.toLocaleString("en-US")}.`), make("div", "dbg-messages", ...rows)].filter(Boolean);
    }));

    const both = it.same + it.changed.length;
    const names = (list, which) => list.filter(([, became]) => became === which).map(([name]) => name);
    const also = ["gone", "added"].map((which) => names(it.tools, which)).map((tools) => (tools.length ? `Also ${tools.join(", ")}` : ""));
    const other = it.instructions.map(([name]) => INSTRUCTIONS[name] ?? name);
    const isOne = it.alike.length === 1;
    const sentences = [
      `Both had the same ${Words.many(both, "message")}${it.alike.length ? `, and ${it.alike.length.toLocaleString("en-US")} more ${isOne ? "says" : "say"} the same in both` : ""}.`,
      it.changed.length && `${Words.many(it.changed.length, "message")} went to one of them in another form.`,
      other.length && `Instructions that differ: ${other.join(", ")}.`,
      names(it.tools, "changed").length && `Tools with another description: ${names(it.tools, "changed").join(", ")}.`,
      ...pair.filter((_, which) => !said[which].is_recorded).map((one) => `There is no recording of what ${nameOf(one)} was given. Its instructions, tools and settings are not known.`),
    ].filter(Boolean);
    const sizes = said.map(sizeOf).map(({ tokens, share, context }) => (tokens === null ? "Tokens not known"
      : `${Words.tokens(tokens)} tokens${share === null ? "" : `, ${percent(share)} of ${Words.tokens(context)}`}`));
    return [
      ...sentences.map((one) => make("p", "dbg-sentence", one)),
      make("div", "dbg-beside-box", piece("table", "table", make("thead", "", heads(pair.map(nameOf))), make(
        "tbody", "", row("Read", sizes), row("Messages", said.map(({ messages }) => messages.toLocaleString("en-US"))),
        ...it.settings.map(([name, was, is]) => row(SETTINGS[name] ?? name, [was, is].map((value) => settingOf(value, name)))),
        ...(also.some(Boolean) ? [row("Tools", also)] : []), row("Only it had", lists),
      ))),
    ];
  }

  /** Compares two branches of `group`. `bring(branch)` brings one into the folder, `step()` leads to where they began, and
   *  `look(branch, event)` to a step of one of them. */
  function open(group, pair, { bring, step, look }) {
    const node = make("div", "dbg-compare");
    const [thead, tbody] = [make("thead", ""), make("tbody", "")];
    const outcomes = make("div", "dbg-beside-box", piece("table", "table", thead, tbody));
    const part = steady();
    let [one, other] = pair.map(({ n }) => n);
    /** Which change of the files is shown: that from the one to the other, or what one of them did, by its number. */
    let what = "between";
    /** Which request of each is compared: their first ones, or their last. */
    let isFirst = false;
    isBeside ??= !globalThis.matchMedia("(max-width: 780px)").matches;

    const byNumber = (n) => group.branches.find((it) => it.n === n);

    function choice(which) {
      const mine = which === 0 ? one : other;
      const select = choiceField(group.branches.filter(({ take }) => take).map((it) => [String(it.n), nameOf(it)]), String(mine));
      select.setAttribute("aria-label", which === 0 ? "The one" : "The other");
      select.addEventListener("change", () => {
        const next = Number(select.value);
        // One that is chosen twice changes places with the other.
        if (which === 0) [one, other] = [next, next === other ? one : other];
        else [one, other] = [next === one ? other : one, next];
        what = "between";
        draw();
        node.querySelectorAll("select")[which]?.focus();
      });
      return select;
    }

    /** What they did, one below the other. */
    function stepsOf(pair_) {
      const longest = Math.max(1, ...pair_.map((it) => timeOf(it) ?? 0));
      return pair_.map((it) => {
        const cell = make("div", "");
        void drawSteps(cell, it, longest);
        return cell;
      });
    }

    /** The lines of the table, one for each thing that is known of one of them: its name, what it shows, and how that is
     *  drawn. A line is only drawn anew when it shows something else. */
    function linesOf(a, b, own) {
      const both = [a, b];
      const [left, right] = both.map((it) => new Map(factsOf(it).map((fact) => [fact[0], fact])));
      const facts = [...left.keys()].filter((name) => ![left, right].every((side) => side.get(name)[2])).map((name) => [name, [left, right].map((side) => side.get(name)[1])]);
      const said = (name, words, draw) => [name, words, () => words.map((one) => (one ? draw(one) : ""))];
      const canBring = both.map((it) => hasEnded(it) && Boolean(it.files?.changed) && it.n);
      return [
        ["Told", own, () => own.map((words) => words || "Nothing more")],
        ["Check", both.map(tagOf).map((tag) => [tag.className, tag.textContent]), () => both.map(tagOf)],
        ...facts, ["Steps", both.map((it) => [it.n, it.started_ms, it.ended_ms, it.doing, it.totals]), () => stepsOf(both)],
        said("What the check said", both.map(({ verdict }) => verdict?.text ?? ""), code),
        said("What they say themselves", both.map((it) => it.said ?? ""), (words) => words),
        ["", canBring, () => canBring.map((n) => (n ? press("button tiny", () => bring(byNumber(n)), `Bring ${n} into the folder…`) : ""))],
      ].filter(([name, shows]) => name === "Check" || shows.some(Boolean));
    }

    // ---- their files ----

    /** One of a few. Its buttons stay where they are, and with them the keys. */
    function segment(label, names, chosen, choose) {
      const mark = (button, isIt) => {
        button.classList.toggle("is-active", isIt);
        button.setAttribute("aria-pressed", String(isIt));
      };
      const box = make("div", "rebot-mode-seg", ...names.map(([value, name]) => {
        const button = press("rebot-mode-opt", () => {
          for (const one of box.children) mark(one, one === button);
          choose(value);
        }, name);
        mark(button, value === chosen);
        return button;
      }));
      box.setAttribute("role", "group");
      box.setAttribute("aria-label", label);
      return box;
    }

    function files(a, b) {
      const box = make("div", "dbg-compare-files");
      const early = [a, b].find((it) => !hasEnded(it));
      if (early) return box.append(text(`${nameOf(early)} is still at work, so its files are not compared yet.`)), box;
      const list = make("div", "dbg-changes", text("Reading"));
      const show = async () => {
        const isBetween = what === "between";
        const from = isBetween ? `against=${a.n}` : "";
        const of = isBetween ? b : byNumber(what);
        const place = `/branches/${encodeURIComponent(group.id)}/${of.n}`;
        const sides = isBetween ? [nameOf(a), nameOf(b)] : ["At the start", nameOf(of)];
        const asked = [one, other, what].join();
        const isWanted = () => [one, other, what].join() === asked && node.contains(list);
        try {
          const { files: all, count } = await Data.call(`${place}/changes${from && `?${from}`}`);
          if (!isWanted()) return;
          if (!count) return void list.replaceChildren(text(isBetween ? "Their files are the same." : "It changed no file."));
          list.replaceChildren(...all.map((file) => fileChange(
            file.path, noteOf(file), () => Data.call(`${place}/change?path=${encodeURIComponent(file.path)}${from && `&${from}`}`), { look: () => ({ isBeside, sides }) })),
          ...(count > all.length ? [text(`The first ${all.length} of ${count.toLocaleString("en-US")}.`)] : []));
        } catch (error) {
          if (isWanted()) list.replaceChildren(text(`What they changed could not be read. ${error.message}`));
        }
      };
      box.append(make("div", "dbg-head-line", make("h3", "", "Files"),
        segment("Which change", [["between", "Between them"], [a.n, `What ${a.n} changed`], [b.n, `What ${b.n} changed`]], what, (next) => { what = next; void show(); }),
        make("span", "dbg-room"),
        segment("How it is shown", [[true, "Side by side"], [false, "One column"]], isBeside, (next) => { isBeside = next; void show(); })), list);
      // It has to be in its place first: what comes for a list that is gone is not shown.
      queueMicrotask(() => { void show(); });
      return box;
    }

    // ---- what their models were given ----

    /** It is read when somebody opens it. */
    function given(a, b) {
      const body = make("div", "");
      const part = fold("What they were given", { isFolded: true }, body);
      const show = async () => {
        const early = [a, b].find((it) => !hasEnded(it));
        if (early) return body.replaceChildren(text(`${nameOf(early)} is still at work, so this is not compared yet.`));
        const list = make("div", "", text("Reading"));
        const read = async () => {
          const asked = isFirst;
          let parts;
          try {
            if (!globalThis.RecodeDebuggerContext) await loadPart("debugger-context");
            parts = await givenOf([a, b], isFirst, look);
          } catch (error) {
            parts = [text(`What they were given could not be read. ${error.message}`)];
          }
          if (asked === isFirst) list.replaceChildren(...parts);
        };
        body.replaceChildren(segment("Which request", [[true, "At the start"], [false, "At the end"]], isFirst, (next) => { isFirst = next; void read(); }), list);
        return read();
      };
      const begin = () => { if (part.open && !body.childNodes.length) void show(); };
      part.addEventListener("toggle", begin);
      begin();
      return part;
    }

    function draw() {
      const [a, b] = [byNumber(one), byNumber(other)];
      const [both, ...own] = apart(a.instruction, b.instruction);
      const choices = group.branches.filter(({ take }) => take).map(({ n }) => n);
      place(thead, [part("heads", [choices, one, other], () => heads([0, 1].map(choice)))]);
      place(tbody, linesOf(a, b, own).map(([name, shows, cells = () => shows]) => part(`line ${name}`, shows, () => row(name, cells()))));
      place(node, [
        part("both", both, () => make("p", "", "Both begin at ", press("dbg-link", step, `step ${group.event}`), both ? " and were told: " : ".", both ? make("span", "dbg-both", both) : "")),
        outcomes, part("files", [a, b].map((it) => [it.n, hasEnded(it), it.files]), () => files(a, b)), part("given", [a, b].map((it) => [it.n, hasEnded(it), it.ended_ms]), () => given(a, b)),
      ]);
    }

    const mine = {
      id: group.id,
      update(next) {
        group = next;
        draw();
      },
    };
    opened = mine;
    openSheet("Compare two branches", node, { wide: true, onClose: () => { if (opened === mine) opened = null; } });
    draw();
  }

  /** Takes in what is new of the group whose branches are compared. */
  const update = (group) => { if (opened?.id === group.id) opened.update(group); };

  globalThis.RecodeDebuggerCompare = { open, update };
})();

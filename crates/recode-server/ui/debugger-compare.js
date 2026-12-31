"use strict";
// Two branches of a chat beside each other: what they were told, what a check said of them, what they took and how they went
// about it, and their files against each other or against those they began with.
(() => {
  const Time = globalThis.RecodeDebuggerTime;
  const Words = globalThis.RecodeDebuggerWords;
  const Data = globalThis.RecodeDebuggerData;
  const { tagOf, timeOf, hasEnded, factsOf, noteOf } = globalThis.RecodeDebuggerBranches;
  const { make, press, text, code, fileChange } = globalThis.RecodeDebuggerParts;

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

  /** Compares two branches of `group`. `bring(branch)` brings one into the folder, and `step()` leads to where they began. */
  function open(group, pair, { bring, step }) {
    const node = make("div", "dbg-compare");
    let [one, other] = pair.map(({ n }) => n);
    /** Which change of the files is shown: that from the one to the other, or what one of them did, by its number. */
    let what = "between";
    let drawn = "";
    isBeside ??= !globalThis.matchMedia("(max-width: 780px)").matches;

    const byNumber = (n) => group.branches.find((it) => it.n === n);
    const nameOf = ({ n, name }) => `${n} ${name}`;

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

    /** The table: a line for each thing that is known of one of them and says something. */
    function table(a, b, own) {
      const heads = [make("td", ""), ...[0, 1].map((which) => make("th", "", choice(which)))];
      const row = (name, cells) => {
        const head = make("th", "", name);
        head.scope = "row";
        return make("tr", "", head, ...cells.map((cell) => make("td", "", ...[cell].flat())));
      };
      const [left, right] = [a, b].map((it) => new Map(factsOf(it).map((fact) => [fact[0], fact])));
      const facts = [...left.keys()].filter((name) => ![left, right].every((side) => side.get(name)[2])).map((name) => row(name, [left, right].map((side) => side.get(name)[1])));
      const said = (of, draw) => (of(a) || of(b) ? [[a, b].map((it) => (of(it) ? draw(of(it)) : ""))] : []);
      const steps = [a, b].map(() => make("div", ""));
      const longest = Math.max(1, timeOf(a) ?? 0, timeOf(b) ?? 0);
      void drawSteps(steps[0], a, longest);
      void drawSteps(steps[1], b, longest);
      const all = make("table", "dbg-beside", make("thead", "", make("tr", "", ...heads)), make("tbody", "",
        ...(own.some(Boolean) ? [row("Told", own.map((words) => words || "Nothing more"))] : []),
        row("Check", [tagOf(a), tagOf(b)]), ...facts, row("Steps", steps),
        ...said(({ verdict }) => verdict?.text, code).map((cells) => row("What the check said", cells)),
        ...said((it) => it.said, (words) => words).map((cells) => row("What they say themselves", cells)),
        row("", [a, b].map((it) => (hasEnded(it) && it.files?.changed ? press("button tiny", () => bring(it), `Bring ${it.n} into the folder…`) : ""))),
      ));
      // A narrow page lays its lines out anew, and a browser then no longer says by itself that this is a table.
      all.setAttribute("role", "table");
      for (const [which, role] of [["tr", "row"], ["td", "cell"], ["thead th", "columnheader"], ["tbody th", "rowheader"]]) {
        for (const one of all.querySelectorAll(which)) one.setAttribute("role", role);
      }
      return all;
    }

    // ---- their files ----

    function segment(label, names, chosen, choose) {
      const box = make("div", "rebot-mode-seg", ...names.map(([value, name]) => {
        const button = press("rebot-mode-opt", () => choose(value), name);
        button.classList.toggle("is-active", value === chosen);
        button.setAttribute("aria-pressed", String(value === chosen));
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
      const again = () => box.replaceWith(files(a, b));
      box.append(make("div", "dbg-head-line", make("h3", "", "Files"),
        segment("Which change", [["between", "Between them"], [a.n, `What ${a.n} changed`], [b.n, `What ${b.n} changed`]], what, (next) => { what = next; again(); }),
        make("span", "dbg-room"),
        segment("How it is shown", [[true, "Side by side"], [false, "One column"]], isBeside, (next) => { isBeside = next; again(); })), list);
      // It has to be in its place first: what comes for a list that is gone is not shown.
      queueMicrotask(() => { void show(); });
      return box;
    }

    function draw() {
      const [a, b] = [byNumber(one), byNumber(other)];
      drawn = JSON.stringify([a, b]);
      const [both, ...own] = apart(a.instruction, b.instruction);
      node.replaceChildren(
        make("p", "", "Both begin at ", press("dbg-link", step, `step ${group.event}`), both ? " and were told: " : ".", both ? make("span", "dbg-both", both) : ""),
        make("div", "dbg-beside-box", table(a, b, own)), files(a, b),
      );
    }

    const mine = {
      id: group.id,
      update(next) {
        group = next;
        if (JSON.stringify([byNumber(one), byNumber(other)]) !== drawn) draw();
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

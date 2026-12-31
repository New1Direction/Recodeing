"use strict";
// What the tabs of the debugger are put together from: facts, parts that can be folded, lines that lead to a step, texts of
// any length, the words of a message, bars that show how something is made up, and tables.
(() => {
  const Time = globalThis.RecodeDebuggerTime;
  const Words = globalThis.RecodeDebuggerWords;

  /** A field of a call that is no longer than this stands beside its name. */
  const SHORT = 80;
  /** While the agent works, what is told of the whole chat is read again after this time at the soonest, in milliseconds. */
  const CALM = 2000;
  /** When somebody is just doing something with it, it is looked at again after this time. */
  const SOON = 300;

  const make = (tag, className, ...content) => {
    const node = document.createElement(tag);
    if (className) node.className = className;
    node.append(...content.filter((one) => one !== null && one !== undefined && one !== false));
    return node;
  };
  const press = (className, run, ...content) => {
    const button = make("button", className, ...content);
    button.type = "button";
    button.addEventListener("click", run);
    return button;
  };
  const text = (one) => make("p", "dbg-aside", one);

  /** Has `box` hold these parts, in this order. One that is there already stays, with what is selected in it and with a press
   *  on it that has only just begun. The one that has the keys never moves: the others go around it. */
  function place(box, wanted) {
    for (const one of [...box.childNodes]) if (!wanted.includes(one)) one.remove();
    if (!wanted.length) return;
    const there = wanted.filter((one) => one.parentNode === box);
    const still = wanted.indexOf(there.find((one) => one.contains(document.activeElement)) ?? there[0] ?? wanted[0]);
    if (!there.length) box.append(wanted[still]);
    for (let at = still - 1; at >= 0; at -= 1) if (wanted[at].nextSibling !== wanted[at + 1]) box.insertBefore(wanted[at], wanted[at + 1]);
    for (let at = still + 1; at < wanted.length; at += 1) if (wanted[at].previousSibling !== wanted[at - 1]) box.insertBefore(wanted[at], wanted[at - 1].nextSibling);
  }
  /** Keeps the parts of something that is drawn again and again: `(name, shows, make)` makes one anew only when what it
   *  `shows` is something else. So what is pressed in it has to look up what it is about. */
  function steady() {
    const parts = new Map();
    return (name, shows, anew) => {
      const now = JSON.stringify(shows);
      if (parts.get(name)?.now !== now) parts.set(name, { now, part: anew() });
      return parts.get(name).part;
    };
  }

  /** The parts that the person folded or opened themselves, by name. They stay so in the next step, too. */
  const folded = new Map();

  /** A part of the details with a name, which is folded at first when `isFolded`. `key` is its name without numbers. */
  function fold(name, { key = name, isFolded = false }, ...content) {
    const summary = make("summary", "", name);
    const part = make("details", "dbg-part", summary, ...content);
    part.open = !(folded.get(key) ?? isFolded);
    // A press comes before the change, and also when it is made with a key.
    summary.addEventListener("click", () => folded.set(key, part.open));
    return part;
  }
  const section = (name, ...content) => fold(name, {}, ...content);

  /** A step as a line that leads to it. `took` stands in for how long it took. */
  function line(event, now, pick, note = "", took = event.end === event.start ? "" : Time.duration((event.end ?? now) - event.start)) {
    const { title, about, isCode } = Words.named(event);
    const state = event.state === "done" ? "" : Words.stateOf(event.state)[0];
    const row = press(
      `dbg-row lane-${event.lane} is-${event.state}`, () => pick(event), make("span", "dbg-dot"), make("span", "dbg-row-title", title),
      make(isCode ? "code" : "span", "dbg-row-about", about), make("span", "dbg-row-facts", [Words.whose(event), state, note, took].filter(Boolean).join(", ")),
    );
    row.title = about;
    return row;
  }

  const lines = (events, now, pick) => make("div", "dbg-rows-of", ...events.map((event) => line(event, now, pick)));

  /** `[name, value, note]` for each of them, as far as they are known. */
  function facts(list) {
    const known = list.filter((one) => one && one[1] !== "" && one[1] !== null && one[1] !== undefined);
    return make("dl", "dbg-facts", ...known.map(([name, value, note]) => {
      const fact = make("div", "", make("dt", "", name), make("dd", "", value));
      if (note) fact.title = note;
      return fact;
    }));
  }

  function code(what) {
    const box = make("pre", "dbg-text", what);
    box.tabIndex = 0;
    return box;
  }

  /** A text, and a way to all of it when only its beginning came. */
  function longText(what, bytes, whole) {
    const isCut = new TextEncoder().encode(what).length < bytes;
    return make("div", "dbg-long", code(what), isCut && press("button tiny", whole, `Show all ${Words.bytes(bytes)}`));
  }

  /** What a call was asked, field by field. */
  function fields(value) {
    const short = (one) => (typeof one === "string" ? one : JSON.stringify(one));
    const box = make("dl", "dbg-fields");
    for (const [name, one] of Object.entries(value)) {
      if (one === null || one === undefined || one === "") continue;
      const isList = Array.isArray(one) && one.every((item) => typeof item === "string");
      const said = isList ? one.join("\n") : typeof one === "object" ? JSON.stringify(one, null, 2) : short(one);
      const isShort = said.length <= SHORT && !said.includes("\n");
      box.append(make("div", isShort ? "is-short" : "", make("dt", "", name.replaceAll("_", " ")), make("dd", "", isShort ? make("code", "", said) : code(said))));
    }
    return box;
  }

  /** What a call answered, below the call that it is the answer to. */
  function result(one, pick, seat, whole) {
    const call = one.event && seat.thread.known(one.event);
    const tool = one.tool ? Words.verbOf(one.tool, false) : "A call";
    const notes = [one.is_error && "failed", one.is_cut && "cut by the tool", one.pictures && Words.many(one.pictures, "picture")].filter(Boolean);
    const name = make("p", "dbg-result", call ? press("dbg-link", () => pick(call), `${tool} ${Words.named(call).about}`) : tool, notes.length ? ` (${notes.join(", ")})` : "");
    return make("div", one.is_error ? "is-failed" : "", name, one.text ? longText(one.text, one.bytes, whole) : text("It answered nothing."));
  }

  /** The words of a message, and what else it had. `whole` shows all of it, when only its beginning is here. */
  function pieces(message, pick, seat, whole = null) {
    const box = make("div", "dbg-said");
    let isCut = false;
    for (const one of message) {
      if (one.piece === "text") {
        box.append(make("p", "", one.text));
        isCut ||= new TextEncoder().encode(one.text).length < one.bytes;
      } else if (one.piece === "thought") box.append(text(`It thought first (${Words.bytes(one.bytes)}). What a model thinks is not shown here.`));
      else if (one.piece === "call") {
        const event = one.event && seat.thread.known(one.event);
        box.append(event ? line(event, seat.thread.now, pick) : text(`Asked for ${Words.verbOf(one.tool, true)}: ${one.text}`));
      } else if (one.piece === "result") box.append(result(one, pick, seat, whole));
      else if (one.piece === "picture") box.append(text("A picture"));
      else if (one.piece === "document") box.append(text(one.name ? `A document, ${one.name}` : "A document"));
      else box.append(text("Something that only the provider can read"));
    }
    if (isCut && whole) box.append(press("button tiny", whole, "Show all of it"));
    return box;
  }

  /** What is not known about the files of a moment, so that nobody takes them for exact. */
  function unknowns(gaps) {
    if (!gaps.length) return [];
    const said = ({ text: what, paths, count }) => make("li", "", count > 1 && !paths.length ? `${what} (${count})` : what,
      ...paths.flatMap((path, at) => [at ? ", " : " ", make("code", "", path)]), count > paths.length && paths.length ? ` and ${count - paths.length} more` : "");
    return [make("h3", "", "Not everything is known"), make("ul", "dbg-back-list", ...gaps.map(said))];
  }

  /** A file with what changed in it, which is read when it is opened. `read()` gives `{ file, unknown, why }`, and `after(said)`
   *  is what else stands below. `look()` says how the lines are drawn. */
  function fileChange(path, note, read, { after = () => [], look = () => ({}) } = {}) {
    const body = make("div", "dbg-change-body");
    const it = make("details", "dbg-change", make("summary", "", make("code", "", path), make("span", "dbg-row-facts", note)), body);
    it.addEventListener("toggle", async () => {
      if (!it.open || body.childNodes.length) return;
      body.append(text("Reading"));
      try {
        const [said] = await Promise.all([read(), loadPart("diff-view", { hasStyle: true })]);
        body.replaceChildren(...(said.unknown ? [text(`What changed cannot be shown. ${said.why ?? ""}`)] : []), ...(said.file ? [globalThis.RecodeDiff.draw(said.file, look())] : []), ...after(said));
      } catch (error) {
        body.replaceChildren(text(`This could not be read. ${error.message}`));
        // Opened anew, it is read again.
        it.addEventListener("toggle", () => body.replaceChildren(), { once: true });
      }
    });
    return it;
  }

  /** A tick with what it says. */
  function tick(says) {
    const box = make("input", "");
    box.type = "checkbox";
    const said = make("span", "", says);
    return { box, said, node: make("label", "tick", box, said) };
  }

  /** A file that a tick takes along or leaves out, with what changes in it. `label` says what the tick does. */
  function fileTick({ path, label, isOn, note }, read, changed, after) {
    const box = make("input", "");
    box.type = "checkbox";
    box.checked = isOn;
    box.setAttribute("aria-label", label);
    box.addEventListener("change", changed);
    return { path, box, node: make("div", "dbg-back-file", box, fileChange(path, note, read, { after })) };
  }

  /** What came of replacing files, in place of what asked for it: `says`, what stayed as it was, `more`, and the way back. */
  function outcome(content, says, { left, checkpoint }, ...more) {
    const said = make("p", "", says);
    said.setAttribute("role", "status");
    const undo = press("button", () => {
      undo.disabled = true;
      const say = (what, tone) => {
        said.textContent = what;
        if (tone !== "ok") undo.disabled = !tone;
        // What was said of the files is not true any more.
        else for (const one of [undo, ...about]) one.remove();
      };
      void rewindToCheckpoint(checkpoint.id, { summary: undoneSummary, say });
    }, "Undo");
    const close = press("button primary", closeSheet, "Done");
    const stays = left.map(({ path, why }) => make("li", "", make("code", "", path), " ", why));
    const about = [...(stays.length ? [make("h3", "", "Left as they are"), make("ul", "dbg-back-list", ...stays)] : []), ...more];
    content.replaceChildren(
      said, ...about,
      make("div", "sheet-actions", ...(checkpoint ? [undo] : []), close),
    );
    close.focus();
    void loadChanges();
  }

  /** A field for an amount of dollars. `micro` is what stands in it, in micro-dollars, or null when that is no amount. */
  function amount(first = null) {
    const field = textField({ inputMode: "decimal", autocomplete: "off" });
    const it = {
      field,
      get micro() {
        const value = field.value.trim();
        const micro = /^\d+(?:\.\d+)?$/.test(value) ? globalThis.RecodeDollars.micro(Number(value)) : null;
        return micro > 0 ? micro : null;
      },
      put(micro) { field.value = globalThis.RecodeDollars.text(micro, "exact").replace(/[$,]/g, ""); },
    };
    if (first !== null) it.put(first);
    return it;
  }

  /** An amount that is proposed: the next five cents above what it has to be. */
  const inFives = (micro) => Math.ceil(micro / 50_000) * 50_000;

  const percent = (part) => (part > 0 && part < 0.01 ? "< 1 %" : `${Math.round(part * 100)} %`);

  /** How something is made up: one bar, and below it each part with its number. `list`: `{ name, value, shown, look, pick }`. */
  function shares(name, list) {
    const parts = list.filter((one) => one.value > 0);
    const all = parts.reduce((sum, one) => sum + one.value, 0);
    if (!all) return null;
    const told = (one) => `${one.name}: ${one.shown}, ${percent(one.value / all)}`;
    const bar = make("div", "dbg-shares", ...parts.map((one) => {
      const part = make("span", `look-${one.look}`);
      part.style.flexGrow = String(one.value / all);
      part.title = told(one);
      return part;
    }));
    bar.setAttribute("role", "img");
    bar.setAttribute("aria-label", `${name}. ${parts.map(told).join("; ")}`);
    return make("div", "dbg-made-of", bar, make("ul", "dbg-legend", ...parts.map((one) => make(
      "li", "", make("span", `dbg-key look-${one.look}`), make("span", "", one.name), make("span", "dbg-number", one.shown), make("span", "dbg-number is-share", percent(one.value / all)),
    ))));
  }

  /** A table. `columns`: names, of which the first is that of the rows. `rows`: `{ name, about, share, cells, look, run }`, where
   *  `share` is how much of the longest one it is, where that says something. */
  function table(columns, rows) {
    const head = make("tr", "", ...columns.map((name) => Object.assign(make("th", "", name), { scope: "col" })));
    return make("table", "dbg-table", make("thead", "", head), make("tbody", "", ...rows.map((row) => {
      const length = row.share === undefined ? null : make("span", `dbg-length look-${row.look}`);
      if (length) length.style.width = `${(Math.max(0, Math.min(1, row.share)) * 100).toFixed(1)}%`;
      const name = make("th", "", row.run ? press("dbg-link", row.run, row.name) : row.name, row.about ? make("span", "dbg-row-facts", row.about) : null, length);
      name.scope = "row";
      return make("tr", "", name, ...row.cells.map((cell) => make("td", "", cell)));
    })));
  }

  /** The `show` of a tab that tells something of the whole chat, or of the marked part of it: it reads that when it is opened,
   *  and again when the chat has gone on. `address(seat)` is where, and `draw(seat, said)` shows it. True from `draw` means that
   *  there is more to come soon. */
  function following(hands, node, address, draw) {
    /** Whether the person is just pressing something in it, or has selected a part of it. That is not taken away. */
    const isInUse = () => {
      const marked = getSelection();
      return node.matches(":active") || Boolean(marked && !marked.isCollapsed && node.contains(marked.anchorNode));
    };
    let part = null;
    let state = "";
    let askedAt = 0;
    let later = 0;
    let asking = null;

    const wait = (seat, ms) => {
      clearTimeout(later);
      later = setTimeout(() => { if (hands.seat === seat && node.isConnected) show(seat); }, ms);
    };

    async function read(seat, where, isAgain) {
      asking?.abort();
      const mine = new AbortController();
      asking = mine;
      askedAt = performance.now();
      try {
        const said = await seat.thread.ask(where, { signal: mine.signal });
        if (mine.signal.aborted) return;
        const isLater = isAgain && isInUse();
        if (!isLater && !draw(seat, said)) return;
        state = "";
        wait(seat, isLater ? SOON : CALM);
      } catch (error) {
        if (mine.signal.aborted) return;
        // It is read again when somebody comes back to it.
        part = null;
        node.replaceChildren(text(`This could not be read. ${error.message}`));
      }
    }

    function show(seat) {
      const { thread } = seat;
      const where = address(seat);
      const nextPart = `${seat.take} ${where}`;
      const nextState = [thread.count, thread.last, thread.isOpen].join();
      if (nextPart === part && nextState === state) return;
      const isAgain = nextPart === part;
      const left = Math.max(askedAt + CALM - performance.now(), isInUse() ? SOON : 0);
      if (isAgain && left > 0) return wait(seat, left);
      clearTimeout(later);
      [part, state] = [nextPart, nextState];
      void read(seat, where, isAgain);
    }
    return show;
  }

  globalThis.RecodeDebuggerParts = { make, press, text, place, steady, fold, section, line, lines, facts, code, longText, fields, pieces, unknowns, fileChange, fileTick, outcome, tick, amount, inFives, percent, shares, table, following };
})();

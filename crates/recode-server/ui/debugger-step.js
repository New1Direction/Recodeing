"use strict";
// One step of a chat in the debugger: what it was, what went in and what came out, the files it changed, how long it took and
// what it cost, what it belongs to, and what a failure came from.
(() => {
  const Time = globalThis.RecodeDebuggerTime;
  const Words = globalThis.RecodeDebuggerWords;

  const EFFECTS = {
    read_only: "Only reads",
    idempotent_effect: "Changes things, safe to repeat",
    non_idempotent_effect: "Can change things, not safe to repeat",
  };
  const ENDS = { end_turn: "Finished", tool_use: "Asked for tools", max_tokens: "Reached its limit", refusal: "Declined", stop_sequence: "Finished", pause: "Paused" };
  const CHANGES = { added: "New", deleted: "Deleted", changed: "", permissions: "Permissions" };
  /** What only this computer and this chat are about can be long. The rest of a text comes when it is asked for. */
  const SHORT = 80;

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

  /** A part of the details with a name. What the person folds stays folded in the next step, too. */
  const folded = new Set();
  function section(name, ...content) {
    const fold = make("details", "dbg-part", make("summary", "", name), ...content);
    fold.open = !folded.has(name);
    fold.addEventListener("toggle", () => {
      if (fold.open) folded.delete(name);
      else folded.add(name);
    });
    return fold;
  }

  /** A step as a line that leads to it. */
  function line(event, now, pick, note = "") {
    const { title, about, isCode } = Words.named(event);
    const state = event.state === "done" ? "" : Words.stateOf(event.state)[0];
    const took = event.end === event.start ? "" : Time.duration((event.end ?? now) - event.start);
    const row = press(
      `dbg-row lane-${event.lane} is-${event.state}`, () => pick(event), make("span", "dbg-dot"), make("span", "dbg-row-title", title),
      make(isCode ? "code" : "span", "dbg-row-about", about), make("span", "dbg-row-facts", [note, state, took].filter(Boolean).join(", ")),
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

  function code(text) {
    const box = make("pre", "dbg-text", text);
    box.tabIndex = 0;
    return box;
  }

  /** A text, and a way to all of it when only its beginning came. */
  function longText(text, bytes, whole) {
    const isCut = new TextEncoder().encode(text).length < bytes;
    return make("div", "dbg-long", code(text), isCut && press("button tiny", whole, `Show all ${Words.bytes(bytes)}`));
  }

  /** What a call was asked, field by field. */
  function fields(value) {
    const short = (one) => (typeof one === "string" ? one : JSON.stringify(one));
    const box = make("dl", "dbg-fields");
    for (const [name, one] of Object.entries(value)) {
      if (one === null || one === undefined || one === "") continue;
      const isList = Array.isArray(one) && one.every((item) => typeof item === "string");
      const text = isList ? one.join("\n") : typeof one === "object" ? JSON.stringify(one, null, 2) : short(one);
      const isShort = text.length <= SHORT && !text.includes("\n");
      box.append(make("div", isShort ? "is-short" : "", make("dt", "", name.replaceAll("_", " ")), make("dd", "", isShort ? make("code", "", text) : code(text))));
    }
    return box;
  }

  /** The words of a message, and what else it had. */
  function pieces(message, pick, seat) {
    const box = make("div", "dbg-said");
    for (const one of message) {
      if (one.piece === "text") box.append(make("p", "", one.text));
      else if (one.piece === "thought") box.append(make("p", "dbg-aside", `It thought first (${Words.bytes(one.bytes)}). What a model thinks is not shown here.`));
      else if (one.piece === "call") {
        const event = one.event && seat.thread.known(one.event);
        box.append(event ? line(event, seat.thread.now, pick) : make("p", "dbg-aside", `Asked for ${Words.verbOf(one.tool, true)}: ${one.text}`));
      } else if (one.piece === "picture") box.append(make("p", "dbg-aside", "A picture"));
      else if (one.piece === "document") box.append(make("p", "dbg-aside", one.name ? `A document, ${one.name}` : "A document"));
      else if (one.piece === "result") box.append(code(one.text));
      else box.append(make("p", "dbg-aside", "Something that only the provider can read"));
    }
    return box;
  }

  /** The lines that a call wanted to change, when it says so itself. */
  function wish(input) {
    if (!Array.isArray(input?.edits) || !input.edits.every((edit) => typeof edit?.old_text === "string" && typeof edit?.new_text === "string")) return null;
    const signed = (text, sign) => (text ? text.replace(/\n$/, "").split("\n").map((one) => sign + one) : []);
    return input.edits.map((edit) => ({
      path: edit.path ?? "", status: "M",
      hunks: [{ header: "", lines: [...signed(edit.old_text, "-"), ...signed(edit.new_text, "+")] }],
    }));
  }

  function tab(hands) {
    const head = make("header", "dbg-head");
    const rest = make("div", "dbg-rest");
    const node = make("div", "dbg-step-view", head, rest);
    let shown = "";
    let asking = null;

    // ---- what is known at once ----

    function drawHead(seat, event, led = []) {
      const { title, about, isCode } = Words.named(event);
      const [state, tone] = Words.stateOf(event.state);
      const chain = make("nav", "dbg-chain");
      chain.setAttribute("aria-label", "Part of");
      for (const above of [...led].reverse()) {
        chain.append(press("dbg-link", () => hands.pick(above), Words.named(above).title), make("span", "", "›"));
      }
      if (led.length) chain.append(make("span", "is-here", title));
      head.replaceChildren(
        make("div", "dbg-head-line",
          make("h3", "", title), event.state === "done" ? null : make("span", `bots-pill tone-${tone}`, state),
          make("span", "dbg-room"), press("button tiny", () => { if (!hands.toChat(event)) hands.say("This step has no place in the chat."); }, "Show in chat")),
        ...(about ? [make(isCode ? "code" : "p", "dbg-about", about)] : []),
        ...(led.length ? [chain] : []),
      );
    }

    function timing(seat, event) {
      const { now } = seat.thread;
      const isMoment = event.start === event.end;
      const waited = event.mid ? event.mid - event.start : null;
      const took = isMoment ? "" : event.end ? Time.duration(event.end - event.start) : `${Time.duration(now - event.start)} so far`;
      return [
        [isMoment ? "At" : "Began", Time.timeOfDay(event.start, 1000), new Date(event.start / 1000).toLocaleString()],
        ["Took", took],
        event.kind === "request" && ["First word after", waited === null ? "" : Time.duration(waited)],
        event.kind === "tool" && ["Waited before that", waited ? Time.duration(waited) : ""],
      ];
    }

    // ---- what the server says of it ----

    function ofRequest({ request, event }) {
      if (!request) return [];
      const { usage, cost, context, stop } = request;
      const isKnown = Object.values(usage).some((one) => one !== null && one !== undefined);
      const carried = isKnown ? (usage.input ?? 0) + (usage.cache_read ?? 0) + (usage.cache_write ?? 0) : null;
      const share = carried !== null && context ? `${Words.tokens(carried)}, ${Math.max(0.1, (carried / context) * 100).toFixed(carried / context < 0.1 ? 1 : 0)} % of its window` : "";
      const reason = typeof stop === "string" ? stop : stop?.reason;
      return [
        ["Request", `Number ${request.step} of its turn`],
        ["Read", isKnown ? `${Words.tokens(carried)} tokens` : "Tokens not known", share],
        usage.cache_read ? ["From the cache", `${Words.tokens(usage.cache_read)} tokens`] : null,
        usage.cache_write ? ["Into the cache", `${Words.tokens(usage.cache_write)} tokens`] : null,
        ["Wrote", isKnown ? `${Words.tokens(usage.output)} tokens` : ""],
        usage.reasoning ? ["Of that, thinking", `${Words.tokens(usage.reasoning)} tokens`] : null,
        ["Cost", cost === null ? "Not known" : Words.money(cost), "By the price list and the tokens that the provider reported. The provider does not report a cost."],
        ["Window in use", share.split(", ")[1] ?? ""],
        ["Ended", ENDS[reason] ?? (reason ? reason.replaceAll("_", " ") : "")],
      ];
    }

    function ofCommand({ command, call, parts }) {
      const it = command ?? null;
      const ran = parts.find((one) => one.kind === "command");
      return [
        it && ["Exit code", it.exit === null ? "Not known" : String(it.exit)],
        it && ["Processor", it.cpu === null ? "" : Time.duration(it.cpu)],
        it && ["Most memory", it.peak === null ? "" : Words.bytes(it.peak)],
        ran && ["Where", Words.named(ran).title.replace(/^\S+ /, "")],
        call && ["Effect", EFFECTS[call.effect] ?? ""],
      ];
    }

    const text = (one) => make("p", "dbg-aside", one);

    function why({ event, reason, call, request }) {
      const code = reason ?? call?.code ?? request?.code;
      // What a request failed with stands in its line.
      if (!code || event.state === "done" || (event.kind === "request" && code === event.label)) return null;
      const said = { exit_1: "It ended with exit code 1.", changed_since_read: "The file was changed after the agent had read it, so the edit was refused.", not_read: "The agent had not read the file yet, so the edit was refused." }[code];
      return make("p", `dbg-why is-${event.state}`, said ?? code.replaceAll("_", " "));
    }

    function change(seat, file) {
      const what = CHANGES[file.what] ?? (file.times > 1 ? `Changed ${file.times} times` : "");
      const body = make("div", "dbg-change-body");
      const fold = make("details", "dbg-change", make("summary", "", make("code", "", file.path), make("span", "dbg-row-facts", what)), body);
      fold.addEventListener("toggle", async () => {
        if (!fold.open || body.childNodes.length) return;
        body.append(text("Reading"));
        try {
          const [said] = await Promise.all([
            seat.thread.ask(`/events/${file.event}/change?path=${encodeURIComponent(file.path)}`), loadPart("diff-view", { hasStyle: true }),
          ]);
          const modes = said.modes?.[0] !== said.modes?.[1] && said.file?.status === "M" ? `Permissions ${said.modes.join(" to ")}` : "";
          body.replaceChildren(
            ...(said.unknown ? [text(`What changed is not known: ${said.unknown}`)] : []),
            ...(said.file ? [globalThis.RecodeDiff.draw(said.file, {})] : []),
            ...(said.file && !said.is_whole ? [text("Recodeing kept only a part of this file, so the lines can be incomplete.")] : []),
            ...(modes ? [text(modes)] : []),
          );
        } catch (error) {
          body.replaceChildren(text(`This could not be read. ${error.message}`));
        }
      });
      return fold;
    }

    function input(said, whole) {
      const { value, text: beginning, bytes } = said.input;
      if (value === null) return section("Input", longText(beginning, bytes, whole));
      const edits = wish(value);
      if (!edits) return section("Input", typeof value === "object" && !Array.isArray(value) ? fields(value) : code(JSON.stringify(value, null, 2)));
      const box = make("div", "dbg-wish");
      const part = section(said.files_count > 0 ? "What it wanted to change" : "Input", box);
      // The lines that did change are shown below, so the wish is only opened by a press.
      if (said.files_count > 0) part.open = false;
      void loadPart("diff-view", { hasStyle: true }).then(() => box.append(...edits.flatMap((file) => [make("code", "dbg-path", file.path), globalThis.RecodeDiff.draw(file, {})])));
      return part;
    }

    async function trail(seat, event, signal) {
      const box = make("div");
      const said = await seat.thread.ask(`/trail/${event.id}`, { signal });
      const { now } = seat.thread;
      const row = (one, note) => line(one, now, hands.pick, note);
      const group = (title, ...rows) => { if (rows.length) box.append(make("h4", "", title), make("div", "dbg-rows-of", ...rows)); };
      group("Failed inside it", ...said.inside.filter((one) => one.is_proven).map((one) => row(one.event)));
      group("Perhaps because of this", ...said.inside.filter((one) => !one.is_proven).map((one) => row(one.event)));
      if (said.first && said.first.id !== event.id) group("The first thing that failed in this turn", row(said.first));
      if (said.suspects?.files.length) {
        const { suspects } = said;
        box.append(
          make("h4", "", suspects.has_passed ? "Suspected: changed since this last passed" : "Suspected: changed earlier in this turn"),
          make("div", "dbg-rows-of", ...suspects.files.map((file) => press("dbg-row lane-files", () => { void seat.thread.event(file.call ?? file.event).then((one) => one && hands.pick(one)); },
            make("span", "dbg-dot"), make("code", "dbg-row-about", file.path), make("span", "dbg-row-facts", file.is_named ? "named in the output" : "")))),
          text("This is a guess from the order of things, not a proof."),
        );
      }
      group("The same was tried again", ...said.again.map((one) => row(one)));
      group(said.later_count > said.later.length ? `Failed after this, the first ${said.later.length} of ${said.later_count}` : "Failed after this", ...said.later.map((one) => row(one)));
      return box.childNodes.length ? section("What it came from", box) : null;
    }

    function drawRest(seat, said, whole) {
      const { event, parts, files, output, message } = said;
      const { now } = seat.thread;
      const names = { message: "Message", request: "Reply", helper: "What it was told" };
      rest.replaceChildren(...[
        why(said),
        facts([...timing(seat, event), ...ofRequest(said), ...ofCommand(said)]),
        message?.length ? section(names[event.kind] ?? "Message", pieces(message, hands.pick, seat)) : null,
        said.input ? input(said, whole) : null,
        output ? section("Output", output.text ? longText(output.text, output.bytes, whole) : text("Nothing."), output.pictures ? text(Words.many(output.pictures, "picture")) : null) : null,
        files.length ? section(Words.many(said.files_count, "changed file"), make("div", "dbg-changes", ...files.map((file) => change(seat, file))), said.files_count > files.length ? text(`The first ${files.length} of them.`) : null) : null,
        parts.length ? section(event.kind === "turn" ? "What happened in it" : "What it started", lines(parts, now, hands.pick), said.has_more_parts ? text(`The first ${parts.length} of them. The list on the left has all.`) : null) : null,
      ].filter(Boolean));
      const first = files.length === 1 ? rest.querySelector(".dbg-change") : null;
      if (first) first.open = true;
    }

    async function show(seat) {
      const event = seat.picked;
      if (!event) {
        shown = "";
        head.replaceChildren();
        rest.replaceChildren(text("Pick a step to see what it was."));
        return;
      }
      const key = [seat.take, event.id, event.state, event.end].join();
      if (key === shown) return;
      const isOther = !shown.startsWith(`${seat.take},${event.id},`);
      shown = key;
      asking?.abort();
      const mine = new AbortController();
      asking = mine;
      const { signal } = mine;
      if (isOther) drawHead(seat, event);
      try {
        const read = async (isWhole) => {
          const said = await seat.thread.ask(`/events/${event.id}${isWhole ? "?whole=true" : ""}`, { signal });
          if (signal.aborted) return;
          drawHead(seat, said.event, said.led);
          drawRest(seat, said, () => { void read(true).catch(fail); });
          if (!/^(?:failed|unknown|stopped)$/.test(said.event.state)) return;
          const more = await trail(seat, said.event, signal);
          if (more && !signal.aborted) rest.append(more);
        };
        await read(false);
      } catch (error) {
        fail(error);
      }
      function fail(error) {
        if (signal.aborted) return;
        shown = "";
        rest.replaceChildren(text(`This step could not be read. ${error.message}`));
      }
    }

    return { node, show };
  }

  globalThis.RecodeDebuggerStep = { tab, line, facts, section };
})();

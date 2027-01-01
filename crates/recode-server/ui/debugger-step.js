"use strict";
// One step of a chat in the debugger: what it was, what went in and what came out, the files it changed, how long it took and
// what it cost, what it belongs to, and what a failure came from.
(() => {
  const Time = globalThis.RecodeDebuggerTime;
  const Words = globalThis.RecodeDebuggerWords;
  const { make, press, text, fold, section, line, lines, facts, code, longText, fields, pieces, fileChange } = globalThis.RecodeDebuggerParts;

  const EFFECTS = {
    read_only: "Only reads",
    idempotent_effect: "Changes things, safe to repeat",
    non_idempotent_effect: "Can change things, not safe to repeat",
  };
  const ENDS = {
    end_turn: "Finished", tool_use: "Asked for tools", max_tokens: "Reached its limit", refusal: "Declined", pause_turn: "Paused",
    cancelled: "Stopped", different_model: "Another model answered", details_withheld: "Finished",
  };
  /** The states of a step that did not end well, so that it has something that it came from. */
  const HAS_TRAIL = /^(?:failed|unknown|stopped)$/;
  const CHANGES = { added: "New", deleted: "Deleted", changed: "", permissions: "Permissions" };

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
    /** Asks what going back to just before a step would do, for all files or for `only` one. */
    async function goBack(seat, event, only = null) {
      try {
        await loadPart("debugger-moment");
        await globalThis.RecodeDebuggerMoment.open(seat, event, { only, pick: hands.pick });
      } catch (error) {
        hands.say(error.message);
      }
    }

    const head = make("header", "dbg-head");
    const rest = make("div", "dbg-rest");
    const node = make("div", "dbg-step-view", head, rest);
    let shown = "";
    let asking = null;

    // ---- what is known at once ----

    function drawHead(seat, event, led = []) {
      const { title, about, isCode } = Words.named(event);
      const [state, tone] = Words.stateOf(event.state);
      const { isBranch } = seat.thread;
      const isCheckpoint = !isBranch && Words.isCheckpoint(event);
      // Where no agent can go on, a branch begins at the checkpoint before.
      const from = isCheckpoint ? "from here" : "before this";
      const chain = make("nav", "dbg-chain");
      chain.setAttribute("aria-label", "Part of");
      for (const above of [...led].reverse()) {
        chain.append(press("dbg-link", () => hands.pick(above), Words.named(above).title), make("span", "", "›"));
      }
      if (led.length) chain.append(make("span", "is-here", title));
      head.replaceChildren(
        make("div", "dbg-head-line",
          make("h3", "", title), event.state === "done" ? null : make("span", `bots-pill tone-${tone}`, state),
          isCheckpoint && Object.assign(make("span", "bots-pill dbg-checkpoint", "Checkpoint"), { title: "An agent can go on from here. What it knew at this point is saved." }),
          make("span", "dbg-room"),
          /^(?:turn|helper)$/.test(event.kind) && press("button tiny", () => { void hands.totals(event); }, "Its totals"),
          // The chat below is not that of a branch, and the folder of a branch is gone when it has ended.
          ...(isBranch ? [] : [
            press("button tiny", () => { if (!hands.toChat(event)) hands.say("This step has no place in the chat."); }, "Show in chat"),
            press("button tiny", () => { void goBack(seat, event); }, "Go back…"),
            press("button tiny", () => { void hands.fork(event, { title: `Fork ${from}` }); }, `Fork ${from}…`),
          ])),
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
      return [
        ["Request", `Number ${request.step} of its turn`],
        ["Read", isKnown ? `${Words.tokens(carried)} tokens` : "Tokens not known", share],
        usage.cache_read ? ["From the cache", `${Words.tokens(usage.cache_read)} tokens`] : null,
        usage.cache_write ? ["Into the cache", `${Words.tokens(usage.cache_write)} tokens`] : null,
        ["Wrote", isKnown ? `${Words.tokens(usage.output)} tokens` : ""],
        usage.reasoning ? ["Of that, thinking", `${Words.tokens(usage.reasoning)} tokens`] : null,
        ["Cost", cost === null ? "Not known" : Words.money(cost), "By the price list and the tokens that the provider reported. The provider does not report a cost."],
        ["Window in use", share.split(", ")[1] ?? ""],
        ["Ended", ENDS[stop] ?? (stop ?? "").replaceAll("_", " ")],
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

    function why({ event, reason, call, request }) {
      const code = reason ?? call?.code ?? request?.code;
      // What a request failed with stands in its line.
      if (!code || event.state === "done" || (event.kind === "request" && code === event.label)) return null;
      const said = { exit_1: "It ended with exit code 1.", cancelled: "It was stopped before it was done.", changed_since_read: "The file was changed after the agent had read it, so the edit was refused.", not_read: "The agent had not read the file yet, so the edit was refused." }[code];
      return make("p", `dbg-why is-${event.state}`, said ?? code.replaceAll("_", " "));
    }

    function change(seat, file) {
      const what = CHANGES[file.what] ?? (file.times > 1 ? `Changed ${file.times} times` : "");
      return fileChange(file.path, what, () => seat.thread.ask(`/events/${file.event}/change?path=${encodeURIComponent(file.path)}`), { after: (said) => {
        const modes = said.modes?.[0] !== said.modes?.[1] && said.file?.status === "M" ? `Permissions ${said.modes.join(" to ")}` : "";
        return [
          ...(said.file && !said.is_whole ? [text("Recodeing kept only a part of this file, so the lines can be incomplete.")] : []),
          ...(modes ? [text(modes)] : []),
          make("div", "dbg-change-actions", press("button tiny", () => { void goBack(seat, seat.picked, file.path); }, "Put it back…")),
        ];
      } });
    }

    function input(said, whole) {
      const { value, text: beginning, bytes } = said.input;
      if (value === null) return section("Input", longText(beginning, bytes, whole));
      const edits = wish(value);
      if (!edits) return section("Input", typeof value === "object" && !Array.isArray(value) ? fields(value) : code(JSON.stringify(value, null, 2)));
      const box = make("div", "dbg-wish");
      // The lines that did change are shown below, so the wish is only opened by a press.
      const part = said.files_count > 0 ? fold("What it wanted to change", { isFolded: true }, box) : section("Input", box);
      void loadPart("diff-view", { hasStyle: true }).then(() => box.append(...edits.flatMap((file) => [make("code", "dbg-path", file.path), globalThis.RecodeDiff.draw(file, {})])));
      return part;
    }

    /** Draws what a step came from, which is on its way in `asked`. */
    async function trail(seat, event, asked) {
      const box = make("div");
      const said = await asked;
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

    /** What a step answered, and a copy of it. */
    function answer({ text: said, bytes, pictures }, whole) {
      const isCut = new TextEncoder().encode(said).length < bytes;
      return section(
        "Output", said ? longText(said, bytes, whole) : text("Nothing."), pictures ? text(Words.many(pictures, "picture")) : null,
        said && make("div", "dbg-change-actions", copyButton(isCut ? "Copy the beginning" : "Copy", said, "button tiny")),
      );
    }

    function drawRest(seat, said, whole) {
      const { event, parts, files, output, message } = said;
      const { now } = seat.thread;
      const names = { message: "Message", request: "Reply", helper: "What it was told" };
      rest.replaceChildren(...[
        why(said),
        facts([...timing(seat, event), ...ofRequest(said), ...ofCommand(said)]),
        message?.length ? section(names[event.kind] ?? "Message", pieces(message, hands.pick, seat, whole)) : null,
        said.input ? input(said, whole) : null,
        output ? answer(output, whole) : null,
        files.length ? fold(Words.many(said.files_count, "changed file"), { key: "Changed files" }, make("div", "dbg-changes", ...files.map((file) => change(seat, file))), said.files_count > files.length ? text(`The first ${files.length} of them.`) : null) : null,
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
        const askTrail = () => seat.thread.ask(`/trail/${event.id}`, { signal });
        const read = async (isWhole) => {
          const step = seat.thread.ask(`/events/${event.id}${isWhole ? "?whole=true" : ""}`, { signal });
          // Of what is known to have gone wrong, both are asked for at once.
          let asked = HAS_TRAIL.test(event.state) ? askTrail() : null;
          // It is only waited for when the step is there.
          asked?.catch(() => {});
          const said = await step;
          if (signal.aborted) return;
          drawHead(seat, said.event, said.led);
          drawRest(seat, said, () => { void read(true).catch(fail); });
          if (!HAS_TRAIL.test(said.event.state)) return;
          asked ??= askTrail();
          const more = await trail(seat, said.event, asked);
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

  globalThis.RecodeDebuggerStep = { tab };
})();

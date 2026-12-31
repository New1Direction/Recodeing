"use strict";
// What a model was given with a request: what was new since the one before, all of its messages, the instructions, the tools
// and the settings, and how much of its window that took.
(() => {
  const Time = globalThis.RecodeDebuggerTime;
  const Words = globalThis.RecodeDebuggerWords;
  const { make, press, text, fold, section, facts, code, longText, pieces, percent, shares } = globalThis.RecodeDebuggerParts;

  /** How many messages are read at once. */
  const PAGE = 50;
  /** How many requests there are to compare with. */
  const OTHERS = 50;

  /** The sorts of messages, as they stand in the bar: their name, that of one of them, and their colour. */
  const SORTS = {
    guidance: ["Rules of the project", "Rules of the project", "approvals"],
    summary: ["Summaries", "Summary of what came before", "models-less"],
    you: ["Your messages", "You", "you"],
    reply: ["Replies", "Reply", "models"],
    results: ["Results of calls", "Results of calls", "tools"],
    report: ["Reports of helpers", "Report of a helper", "grey"],
    note: ["Notes from Recodeing", "Note from Recodeing", "grey"],
    added: ["Added by hooks", "Added by a hook", "grey"],
  };
  /** These are few and short, so they share a colour and a line. */
  const NOTES = ["report", "note", "added"];

  /** What the parts of the instructions are about. */
  const INSTRUCTIONS = {
    core: "How Recodeing works", profile: "Its part as a helper", skills: "Skills", pictures: "Drawing pictures", project_root: "Where the project is",
    round_trips: "Asking for several things at once", speed: "Working fast", memory: "Memory", memory_index: "List of what it remembers",
    own_prompt: "Your own prompt", other: "Something else",
  };

  const SETTINGS = {
    model: "Model", effort: "Effort", max_output_tokens: "Most it may write", tempo: "Pace", show_thinking: "Shows its thinking", server_tools: "Tools of the provider", system_is_whole: "Only your own prompt",
  };

  const BECAME = { added: "new", gone: "no longer there", changed: "changed" };

  const isAgain = (event) => (event.by === 0 ? "the main agent" : "this helper");

  function settingOf(value, name = "") {
    if (value === null || value === undefined) return "Not set";
    if (name === "effort") return Words.EFFORTS[value] ?? value;
    if (name === "model") return Words.modelOf(value);
    if (typeof value === "boolean") return value ? "Yes" : "No";
    if (Array.isArray(value)) return value.length ? value.map((one) => (typeof one === "string" ? one : one?.tool ?? JSON.stringify(one)).replaceAll("_", " ")).join(", ") : "None";
    return typeof value === "number" ? value.toLocaleString("en-US") : String(typeof value === "object" ? JSON.stringify(value) : value);
  }

  /** Only the requests of one agent. */
  const requestsBy = (by) => encodeURIComponent(JSON.stringify({ kinds: ["request"], by: [by] }));

  /** The request that belongs to a step, and how the two belong together. */
  async function requestOf({ thread }, event) {
    if (event.kind === "request") return [event, ""];
    for (let one = event; one?.parent && ["tool", "command", "ask", "files"].includes(one.kind);) {
      one = await thread.event(one.parent);
      if (one?.kind === "request") return [one, "The request whose reply asked for this step."];
    }
    const near = (to) => thread.ask(`/jump?from=${event.id}&to=${to}&filter=${requestsBy(event.by)}`);
    const next = await near("next");
    // A message is given to the model with whatever request comes next, and with none before.
    if (event.kind === "message") return next ? [next, "The first request with this message."] : [null, ""];
    const turn = event.kind === "turn" ? event.id : event.turn;
    if (next && next.turn === turn) return [next, event.kind === "helper" ? "The first request of this helper." : "The first request after this step."];
    const before = await near("previous");
    return before && before.turn === turn ? [before, "The last request before this step."] : [null, ""];
  }

  /** The first words of a message, or what it asked for or answers. */
  function gist(item, seat) {
    const known = (one) => {
      const call = one.event && seat.thread.known(one.event);
      return call ? `${Words.named(call).title} ${Words.named(call).about}` : Words.verbOf(one.tool ?? "call", false);
    };
    const said = item.pieces.find((one) => one.piece === "text")?.text;
    if (item.sort === "guidance") return "What applies here, such as AGENTS.md";
    if (said) return Words.plain(said.slice(0, 200).replace(/\s+/g, " "));
    const calls = item.pieces.filter((one) => one.piece === "call" || one.piece === "result");
    return `${calls.slice(0, 2).map(known).join(", ")}${calls.length > 2 ? ` and ${calls.length - 2} more` : ""}`;
  }

  /** One message of `request`, which opens to all of its words. `pick(event)` leads to a step in it. */
  function messageRow(item, seat, request, pick, mark = "") {
    const [, title, look] = SORTS[item.sort] ?? ["", "Message", "grey"];
    const isCut = item.pieces.some((one) => one.is_cut);
    const name = item.sort === "you" && request.by !== 0 ? "What it was told" : item.sort === "results" ? Words.many(item.pieces.length, "result") : title;
    const body = make("div", "dbg-message-body");
    const it = make("details", `dbg-message${mark === "gone" ? " is-gone" : ""}`,
      make("summary", "", make("span", `dbg-key look-${look}`), make("span", "dbg-row-title", name), make("span", "dbg-row-about", gist(item, seat)),
        make("span", "dbg-row-facts", [mark, isCut && "cut by a tool", Words.bytes(item.bytes)].filter(Boolean).join(", "))), body);
    const draw = (one) => {
      const notes = {
        differs: "It was sent in another form than the one that is saved here.",
        missing: "Nobody has the words of this message any more.",
      };
      body.replaceChildren(...[
        notes[one.source] && text(notes[one.source]),
        pieces(one.pieces, pick, seat, () => { void whole(); }),
      ].filter(Boolean));
    };
    const whole = async () => {
      try {
        const [all] = await read(seat, request, item.place, 1, "&whole=true");
        if (all) draw(all);
      } catch (error) {
        body.append(text(`The rest could not be read. ${error.message}`));
      }
    };
    it.addEventListener("toggle", () => { if (it.open && !body.childNodes.length) draw(item); });
    return it;
  }

  const read = async (seat, request, from, limit = PAGE, more = "") => (await seat.thread.ask(`/requests/${request.id}/messages?from=${from}&limit=${limit}${more}`)).messages;

  /** The messages at these places of a request, and the last of them when they are many. They mostly stand together at the end. */
  async function messagesAt(seat, request, places) {
    if (!places.length) return [];
    const those = new Set(places);
    const from = places.at(-Math.min(places.length, PAGE));
    return (await read(seat, request, from, Math.min(200, places.at(-1) - from + 1))).filter(({ place }) => those.has(place));
  }

  /** How many tokens a request had by the count of the provider, and which share of its window that is. `null`: nobody knows. */
  function sizeOf({ numbers }) {
    const { usage, context } = numbers ?? {};
    const isKnown = Object.values(usage ?? {}).some((one) => one !== null && one !== undefined);
    const tokens = isKnown ? (usage.input ?? 0) + (usage.cache_read ?? 0) + (usage.cache_write ?? 0) : null;
    return { usage, context, tokens, share: tokens !== null && context ? tokens / context : null };
  }

  function tab(hands) {
    const head = make("header", "dbg-head");
    const rest = make("div", "dbg-rest");
    const node = make("div", "dbg-context", head, rest);
    /** What is shown: the step it was asked for, the request, and what that is compared with. */
    let shown = null;
    let isFor = "";
    let against = null;
    let asking = null;

    const row = (item, seat, request, mark) => messageRow(item, seat, request, hands.pick, mark);

    // ---- how full the window was, and with what ----

    /** The lengths of what went into a request, sort by sort. */
    function madeOf(said) {
      const long = (list) => (list ?? []).reduce((sum, one) => sum + (one.bytes ?? new TextEncoder().encode(one.text).length), 0);
      const groups = (sorts) => said.groups.filter((one) => sorts.includes(one.sort));
      const sorted = Object.entries(SORTS).filter(([sort]) => !NOTES.includes(sort)).map(([sort, [name, , look]]) => ({ name, look, value: long(groups([sort])) }));
      const notes = groups(NOTES);
      const list = [
        { name: "Instructions", value: long(said.instructions), look: "grey-least" },
        { name: "Descriptions of tools", value: long(said.tools), look: "grey-less" },
        ...sorted,
        { name: notes.length === 1 ? SORTS[notes[0].sort][0] : "Notes and reports", value: long(notes), look: "grey" },
      ].map((one) => ({ ...one, shown: Words.bytes(one.value) }));
      return section("What it was made of", shares("What the request was made of", list), text("By length. How many tokens each part had is not known: a provider reports only the sum."));
    }

    function size(said) {
      const { usage, context, tokens, share } = sizeOf(said);
      const meter = share === null ? null : make("div", "dbg-meter", make("span", share > 0.8 ? "look-bad" : "look-models"));
      if (meter) {
        meter.firstElementChild.style.width = `${Math.min(100, Math.max(0.5, share * 100)).toFixed(1)}%`;
        meter.setAttribute("role", "meter");
        meter.setAttribute("aria-label", "Window in use");
        meter.setAttribute("aria-valuemin", "0");
        meter.setAttribute("aria-valuemax", "100");
        meter.setAttribute("aria-valuenow", String(Math.round(share * 100)));
      }
      return [
        facts([
          ["Read", tokens === null ? "Tokens not known" : `${Words.tokens(tokens)} tokens`, "As the provider reported it"],
          ["Of its window", share === null ? "" : `${percent(share)} of ${Words.tokens(context)}`],
          ["From the cache", usage?.cache_read ? `${Words.tokens(usage.cache_read)} tokens` : ""],
          ["Messages", said.messages.toLocaleString("en-US")],
        ]),
        meter,
      ];
    }

    // ---- what was new ----

    /** `one`: new, `two, three`: changed. */
    function changes(list, names = {}) {
      return Object.entries(BECAME).flatMap(([became, word]) => {
        const those = list.filter(([, what]) => what === became).map(([name]) => names[name] ?? name);
        return those.length ? [`${word}: ${those.join(", ")}`] : [];
      }).join("; ");
    }

    function difference(seat, said) {
      const { event, difference: it } = said;
      const box = make("div");
      if (!said.against) return section("New in this request", text(`This was the first request of ${isAgain(event)}, so all of it was new.`));
      const choice = choiceField([[String(said.against.id), nameOf(said.against, "the one before")]]);
      choice.className = "field-input dbg-choice";
      choice.setAttribute("aria-label", "Compare with");
      choice.addEventListener("change", () => {
        against = Number(choice.value);
        void load(seat, event, "", true);
      });
      const sentences = [
        `${Words.many(it.added.length, "new message")}, ${it.same.toLocaleString("en-US")} the same as before.`,
        it.gone.length && `${Words.many(it.gone.length, "older message")} ${it.gone.length === 1 ? "is" : "are"} no longer in it. ${it.is_summarized ? "A summary stands in their place." : "No summary stands in their place, so the model no longer knows them."}`,
        it.changed.length && `${Words.many(it.changed.length, "message")} went in another form than before.`,
        it.instructions.length && `Instructions, ${changes(it.instructions, INSTRUCTIONS)}.`,
        it.tools.length && `Tools, ${changes(it.tools)}.`,
        ...it.settings.map(([name, was, is]) => `${SETTINGS[name] ?? name}: ${settingOf(was, name)} before, ${settingOf(is, name)} now.`),
      ].filter(Boolean);
      const news = make("div", "dbg-messages");
      const gone = make("div", "dbg-messages");
      box.append(make("label", "dbg-against", "Compared with", choice), ...sentences.map((one) => make("p", "dbg-sentence", one)), news);
      if (it.gone.length) {
        const showGone = press("button tiny", async () => {
          showGone.remove();
          try {
            const those = new Set(it.gone);
            const items = await read(seat, said.against, it.gone[0], Math.min(200, it.gone.at(-1) - it.gone[0] + 1));
            gone.append(...items.filter((item) => those.has(item.place)).slice(0, PAGE).map((item) => row(item, seat, said.against, "gone")));
          } catch (error) {
            gone.append(text(`That could not be read. ${error.message}`));
          }
        }, "Show what is gone");
        box.append(showGone, gone);
      }
      void (async () => {
        const items = await messagesAt(seat, event, it.added);
        news.append(...items.map((item) => row(item, seat, event, "new")));
        if (it.added.length > PAGE) news.prepend(text(`The last ${PAGE} of them.`));
      })().catch((error) => news.append(text(`They could not be read. ${error.message}`)));
      void others(seat, event, said.against, choice);
      return section("New in this request", box);
    }

    const nameOf = (event, note = "") => `${Time.timeOfDay(event.start, 1000)}${note ? `, ${note}` : ""}: ${Words.named(event).about.slice(0, 60) || Words.named(event).title}`;

    /** The other requests of the same agent, to compare with. */
    async function others(seat, event, chosen, choice) {
      const { events } = await seat.thread.ask(`/events?filter=${requestsBy(event.by)}&before=${event.id}&limit=${OTHERS}`).catch(() => ({ events: [] }));
      const known = [...events].reverse();
      const list = known.some((one) => one.id === chosen.id) ? known : [chosen, ...known];
      choice.replaceChildren(...list.map((one) => {
        const option = make("option", "", nameOf(one, one.id === known[0]?.id ? "the one before" : ""));
        option.value = String(one.id);
        return option;
      }));
      choice.value = String(chosen.id);
    }

    // ---- all of it ----

    function everything(seat, said) {
      const { event, messages: count } = said;
      const list = make("div", "dbg-messages");
      const more = press("button tiny", () => { void earlier(); }, "Show earlier ones");
      let first = count;
      const earlier = async () => {
        const from = Math.max(0, first - PAGE);
        const limit = first - from;
        first = from;
        try {
          const items = await read(seat, event, from, limit);
          list.prepend(...items.map((item) => row(item, seat, event)));
        } catch (error) {
          list.prepend(text(`They could not be read. ${error.message}`));
        }
        more.hidden = first === 0;
      };
      more.hidden = true;
      const name = count === 1 ? "The message, as it was sent" : `All ${Words.many(count, "message")}, as they were sent`;
      const part = fold(name, { key: "All messages", isFolded: Boolean(said.against) }, more, list);
      const fill = () => { if (part.open && first === count && count) void earlier(); };
      part.addEventListener("toggle", fill);
      fill();
      return part;
    }

    function rules(said) {
      const { instructions, tools, settings } = said;
      const parts = [];
      if (instructions?.length) {
        parts.push(fold(`Instructions${instructions.length > 1 ? `, ${instructions.length} parts` : ""}`, { key: "Instructions", isFolded: true }, ...instructions.map((one) => make(
          "details", "dbg-message", make("summary", "", make("span", "dbg-row-title", INSTRUCTIONS[one.name] ?? one.name.replaceAll("_", " ")), make("span", "dbg-row-about", Words.plain(one.text.slice(0, 160))), make("span", "dbg-row-facts", Words.bytes(new TextEncoder().encode(one.text).length))),
          code(one.text)))));
      }
      if (tools?.length) {
        parts.push(fold(`${Words.many(tools.length, "tool")} it could ask for`, { key: "Tools", isFolded: true }, ...tools.map((one) => make(
          "details", "dbg-message", make("summary", "", make("code", "dbg-row-title", one.name), make("span", "dbg-row-about", one.about), make("span", "dbg-row-facts", [one.is_hidden && "only found by a search", Words.bytes(one.bytes)].filter(Boolean).join(", "))),
          make("p", "", one.about)))));
      }
      if (settings) parts.push(fold("Settings", { isFolded: true }, facts(Object.entries(settings).map(([name, value]) => [SETTINGS[name] ?? name.replaceAll("_", " "), settingOf(value, name)]))));
      if (said.is_recorded && !instructions) parts.push(text("Its instructions were not kept."));
      return parts;
    }

    // ---- which one ----

    async function near(seat, request, by) {
      const found = await seat.thread.ask(`/jump?from=${request.id}&to=${by > 0 ? "next" : "previous"}&filter=${requestsBy(request.by)}`).catch(() => null);
      if (found?.id) hands.pick(found);
      else hands.say(by > 0 ? "This was the last request of this agent." : "This was the first request of this agent.");
    }

    function drawHead(seat, request, note, said) {
      const { title } = Words.named(request);
      const step = said?.numbers?.step;
      head.replaceChildren(
        make("div", "dbg-head-line", make("h3", "", request.by === 0 ? "What the model was given" : "What the helper was given"), make("span", "dbg-room"),
          press("button tiny", () => { void near(seat, request, -1); }, "Request before"), press("button tiny", () => { void near(seat, request, 1); }, "Next request")),
        make("p", "dbg-about", press("dbg-link", () => hands.pick(request), title), `${step ? `, request ${step} of its turn` : ""}, ${Time.timeOfDay(request.start, 1000)}`),
        ...(note ? [make("p", "dbg-about", note)] : []),
      );
    }

    async function load(seat, request, note, isOther = false) {
      asking?.abort();
      const mine = new AbortController();
      asking = mine;
      const { signal } = mine;
      try {
        const said = await seat.thread.ask(`/requests/${request.id}${against ? `?against=${against}` : ""}`, { signal });
        if (signal.aborted) return;
        if (!isOther) drawHead(seat, request, note, said);
        rest.replaceChildren(...[
          said.is_recorded ? null : make("p", "dbg-why", "Nobody took this request down when it was sent. It is put together from the saved chat, so its instructions, tools and settings are not known."),
          ...size(said),
          difference(seat, said),
          madeOf(said),
          everything(seat, said),
          ...rules(said),
        ].filter(Boolean));
      } catch (error) {
        if (signal.aborted) return;
        // It is asked for again when the person comes back to it.
        shown = null;
        isFor = "";
        rest.replaceChildren(text(`This request could not be read. ${error.message}`));
      }
    }

    async function show(seat) {
      const event = seat.picked;
      const { against: other = null } = seat;
      const key = event ? [seat.take, event.id, event.kind === "request" ? event.state : "", other?.id].join() : "";
      if (key === shown) return;
      shown = key;
      if (!event) {
        isFor = "";
        head.replaceChildren();
        rest.replaceChildren(text("Pick a step to see what the model was given for it."));
        return;
      }
      try {
        const [[request, note], [earlier]] = await Promise.all([requestOf(seat, event), other ? requestOf(seat, other) : [null]]);
        if (shown !== key) return;
        if (!request) {
          isFor = "";
          head.replaceChildren();
          rest.replaceChildren(text("No request to a model belongs to this step."));
          return;
        }
        const it = [seat.take, request.id, request.state, earlier?.id].join();
        // Steps that one request asked for show the same.
        if (isFor === it) return drawHead(seat, request, note);
        isFor = it;
        against = earlier?.id ?? null;
        await load(seat, request, note);
      } catch (error) {
        if (shown !== key) return;
        shown = null;
        isFor = "";
        rest.replaceChildren(text(`This could not be read. ${error.message}`));
      }
    }

    return { node, show };
  }

  globalThis.RecodeDebuggerContext = { tab, messageRow, messagesAt, requestsBy, settingOf, sizeOf, SETTINGS, INSTRUCTIONS, PAGE };
})();

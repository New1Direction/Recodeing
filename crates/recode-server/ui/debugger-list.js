"use strict";
// The steps of a chat as a list in the debugger, with a search and a filter. Only the rows in sight exist, and only the
// parts of the list that somebody looks at are asked for: a chat can have a million steps.
(() => {
  const Time = globalThis.RecodeDebuggerTime;
  const Words = globalThis.RecodeDebuggerWords;

  const ROW = 26;
  /** How many steps are asked for at once in a search, and the most that it lists. */
  const PART = 200;
  const MOST_FOUND = 5_000;
  /** How far a step stands in, by what it belongs to. */
  const DEPTH = { turn: 0, message: 1, request: 1, cut: 1, pause: 1, begin: 0, gap: 0, tool: 2, ask: 3, command: 3, files: 1, helper: 3 };
  const depthOf = ({ kind, lane, by }) => Math.min(6, (lane === "you" ? 0 : DEPTH[kind]) + (by && kind !== "helper" ? 3 : 0));
  const RESULTS = ["failed", "unknown", "refused", "stopped", "open"];

  const make = (tag, className, ...content) => {
    const node = document.createElement(tag);
    if (className) node.className = className;
    node.append(...content);
    return node;
  };
  const press = (name, className, run) => {
    const button = make("button", className, name);
    button.type = "button";
    button.addEventListener("click", run);
    return button;
  };

  const isEmpty = (filter) => !filter.text && !["kinds", "states", "by", "names"].some((part) => filter[part]?.length);

  /** Whether the filter leaves this event in. The text is looked for on the server, so it is not decided here. */
  function matches(filter, event) {
    const has = (part, value) => !filter[part]?.length || filter[part].includes(value);
    return has("kinds", event.kind) && has("states", event.state) && has("by", event.by) && has("names", event.name)
      && (!filter.text || `${event.name} ${event.label}`.toLowerCase().includes(filter.text.toLowerCase()));
  }

  /** `pick(event)` tells that a step was chosen, `narrow()` that the filter is new, `fail(error)` that reading failed. */
  function steps({ pick, narrow, fail }) {
    const count = make("span", "dbg-count");
    const search = Object.assign(make("input", "field-input dbg-search"), { type: "search", placeholder: "Search steps", autocomplete: "off", spellcheck: false });
    search.setAttribute("aria-label", "Search steps");
    const filterCount = make("span", "dbg-filter-count");
    filterCount.hidden = true;
    const filterButton = press("Filter", "button btn-xs dbg-filter", () => toggleFilter());
    filterButton.append(filterCount);
    filterButton.setAttribute("aria-expanded", "false");
    const menu = make("div", "dbg-filter-menu");
    menu.hidden = true;
    menu.setAttribute("role", "group");
    menu.setAttribute("aria-label", "Which steps to show");
    const room = make("div", "dbg-rows-room");
    const box = make("div", "dbg-rows", room);
    box.tabIndex = 0;
    box.setAttribute("role", "listbox");
    box.setAttribute("aria-label", "Steps");
    const none = make("p", "dbg-none");
    none.hidden = true;
    const node = make("section", "dbg-list", make("div", "dbg-list-head", search, filterButton, count), menu, box, none);
    node.setAttribute("aria-label", "Steps");

    let seat = null;
    /** The rows in sight. They are filled again, not made again. */
    const pool = [];
    let searching = null;

    /** What the filter found so far, or that there is none: then the steps are numbered without a gap. */
    const of = () => (seat.list ??= { found: null, next: null });
    const length = () => (seat ? of().found?.length ?? seat.thread.count : 0);
    // The step at hand is known before the part of the list that it is in.
    const eventAt = (nth) => (of().found ? of().found[nth] : seat.thread.known(nth + 1) ?? (seat.picked?.id === nth + 1 ? seat.picked : undefined));

    // ---- rows ----

    function newRow() {
      const [title, about, whose, took] = ["", "", "", ""].map((text) => document.createTextNode(text));
      const row = make("div", "dbg-step", make("span", "dbg-dot"), make("span", "dbg-step-title", title), make("span", "dbg-step-about", about),
        make("span", "dbg-step-took", make("span", "dbg-step-whose", whose), took));
      row.setAttribute("role", "option");
      row.addEventListener("click", () => { if (row.event) pick(row.event); });
      // The text of a node is changed, not the node: the page looks through itself when nodes come and go.
      Object.assign(row, { parts: { title, about, whose, took }, event: null });
      return row;
    }

    function fill(row, nth, event) {
      const put = (text, value) => { if (text.data !== value) text.data = value; };
      row.style.transform = `translateY(${nth * ROW}px)`;
      row.hidden = false;
      if (!event) {
        row.event = null;
        row.className = "dbg-step is-waiting";
        row.removeAttribute("id");
        row.removeAttribute("aria-description");
        put(row.parts.title, "…");
        put(row.parts.about, "");
        put(row.parts.whose, "");
        put(row.parts.took, "");
        return;
      }
      const isPicked = seat.picked?.id === event.id;
      const { title, about, isCode } = Words.named(event);
      row.event = event;
      row.id = `dbg-step-${event.id}`;
      const isCheckpoint = Words.isCheckpoint(event) && !seat.thread.isBranch;
      row.className = `dbg-step lane-${event.lane} is-${event.state} depth-${depthOf(event)}${isPicked ? " is-picked" : ""}${isCode ? " is-code" : ""}${isCheckpoint ? " is-checkpoint" : ""}`;
      if (isCheckpoint) row.setAttribute("aria-description", "Checkpoint");
      else row.removeAttribute("aria-description");
      row.setAttribute("aria-selected", String(isPicked));
      row.setAttribute("aria-posinset", String(nth + 1));
      row.setAttribute("aria-setsize", String(length()));
      put(row.parts.title, title);
      put(row.parts.about, about);
      const state = event.state === "done" || event.state === "open" ? "" : Words.stateOf(event.state)[0];
      const long = event.end === event.start ? "" : Time.duration((event.end ?? seat.thread.now) - event.start);
      const said = [state, long].filter(Boolean).join(", ");
      const whose = Words.whose(event);
      put(row.parts.whose, whose && said ? `${whose}, ` : whose);
      put(row.parts.took, said);
    }

    function draw() {
      if (!seat || !node.isConnected) return;
      const all = length();
      const high = `${all * ROW}px`;
      if (room.style.height !== high) room.style.height = high;
      const first = Math.max(0, Math.floor(box.scrollTop / ROW) - 3);
      const last = Math.min(all, first + Math.ceil((box.clientHeight || 260) / ROW) + 7);
      for (let at = 0; at < Math.max(pool.length, last - first); at += 1) {
        const nth = first + at;
        if (nth >= last) {
          pool[at].hidden = true;
          pool[at].event = null;
          continue;
        }
        if (!pool[at]) {
          pool[at] = newRow();
          room.append(pool[at]);
        }
        const event = eventAt(nth);
        fill(pool[at], nth, event);
        if (!event) seat.thread.event(nth + 1).catch(fail);
      }
      const { found, next } = of();
      const words = found ? `${Words.many(found.length, "step")}${next === null || found.length >= MOST_FOUND ? "" : " so far"}` : Words.many(all, "step");
      if (count.textContent !== words) count.textContent = words;
      none.hidden = all > 0 || (found && next !== null);
      none.textContent = found ? "No step is like that." : "Nothing has happened in this chat yet.";
      box.setAttribute("aria-activedescendant", seat.picked ? `dbg-step-${seat.picked.id}` : "");
      if (found && next !== null && last >= all - 20) void findMore();
    }

    /** Which row a step has, or -1 when it is not listed. */
    function rowOf(id) {
      const { found } = of();
      if (!found) return id - 1;
      let [low, high] = [0, found.length - 1];
      while (low <= high) {
        const middle = (low + high) >> 1;
        if (found[middle].id === id) return middle;
        if (found[middle].id < id) low = middle + 1;
        else high = middle - 1;
      }
      return -1;
    }

    function reveal(id) {
      const nth = rowOf(id);
      if (nth < 0) return;
      const [top, high] = [nth * ROW, box.clientHeight || 260];
      if (top < box.scrollTop + ROW) box.scrollTop = Math.max(0, top - ROW * 2);
      else if (top > box.scrollTop + high - ROW * 2) box.scrollTop = top - high + ROW * 3;
    }

    // ---- search and filter ----

    /** The steps that the filter leaves, a part at a time. */
    async function findMore() {
      const mine = seat;
      const list = of();
      const { found } = list;
      if (searching === found || list.next === null || !found || found.length >= MOST_FOUND) return;
      searching = found;
      try {
        // A part can be empty, because the server only looks for so long at a time.
        for (let before = found.length; list.found === found && list.next !== null && found.length === before;) {
          const filter = encodeURIComponent(JSON.stringify(wanted(mine.filter)));
          const { events, next } = await mine.thread.ask(`/events?filter=${filter}&after=${list.next}&limit=${PART}`);
          if (list.found !== found) break;
          found.push(...events);
          list.next = next;
        }
      } catch (error) {
        list.next = null;
        fail(error);
      } finally {
        if (searching === found) searching = null;
      }
      if (mine === seat) draw();
    }

    /** The filter as the server takes it: without what is not set. */
    function wanted(filter) {
      return Object.fromEntries(Object.entries(filter).filter(([, value]) => value?.length));
    }

    function useFilter() {
      const list = of();
      const isOff = isEmpty(seat.filter);
      Object.assign(list, { found: isOff ? null : [], next: isOff ? null : 0 });
      box.scrollTop = 0;
      drawFilter();
      narrow();
      if (isOff) {
        draw();
        if (seat.picked) reveal(seat.picked.id);
        draw();
      } else {
        void findMore();
      }
    }

    function drawFilter() {
      const { kinds = [], states = [], by = [], names = [] } = seat?.filter ?? {};
      const on = kinds.length + states.length + by.length + names.length;
      filterCount.textContent = String(on);
      filterCount.hidden = on === 0;
      filterButton.classList.toggle("is-active", on > 0);
      filterButton.setAttribute("aria-label", on ? `Filter, ${on} on` : "Filter");
    }

    function tick(name, count, part, value) {
      const mark = Object.assign(document.createElement("input"), { type: "checkbox", checked: Boolean(seat.filter[part]?.includes(value)) });
      mark.addEventListener("change", () => {
        const rest = (seat.filter[part] ?? []).filter((one) => one !== value);
        seat.filter = { ...seat.filter, [part]: mark.checked ? [...rest, value] : rest };
        useFilter();
      });
      return make("label", "tick", mark, make("span", "dbg-tick-name", name), make("span", "dbg-tick-count", count === null ? "" : count.toLocaleString("en-US")));
    }

    function drawMenu() {
      const summary = seat?.thread.summary;
      if (!summary) return;
      const group = (title, ...ticks) => (ticks.length ? [make("fieldset", "dbg-filter-group", make("legend", "", title), ...ticks)] : []);
      const sum = (test) => summary.names.filter(test).reduce((all, one) => all + one.count, 0);
      const kinds = Object.entries(Words.KINDS).filter(([kind]) => summary.names.some((one) => one.kind === kind));
      const tools = summary.names.filter((one) => one.kind === "tool").sort((a, b) => b.count - a.count).slice(0, 24);
      const models = summary.names.filter((one) => one.kind === "request");
      // The last ones come first.
      const helpers = summary.agents.slice(0, 30).sort((a, b) => a.by - b.by);
      const helper = (one) => {
        const name = `${Words.named({ ...one, name: one.kind, kind: "helper" }).title}: ${Words.plain(one.label)}`;
        return Object.assign(tick(name, null, "by", one.by), { title: name, className: "tick is-wide" });
      };
      menu.replaceChildren(
        ...group("What happened", ...kinds.map(([kind, name]) => tick(name, sum((one) => one.kind === kind), "kinds", kind))),
        ...group("How it went", ...RESULTS.map((state) => tick(Words.stateOf(state)[0], null, "states", state))),
        ...group("Who", ...(helpers.length ? [tick("Agent", null, "by", 0), ...helpers.map(helper)] : [])),
        ...group("Tools", ...tools.map((one) => tick(Words.verbOf(one.name, false), one.count, "names", one.name))),
        ...(models.length > 1 ? group("Models", ...models.map((one) => tick(Words.modelOf(one.name), one.count, "names", one.name))) : []),
        press("Show all steps", "button btn-xs", () => {
          seat.filter = {};
          search.value = "";
          useFilter();
          drawMenu();
        }),
      );
    }

    function toggleFilter(isOpen = menu.hidden) {
      if (isOpen) drawMenu();
      menu.hidden = !isOpen;
      filterButton.setAttribute("aria-expanded", String(isOpen));
      if (isOpen) menu.querySelector("input")?.focus();
    }

    let typing = 0;
    search.addEventListener("input", () => {
      clearTimeout(typing);
      typing = setTimeout(() => {
        if (!seat) return;
        seat.filter = { ...seat.filter, text: search.value.trim() };
        useFilter();
      }, 120);
    });
    search.addEventListener("keydown", (event) => {
      if (event.key === "ArrowDown") {
        event.preventDefault();
        box.focus();
      }
      if (event.key !== "Escape" || !search.value) return;
      event.stopPropagation();
      search.value = "";
      search.dispatchEvent(new Event("input"));
    });
    node.addEventListener("keydown", (event) => {
      if (event.key !== "Escape" || menu.hidden) return;
      event.stopPropagation();
      toggleFilter(false);
      filterButton.focus();
    });
    document.addEventListener("pointerdown", (event) => {
      if (!menu.hidden && !menu.contains(event.target) && !filterButton.contains(event.target)) toggleFilter(false);
    });

    box.addEventListener("scroll", () => draw());
    if (typeof ResizeObserver === "function") {
      let high = 0;
      new ResizeObserver(([{ target, contentRect: { height } }]) => {
        if (target !== box) return;
        // What is hidden cannot be moved, so the step at hand is looked for when there is room again.
        if (high === 0 && height > 0 && seat?.picked) reveal(seat.picked.id);
        high = height;
        draw();
      }).observe(box);
    }
    box.addEventListener("keydown", (event) => {
      const all = length();
      if (!seat || all === 0 || event.metaKey || event.ctrlKey || event.altKey) return;
      const now = seat.picked ? rowOf(seat.picked.id) : -1;
      const page = Math.max(1, Math.floor((box.clientHeight || 260) / ROW) - 2);
      const to = { ArrowDown: now + 1, ArrowUp: now - 1, PageDown: now + page, PageUp: now - page, Home: 0, End: all - 1 }[event.key];
      if (to === undefined) return;
      event.preventDefault();
      event.stopPropagation();
      void go(Math.min(all - 1, Math.max(0, to)));
    });

    /** Chooses the step of the row `nth`, which may have to be asked for first. */
    async function go(nth) {
      const event = eventAt(nth) ?? await seat.thread.event(nth + 1).catch(fail);
      if (event) pick(event);
    }

    return {
      node,
      search,
      matches,
      draw,
      /** Shows the steps of another chat, or none. */
      show(next) {
        seat = next;
        search.value = seat?.filter.text ?? "";
        toggleFilter(false);
        drawFilter();
        if (!seat) return;
        draw();
        if (seat.picked) reveal(seat.picked.id);
        draw();
      },
      /** Something is new in the chat that is shown: `event`, or more than can be told. */
      take(event) {
        const list = of();
        if (!list.found) return;
        if (!event) {
          Object.assign(list, { found: [], next: 0 });
          return;
        }
        const at = rowOf(event.id);
        if (at >= 0) list.found[at] = event;
        else if (list.next === null && matches(seat.filter, event) && event.id > (list.found.at(-1)?.id ?? 0)) list.found.push(event);
      },
      /** The step at hand is another one. */
      mark(event) {
        if (event) reveal(event.id);
        draw();
      },
      /** Shows only the steps that are like this. */
      use(filter) {
        if (!seat) return;
        seat.filter = filter;
        search.value = filter.text ?? "";
        useFilter();
      },
    };
  }

  globalThis.RecodeDebuggerList = { steps, matches, isEmpty };
})();

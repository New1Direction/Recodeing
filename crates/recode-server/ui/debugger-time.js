/* The debugger's timeline without a page: the clock that gives long pauses little room, the events as the server tells
 * them, and what is where. Loaded with the debugger and by its tests.
 *
 * Times are microseconds since 1970. A place on the timeline is in microseconds too, counted from the first event, with
 * long pauses left out but for a little room. A view is `{from, until}` in places. */
(function (root, factory) {
  if (typeof module === "object" && module.exports) module.exports = factory();
  else root.RecodeDebuggerTime = factory();
})(typeof self !== "undefined" ? self : this, function () {
  "use strict";

  /** As in crates/recode-debugger/src/event.rs, by their numbers. */
  const KINDS = ["turn", "message", "request", "tool", "ask", "command", "helper", "files", "cut", "pause", "begin", "gap"];
  const LANES = ["you", "agent", "helpers", "models", "tools", "approvals", "commands", "files"];
  const STATES = ["open", "done", "failed", "refused", "stopped", "unknown"];

  const MS = 1000;
  const S = 1000 * MS;
  const MINUTE = 60 * S;
  const HOUR = 60 * MINUTE;
  const DAY = 24 * HOUR;

  /** How much room a long pause gets, and from how long on it counts as one. The server has the same limit. */
  const PAUSE_ROOM = 2 * S;
  const SHORT_PAUSE = 5 * S;
  /** The shortest view. */
  const NEAREST = 5 * MS;
  /** The least room between two marks, in pixels. */
  const MARK_ROOM = 72;
  const MARK_STEPS = [
    ...[1, 2, 5, 10, 20, 50, 100, 200, 500].map((n) => n * MS),
    ...[1, 2, 5, 10, 15, 30].map((n) => n * S),
    ...[1, 2, 5, 10, 15, 30].map((n) => n * MINUTE),
    ...[1, 2, 3, 6, 12, 24].map((n) => n * HOUR),
  ];
  /** How much nearer than what was asked for a view can be before what is summed up in it has to be told one by one. */
  const NEARER = 6;

  const isBad = (state) => state === "failed" || state === "unknown";

  /** The last of `parts` that begins at `value` or before it, by the field `by`. The first when none does. */
  function partAt(parts, by, value) {
    let [low, high] = [0, parts.length - 1];
    while (low < high) {
      const middle = (low + high + 1) >> 1;
      if (parts[middle][by] <= value) low = middle;
      else high = middle - 1;
    }
    return low;
  }

  /** A clock for a conversation in which something happened during each `[from, until]` of `busy`. */
  function clockOf(busy) {
    const parts = [];
    const room = (at) => Math.min(parts[at + 1].from - parts[at].until, PAUSE_ROOM);
    const end = (part) => part.place + part.until - part.from;
    const add = (from, until) => {
      const last = parts.at(-1);
      const place = last ? end(last) + Math.min(from - last.until, PAUSE_ROOM) : 0;
      parts.push({ from, until, place });
    };
    for (const [from, until] of busy) add(from, until);
    return {
      parts,
      get length() {
        return parts.length ? end(parts.at(-1)) : 0;
      },
      get pauses() {
        return parts.slice(1).map((next, at) => ({ from: parts[at].until, until: next.from, place: end(parts[at]), room: room(at) }));
      },
      place(time) {
        if (!parts.length) return 0;
        const at = partAt(parts, "from", time);
        const part = parts[at];
        if (time <= part.until || at === parts.length - 1) return part.place + time - part.from;
        return end(part) + ((time - part.until) / (parts[at + 1].from - part.until)) * room(at);
      },
      time(place) {
        if (!parts.length) return 0;
        const at = partAt(parts, "place", place);
        const part = parts[at];
        const past = place - end(part);
        if (past <= 0 || at === parts.length - 1) return part.from + place - part.place;
        return part.until + (past / room(at)) * (parts[at + 1].from - part.until);
      },
      /** Something still happens at `time`. */
      reach(time) {
        const last = parts.at(-1);
        if (last) last.until = Math.max(last.until, time);
      },
      /** Something begins at `time`. */
      begin(time) {
        const last = parts.at(-1);
        if (last && time - last.until <= SHORT_PAUSE) this.reach(time);
        else add(time, time);
      },
    };
  }

  const two = (n) => String(n).padStart(2, "0");

  /** The time of day, with as many parts of a second as `step` needs. */
  function timeOfDay(time, step = S) {
    const date = new Date(Math.floor(time / MS));
    const minutes = `${two(date.getHours())}:${two(date.getMinutes())}`;
    if (step >= MINUTE) return minutes;
    const seconds = `${minutes}:${two(date.getSeconds())}`;
    if (step >= S) return seconds;
    const digits = step >= 100 * MS ? 1 : step >= 10 * MS ? 2 : 3;
    return `${seconds}.${String(date.getMilliseconds()).padStart(3, "0").slice(0, digits)}`;
  }

  /** Where the times stand on a timeline of `width` pixels that shows the places from `from` to `until`. */
  function marks(clock, from, until, width) {
    const least = ((until - from) / width) * MARK_ROOM;
    const step = MARK_STEPS.find((step) => step >= least) ?? MARK_STEPS.at(-1);
    const found = [];
    const put = (time) => {
      const place = clock.place(time);
      const isFree = !found.length || place - found.at(-1).place >= least;
      if (place >= from && place <= until && isFree) found.push({ place, time, text: timeOfDay(time, step) });
    };
    const first = clock.parts.length ? partAt(clock.parts, "place", from) : 0;
    for (const part of clock.parts.slice(first)) {
      if (part.place > until) break;
      const [begins, ends] = [Math.max(part.from, clock.time(from)), Math.min(part.until, clock.time(until))];
      // Round in the time of this place on earth, not in that of Greenwich.
      const away = new Date(begins / MS).getTimezoneOffset() * MINUTE;
      const round = Math.ceil((begins - away) / step) * step + away;
      // The first round time after a pause can be far away, and then the time at its end is said.
      if (part !== clock.parts[0] && begins === part.from && round > ends) put(part.from);
      for (let time = round; time <= ends; time += step) put(time);
    }
    return found;
  }

  /** How long something took, in at most two units. */
  function duration(took) {
    if (took === null || took === undefined) return "";
    if (took < MS) return `${took ? Math.max(0.1, Math.round(took / 100) / 10) : 0} ms`;
    if (took < 999.5 * MS) return `${Math.round(took / MS)} ms`;
    if (took < 9.95 * S) return `${Math.round(took / (100 * MS)) / 10} s`;
    if (took < 59.5 * S) return `${Math.round(took / S)} s`;
    const [unit, name, less, lessName] = took < HOUR - S / 2 ? [MINUTE, "min", S, "s"] : took < DAY - MINUTE / 2 ? [HOUR, "h", MINUTE, "min"] : [DAY, "d", HOUR, "h"];
    const rounded = Math.round(took / less) * less;
    const rest = Math.round((rounded % unit) / less);
    return `${Math.floor(rounded / unit)} ${name}${rest ? ` ${rest} ${lessName}` : ""}`;
  }

  /** An event as the server's short lists have it. */
  function eventOf([id, kind, lane, row, by, state, start, end, mid, name, label, parent, turn, of]) {
    return { id, kind: KINDS[kind], lane: LANES[lane], row, by, state: STATES[state], start, end, mid, name, label, parent, turn, of };
  }

  function crowdOf([lane, row, start, until, count, failed, busy]) {
    return { lane: LANES[lane], row, start, until, count, failed, busy };
  }

  /** What the server said of the time from `from` until `until`, which can be open. `width` is how much of it is in use. */
  function sheetOf(answer, { from, until, width = until - from }) {
    const events = new Map();
    for (const slim of answer.shown) events.set(slim[0], eventOf(slim));
    const crowds = answer.crowds.map(crowdOf);
    const touches = (it, from, until) => it.start <= until && (it.end === undefined ? it.until : it.end ?? Infinity) >= from;
    return {
      from,
      until,
      events,
      crowds,
      has: (id) => events.get(id),
      /** Takes in an event that is new or different, if it belongs to this time. */
      put(slim) {
        const event = eventOf(slim);
        if (events.has(event.id) || touches(event, from, until)) events.set(event.id, event);
      },
      /** Whether a view of this time shows all that there is to see. */
      isEnough(first, last) {
        if (first < from || last > until) return false;
        const isNear = (last - first) * NEARER < width;
        return !isNear || !crowds.some((crowd) => touches(crowd, first, last));
      },
      /** How many rows each lane has. */
      rows() {
        const rows = {};
        for (const it of [...events.values(), ...crowds]) rows[it.lane] = Math.max(rows[it.lane] ?? 0, it.row + 1);
        return rows;
      },
      /** The last event that had begun at `time`, or undefined when it can be one that is not told here: one that had ended before
       *  `from`, or one of a crowd. */
      at(time) {
        let last;
        for (const event of events.values()) {
          if (event.start > time) continue;
          if (!last || event.start > last.start || (event.start === last.start && event.id > last.id)) last = event;
        }
        const isSure = last && last.start >= from && !crowds.some((crowd) => crowd.start <= time && crowd.until > last.start);
        return isSure ? last : undefined;
      },
      /** The event of a row that is at `time`, or the nearest one within `reach`. */
      find(lane, row, time, reach, now) {
        let [found, nearest] = [undefined, Infinity];
        for (const event of events.values()) {
          if (event.lane !== lane || event.row !== row) continue;
          const away = Math.max(event.start - time, time - (event.end ?? now), 0);
          if (away <= reach && away < nearest) [found, nearest] = [event, away];
        }
        return found;
      },
    };
  }

  /** A view that is as wide as `width` allows and does not leave `all`. */
  function within(from, width, all) {
    const start = Math.max(all.from, Math.min(from, all.until - width));
    return { from: start, until: start + width };
  }

  /** `view` with its width times `factor`. What was at the place `at` stays where it is. */
  function zoomed(view, at, factor, all) {
    const width = view.until - view.from;
    const wanted = Math.min(Math.max(width * factor, NEAREST), all.until - all.from);
    return within(at - ((at - view.from) / width) * wanted, wanted, all);
  }

  const moved = (view, by, all) => within(view.from + by, view.until - view.from, all);

  return {
    KINDS, LANES, STATES, PAUSE_ROOM, SHORT_PAUSE, NEAREST, MARK_ROOM,
    isBad, clockOf, marks, timeOfDay, duration, eventOf, crowdOf, sheetOf, within, zoomed, moved,
  };
});

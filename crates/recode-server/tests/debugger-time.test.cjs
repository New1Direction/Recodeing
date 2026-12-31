"use strict";
/* The debugger's timeline without a page: its clock, what the server says of a part of it, and what is where. */

const assert = require("node:assert/strict");
const test = require("node:test");
const time = require("../ui/debugger-time.js");

const S = 1_000_000;
/** Ten in the morning, in microseconds. */
const TEN = new Date(2026, 11, 30, 10).getTime() * 1000;

/** `[id, kind, lane, row, by, state, start, end, mid, name, label, parent, turn, of]` */
const slim = (id, start, end, more = {}) => {
  const it = { kind: "tool", lane: "tools", row: 0, by: 0, state: "done", mid: null, name: "read_file", label: "a.txt", parent: null, turn: 1, of: `c${id}`, ...more };
  const number = (list, name) => list.indexOf(name);
  return [
    id, number(time.KINDS, it.kind), number(time.LANES, it.lane), it.row, it.by, number(time.STATES, it.state),
    TEN + start * S, end === null ? null : TEN + end * S, it.mid === null ? null : TEN + it.mid * S,
    it.name, it.label, it.parent, it.turn, it.of,
  ];
};

test("work takes as much room as it took time, and a long pause takes little", () => {
  const clock = time.clockOf([[TEN, TEN + 10 * S], [TEN + 3600 * S, TEN + 3605 * S]]);
  assert.equal(clock.place(TEN), 0);
  assert.equal(clock.place(TEN + 4 * S), 4 * S);
  assert.equal(clock.length, 10 * S + time.PAUSE_ROOM + 5 * S);
  assert.equal(clock.place(TEN + 3601 * S), 10 * S + time.PAUSE_ROOM + S);
  // The middle of the pause is in the middle of its room.
  assert.equal(clock.place(TEN + 1805 * S), 10 * S + time.PAUSE_ROOM / 2);
  assert.deepEqual(clock.pauses, [{ from: TEN + 10 * S, until: TEN + 3600 * S, place: 10 * S, room: time.PAUSE_ROOM }]);
});

test("a place on the timeline is a time again", () => {
  const clock = time.clockOf([[TEN, TEN + 10 * S], [TEN + 3600 * S, TEN + 3605 * S], [TEN + 9000 * S, TEN + 9001 * S]]);
  for (const second of [0, 3.5, 10, 700, 3600, 3602, 8000, 9000.25, 9001]) {
    const at = TEN + second * S;
    assert.ok(Math.abs(clock.time(clock.place(at)) - at) <= 2, `${second} s`);
  }
  // Before the first and after the last there is nothing, but a line can be drawn there.
  assert.equal(clock.place(TEN - 2 * S), -2 * S);
  assert.equal(clock.time(clock.length + S), TEN + 9002 * S);
});

test("a clock without anything is at its beginning", () => {
  const clock = time.clockOf([]);
  assert.equal(clock.length, 0);
  assert.deepEqual(clock.pauses, []);
  assert.equal(clock.place(TEN), 0);
});

test("the clock goes on while something happens, and a new pause is squeezed too", () => {
  const clock = time.clockOf([[TEN, TEN + 10 * S]]);
  clock.reach(TEN + 12 * S);
  assert.equal(clock.length, 12 * S);
  clock.reach(TEN + 11 * S);
  assert.equal(clock.length, 12 * S, "it never goes back");
  clock.begin(TEN + 100 * S);
  clock.reach(TEN + 101 * S);
  assert.equal(clock.length, 12 * S + time.PAUSE_ROOM + S);
  clock.begin(TEN + 103 * S);
  assert.equal(clock.length, 12 * S + time.PAUSE_ROOM + 3 * S, "a short pause splits nothing");
});

test("marks stand at round times, far enough from each other", () => {
  const clock = time.clockOf([[TEN, TEN + 60 * S]]);
  const marks = time.marks(clock, 0, 60 * S, 600);
  assert.ok(marks.length >= 4 && marks.length <= 10, String(marks.length));
  assert.equal(marks[0].text, "10:00:00");
  for (const [one, next] of marks.slice(1).map((mark, at) => [marks[at], mark])) {
    assert.ok(((next.place - one.place) / (60 * S)) * 600 >= time.MARK_ROOM - 1);
  }
  const near = time.marks(clock, 2 * S, 2.5 * S, 600);
  assert.ok(near.every((mark) => /^10:00:02\.\d+$/.test(mark.text)), near.map((mark) => mark.text).join());
  const long = time.clockOf([[TEN, TEN + 7200 * S]]);
  assert.ok(time.marks(long, 0, 7200 * S, 600).every((mark) => /^\d\d:\d\d$/.test(mark.text)));
});

test("the time on both sides of a pause is marked", () => {
  const clock = time.clockOf([[TEN, TEN + 30 * S], [TEN + 3600 * S, TEN + 3630 * S]]);
  const texts = time.marks(clock, 0, clock.length, 900).map((mark) => mark.text);
  assert.ok(texts.some((text) => text.startsWith("10:")) && texts.some((text) => text.startsWith("11:")), texts.join());
});

test("a duration is said in the unit that fits", () => {
  const said = [0, 0.0004, 0.034, 0.96, 1.24, 9.96, 42, 200, 3600, 7500, 90000].map((seconds) => time.duration(seconds * S));
  assert.deepEqual(said, ["0 ms", "0.4 ms", "34 ms", "960 ms", "1.2 s", "10 s", "42 s", "3 min 20 s", "1 h", "2 h 5 min", "1 d 1 h"]);
  assert.equal(time.duration(null), "");
});

test("an event from the server has names instead of numbers", () => {
  const event = time.eventOf(slim(7, 1, 2, { state: "failed", mid: 1.5, parent: 3 }));
  assert.deepEqual(event, {
    id: 7, kind: "tool", lane: "tools", row: 0, by: 0, state: "failed", start: TEN + S, end: TEN + 2 * S, mid: TEN + 1.5 * S,
    name: "read_file", label: "a.txt", parent: 3, turn: 1, of: "c7",
  });
  assert.ok(time.isBad("failed") && time.isBad("unknown") && !time.isBad("refused") && !time.isBad("open"));
});

/** A part of the timeline as the server answers. */
const answer = (shown, crowds = []) => ({ now: TEN + 100 * S, shown, crowds });

test("a part of the timeline takes in what is new and what is different", () => {
  const sheet = time.sheetOf(answer([slim(1, 0, 1), slim(2, 2, null, { state: "open" })]), { from: TEN, until: TEN + 50 * S });
  assert.equal(sheet.has(1).state, "done");
  sheet.put(slim(2, 2, 5));
  sheet.put(slim(3, 6, null, { state: "open", lane: "commands" }));
  assert.equal(sheet.has(2).end, TEN + 5 * S);
  assert.deepEqual(sheet.rows(), { tools: 1, commands: 1 });
  // An event that is not in this part is not kept.
  sheet.put(slim(4, 60, 61));
  assert.equal(sheet.has(4), undefined);
});

test("a part knows whether another one has to be asked for", () => {
  const range = { from: TEN, until: TEN + 50 * S };
  const whole = time.sheetOf(answer([slim(1, 0, 1)]), range);
  assert.ok(whole.isEnough(TEN + 10 * S, TEN + 10.1 * S), "nothing is summed up, so nearer shows nothing new");
  assert.ok(!whole.isEnough(TEN + 40 * S, TEN + 60 * S), "a part of it was not asked for");
  const crowd = [time.LANES.indexOf("tools"), 0, TEN, TEN + 40 * S, 900, 3, 20 * S];
  const summed = time.sheetOf(answer([], [crowd]), range);
  assert.ok(summed.isEnough(TEN, TEN + 40 * S));
  assert.ok(!summed.isEnough(TEN + 10 * S, TEN + 12 * S), "from near there is more to see");
  assert.deepEqual(summed.rows(), { tools: 1 });
  assert.equal(summed.crowds[0].failed, 3);
});

test("the step at a time is the last one that had begun, the inner one of two", () => {
  const sheet = time.sheetOf(
    answer([slim(1, 0, 9, { kind: "turn", lane: "agent" }), slim(2, 1, 3), slim(3, 1, 2, { kind: "command", lane: "commands" }), slim(4, 5, 6)]),
    { from: TEN, until: TEN + 50 * S },
  );
  const at = (second) => sheet.at(TEN + second * S)?.id;
  assert.equal(at(-1), undefined);
  assert.equal(at(0.5), 1);
  assert.equal(at(1.5), 3);
  assert.equal(at(4), 3);
  assert.equal(at(100), 4);
});

test("a part of the timeline only says which step it was when it is sure", () => {
  const range = { from: TEN + 10 * S, until: TEN + 50 * S };
  const at = (sheet, second) => sheet.at(TEN + second * S)?.id;
  // The turn began before this part. What had ended before it is not told.
  const part = time.sheetOf(answer([slim(1, 0, 40, { kind: "turn", lane: "agent" }), slim(9, 20, 21)]), range);
  assert.equal(at(part, 15), undefined, "a step that ended before this part can have begun after the turn");
  assert.equal(at(part, 20), 9);
  assert.equal(at(part, 45), 9);

  const crowd = [time.LANES.indexOf("tools"), 1, TEN + 22 * S, TEN + 30 * S, 900, 0, S];
  const crowded = time.sheetOf(answer([slim(9, 20, 21), slim(950, 40, 41)], [crowd]), range);
  assert.equal(at(crowded, 21.5), 9);
  assert.equal(at(crowded, 25), undefined);
  assert.equal(at(crowded, 38), undefined, "the last one of the crowd began later than what is told");
  assert.equal(at(crowded, 40), 950);
});

test("what is under the pointer is found, also when it is too thin to hit", () => {
  const sheet = time.sheetOf(answer([slim(1, 0, 10), slim(2, 20, 20.001), slim(3, 30, null, { state: "open" })]), { from: TEN, until: TEN + 50 * S });
  const reach = 0.5 * S;
  const find = (second, row = 0) => sheet.find("tools", row, TEN + second * S, reach, TEN + 40 * S)?.id;
  assert.equal(find(5), 1);
  assert.equal(find(20.3), 2);
  assert.equal(find(15), undefined);
  assert.equal(find(39), 3, "one that is open reaches to now");
  assert.equal(find(5, 1), undefined);
});

test("a view is moved and zoomed around a point, and stays where something is", () => {
  const all = { from: 0, until: 100 * S };
  const view = (from, until) => ({ from: from * S, until: until * S });
  const near = time.zoomed(all, 25 * S, 0.5, all);
  assert.deepEqual(near, view(12.5, 62.5));
  assert.deepEqual(time.zoomed(near, 25 * S, 100, all), all);
  assert.deepEqual(time.moved(view(10, 30), -50 * S, all), view(0, 20));
  assert.deepEqual(time.moved(view(10, 30), 500 * S, all), view(80, 100));
  const least = time.zoomed(all, 50 * S, 1e-12, all);
  assert.equal(Math.round(least.until - least.from), time.NEAREST);
});

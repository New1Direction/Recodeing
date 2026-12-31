"use strict";
// The timeline of the debugger: a strip with the whole chat, the time, and a lane for everybody who takes part. It is drawn
// on canvases, because a chat can have a million events. It says what the person wants, and changes nothing itself.
(() => {
  const Time = globalThis.RecodeDebuggerTime;
  const Words = globalThis.RecodeDebuggerWords;

  const NAMES = {
    you: "You", agent: "Agent", helpers: "Helpers", models: "Models", tools: "Tools", approvals: "Approvals", commands: "Commands", files: "Files",
  };
  /** The colour of a lane. The rest of a lane's look is the same for all. */
  const COLORS = {
    you: "--muted", agent: "--dim", helpers: "--muted", models: "--violet", tools: "--mint", approvals: "--amber", commands: "--mint", files: "--muted",
  };
  const ROW = 15;
  const BAR = 12;
  const PAD = 2;
  const AXIS = 20;
  const STRIP = 26;
  /** How near the pointer has to be to something thin, in pixels. */
  const REACH = 5;
  /** From this width on a bar has words in it. */
  const WORDS = 34;
  const LETTER = 5.9;

  const make = (tag, className, ...content) => {
    const node = document.createElement(tag);
    if (className) node.className = className;
    node.append(...content);
    return node;
  };

  /**
   * `wants` is told what the person does: `pick(event)`, `scrub(place)`, `see(view)`, `mark(range or null)`. `redraw()` asks
   * for a new drawing.
   */
  function timeline(wants, redraw) {
    const strip = make("canvas", "dbg-strip");
    const axis = make("canvas", "dbg-axis");
    const field = make("canvas", "dbg-field");
    const names = make("div", "dbg-names");
    const tip = make("div", "dbg-tip");
    tip.hidden = true;
    const scroll = make("div", "dbg-lanes-scroll", names, field);
    axis.tabIndex = 0;
    axis.setAttribute("role", "slider");
    axis.setAttribute("aria-label", "Place in the chat");
    strip.setAttribute("aria-hidden", "true");
    field.setAttribute("aria-hidden", "true");
    const node = make(
      "div", "dbg-timeline",
      make("div", "dbg-line dbg-strip-line", make("span", "dbg-lane-name", "All"), strip),
      make("div", "dbg-line dbg-axis-line", make("span", "dbg-lane-name"), axis),
      scroll, tip,
    );

    let seat = null;
    let width = 0;
    let ratio = 1;
    let paint = null;
    /** The lanes in sight: name, first row's top, rows. */
    let lanes = [];
    let height = 0;
    let hovered = null;

    // ---- size and colours ----

    function fit(canvas, high) {
      const [wide, tall] = [Math.round(width * ratio), Math.round(high * ratio)];
      if (canvas.width !== wide || canvas.height !== tall) {
        canvas.width = wide;
        canvas.height = tall;
        canvas.style.height = `${high}px`;
      }
      const pen = canvas.getContext("2d");
      if (!pen) return null;
      pen.setTransform(ratio, 0, 0, ratio, 0, 0);
      pen.clearRect(0, 0, width, high);
      return pen;
    }

    /** The colours of the theme as they are now. */
    function colors() {
      if (paint) return paint;
      const style = getComputedStyle(node);
      const of = (name) => style.getPropertyValue(name).trim();
      paint = { font: `10.5px ${of("--font-ui") || "sans-serif"}`, small: `10px ${of("--font-ui") || "sans-serif"}` };
      for (const name of ["--text", "--muted", "--dim", "--border", "--border-soft", "--mint", "--violet", "--amber", "--coral", "--panel", "--bg", "--surface-hover"]) paint[name] = of(name);
      return paint;
    }

    /** Puts the lanes in their places. True when they are other ones than before. */
    function arrange(rows) {
      const now = rows.filter(([, count]) => count > 0);
      const key = now.map(([name, count]) => `${name}${count}`).join();
      if (names.dataset.key === key) return false;
      names.dataset.key = key;
      let top = 0;
      lanes = now.map(([name, count]) => {
        const lane = { name, top: top + PAD, rows: count, high: count * ROW + 2 * PAD };
        top += lane.high;
        return lane;
      });
      height = top;
      names.replaceChildren(...lanes.map(({ name, high }) => {
        const label = make("span", "dbg-lane-name", NAMES[name]);
        label.style.height = `${high}px`;
        return label;
      }));
      return true;
    }

    function measure() {
      const wide = strip.parentNode?.clientWidth ? strip.clientWidth : 0;
      ratio = globalThis.devicePixelRatio || 1;
      width = wide || field.clientWidth || 0;
    }

    // ---- where things are ----

    const reachOf = () => ((seat.view.until - seat.view.from) / width) * REACH;
    const xOf = (place, view = seat.view) => ((place - view.from) / (view.until - view.from)) * width;
    const placeAt = (x, view = seat.view) => view.from + (x / width) * (view.until - view.from);
    const timeAt = (x) => seat.clock.time(placeAt(x));
    const laneOf = (name) => lanes.find((lane) => lane.name === name);
    const known = (id) => seat.sheet?.has(id) ?? seat.all?.has(id);

    /** Where a bar begins and ends, in pixels. Everything has some width, however short it was. */
    function edges(from, until) {
      const start = xOf(seat.clock.place(from));
      return [start, Math.max(start + 2, xOf(seat.clock.place(until)) - 0.5)];
    }

    /** What is at this point: an event, a crowd, or nothing. */
    function at(x, y) {
      const lane = lanes.find(({ top, high }) => y >= top - PAD && y < top - PAD + high);
      if (!lane || !seat.sheet) return null;
      const row = Math.min(lane.rows - 1, Math.max(0, Math.floor((y - lane.top) / ROW)));
      const [time, reach] = [timeAt(x), timeAt(x + REACH) - timeAt(x)];
      const event = seat.sheet.find(lane.name, row, time, reach, seat.now);
      if (event) return { event, lane, row };
      const crowd = seat.sheet.crowds.find((one) => one.lane === lane.name && one.row === row && one.start <= time && one.until >= time);
      return crowd ? { crowd, lane, row } : null;
    }

    // ---- drawing ----

    function box(pen, x, y, wide, high, corner = 2.5) {
      pen.beginPath();
      if (wide > 5 && pen.roundRect) pen.roundRect(x, y, wide, high, corner);
      else pen.rect(x, y, wide, high);
    }

    function write(pen, text, x, y, room) {
      const letters = Math.floor(room / LETTER);
      if (letters < 3) return;
      pen.fillText(text.length > letters ? `${text.slice(0, letters - 1)}…` : text, x, y, room);
    }

    /** One event. What failed has a line at its end that is higher than the bar, so that colour is not all that tells it. */
    function bar(pen, event, y, view) {
      const c = colors();
      const isOpen = event.state === "open";
      const [x, end] = edges(event.start, event.end ?? seat.now);
      if (end < -4 || x > width + 4) return;
      const [left, wide] = [Math.max(x, -6), Math.min(end, width + 6) - Math.max(x, -6)];
      const isBad = Time.isBad(event.state);
      const color = isBad ? c["--coral"] : c[COLORS[event.lane]];
      const top = y + (ROW - BAR) / 2;
      const isPicked = seat.picked?.id === event.id;
      const isDim = view.isDim?.(event);
      pen.globalAlpha = isDim ? 0.25 : 1;

      if (event.start === event.end) {
        // It took no time: a mark instead of a bar.
        pen.fillStyle = color;
        box(pen, x - 1.5, top + 1, 4, BAR - 2, 2);
        pen.fill();
      } else if (wide < 5) {
        pen.fillStyle = color;
        pen.fillRect(left, top, wide, BAR);
      } else {
        const waited = event.mid ? Math.min(Math.max(xOf(seat.clock.place(event.mid)), left), left + wide) : left;
        const isHollow = event.state === "refused" || event.state === "unknown";
        pen.fillStyle = color;
        if (!isHollow) {
          pen.globalAlpha *= event.mid ? 0.16 : 0.3;
          box(pen, left, top, wide, BAR);
          pen.fill();
          if (event.mid && left + wide - waited > 1) {
            pen.globalAlpha = (isDim ? 0.25 : 1) * 0.3;
            box(pen, waited, top, left + wide - waited, BAR);
            pen.fill();
          }
        }
        pen.globalAlpha = isDim ? 0.25 : 1;
        if (isHollow) {
          pen.strokeStyle = color;
          pen.lineWidth = 1;
          pen.setLineDash(event.state === "unknown" ? [3, 2] : []);
          box(pen, left + 0.5, top + 0.5, wide - 1, BAR - 1);
          pen.stroke();
          pen.setLineDash([]);
        } else {
          pen.fillRect(left, top, 2, BAR);
        }
        // Stopped before it was done: the end is missing.
        if (event.state === "stopped") {
          pen.clearRect(left + wide - 4, top, 2, BAR);
        }
        if (isOpen) pen.fillRect(left + wide - 2, top, 2, BAR);
        if (wide > WORDS) {
          const inside = Math.max(left, 0);
          pen.fillStyle = c["--text"];
          pen.font = c.font;
          const { title, about } = Words.named(event);
          write(pen, event.lane === "tools" || event.lane === "commands" ? [title, about].filter(Boolean).join(" ") : about || title, inside + 7, y + ROW / 2 + 0.5, Math.min(left + wide, width) - inside - 12);
        }
      }
      if (isBad) {
        const tick = Math.min(Math.max(end - 1.5, x), width + 4);
        pen.fillStyle = c["--coral"];
        pen.fillRect(tick, y, 2, ROW);
        pen.beginPath();
        pen.moveTo(tick - 3, y);
        pen.lineTo(tick + 5, y);
        pen.lineTo(tick + 1, y + 4);
        pen.fill();
      }
      if (isPicked) {
        pen.globalAlpha = 1;
        pen.strokeStyle = c["--text"];
        pen.lineWidth = 1.5;
        box(pen, left - 1.5, top - 1.5, Math.max(wide, 4) + 3, BAR + 3, 3.5);
        pen.stroke();
      }
      pen.globalAlpha = 1;
    }

    /** Many events that are too close to tell them apart: the busier, the fuller. */
    function crowd(pen, { lane, start, until, failed, busy }, y) {
      const c = colors();
      const [x, end] = edges(start, until);
      if (end < 0 || x > width) return;
      const share = Math.min(1, busy / Math.max(1, until - start));
      const high = Math.max(3, BAR * share);
      pen.fillStyle = c[COLORS[lane]];
      pen.globalAlpha = 0.5;
      pen.fillRect(x, y + (ROW - BAR) / 2 + BAR - high, Math.max(1, end - x), high);
      pen.globalAlpha = 1;
      if (failed > 0) {
        pen.fillStyle = c["--coral"];
        pen.fillRect(x, y, Math.max(2, Math.min(3, end - x)), ROW);
      }
    }

    /** Lines from the event at hand to what it belongs to and to what belongs to it. */
    function relations(pen, event) {
      const c = colors();
      const middle = ({ lane, row }) => {
        const found = laneOf(lane);
        return found ? found.top + row * ROW + ROW / 2 : null;
      };
      const join = (child, parent) => {
        const [from, to] = [middle(parent), middle(child)];
        if (from === null || to === null || from === to) return;
        const x = Math.round(xOf(seat.clock.place(child.start))) + 0.5;
        pen.beginPath();
        pen.moveTo(x - 4, from);
        pen.lineTo(x - 4, to);
        pen.lineTo(x, to);
        pen.stroke();
        pen.beginPath();
        pen.arc(x - 4, from, 1.75, 0, 7);
        pen.fill();
      };
      pen.strokeStyle = pen.fillStyle = c["--muted"];
      pen.lineWidth = 1;
      let one = event;
      for (let steps = 0; one?.parent && steps < 12; steps += 1) {
        const parent = known(one.parent);
        if (!parent) break;
        join(one, parent);
        one = parent;
      }
      for (const other of seat.sheet.events.values()) if (other.parent === event.id) join(other, event);
    }

    /** The parts that nothing happened in, with how long that was. */
    function pauses(pen, high, withText) {
      const c = colors();
      for (const pause of seat.clock.pauses) {
        if (pause.until - pause.from <= pause.room) continue;
        const [x, wide] = [xOf(pause.place), (pause.room / (seat.view.until - seat.view.from)) * width];
        if (x + wide < 0 || x > width || wide < 3) continue;
        pen.fillStyle = c["--border-soft"];
        pen.fillRect(x, 0, wide, high);
        pen.strokeStyle = c["--border"];
        pen.lineWidth = 1;
        pen.save();
        pen.beginPath();
        pen.rect(x, 0, wide, high);
        pen.clip();
        pen.beginPath();
        for (let at = x - high; at < x + wide; at += 6) {
          pen.moveTo(at, high);
          pen.lineTo(at + high, 0);
        }
        pen.stroke();
        pen.restore();
        const text = Time.duration(pause.until - pause.from);
        if (withText && wide > text.length * LETTER) {
          pen.fillStyle = c["--panel"];
          pen.fillRect(x + wide / 2 - (text.length * LETTER) / 2 - 3, 3, text.length * LETTER + 6, high - 6);
          pen.fillStyle = c["--muted"];
          pen.textAlign = "center";
          pen.fillText(text, x + wide / 2, high / 2 + 0.5);
          pen.textAlign = "left";
        }
      }
    }

    function drawField(view) {
      const pen = fit(field, height);
      if (!pen) return;
      const c = colors();
      pen.textBaseline = "middle";
      pen.font = c.font;
      lanes.forEach((lane, nth) => {
        if (nth % 2 === 0) return;
        pen.fillStyle = c["--surface-hover"];
        pen.globalAlpha = 0.35;
        pen.fillRect(0, lane.top - PAD, width, lane.high);
        pen.globalAlpha = 1;
      });
      pen.fillStyle = c["--border-soft"];
      for (const { place } of view.marks) pen.fillRect(Math.round(xOf(place)), 0, 1, height);
      pauses(pen, height, false);
      if (seat.sheet) {
        for (const one of seat.sheet.crowds) {
          const lane = laneOf(one.lane);
          if (lane) crowd(pen, one, lane.top + one.row * ROW);
        }
        // Of what is thinner than a pixel, one is enough.
        const last = new Map();
        const thin = (seat.view.until - seat.view.from) / width;
        for (const event of seat.sheet.events.values()) {
          const lane = laneOf(event.lane);
          if (!lane) continue;
          const key = lane.top + event.row;
          const took = (event.end ?? seat.now) - event.start;
          const isAlike = took < thin && event.start - (last.get(key) ?? -Infinity) < thin && !Time.isBad(event.state) && seat.picked?.id !== event.id;
          if (isAlike) continue;
          last.set(key, event.start);
          bar(pen, event, lane.top + event.row * ROW, view);
        }
        const picked = seat.picked && (known(seat.picked.id) ?? seat.picked);
        if (picked) relations(pen, picked);
      }
      if (seat.range) range(pen, height);
      head(pen, height, false);
    }

    function range(pen, high) {
      const c = colors();
      const [x, end] = [xOf(seat.range.from), xOf(seat.range.until)];
      pen.fillStyle = c["--text"];
      pen.globalAlpha = 0.09;
      pen.fillRect(x, 0, end - x, high);
      pen.globalAlpha = 0.6;
      pen.fillRect(x, 0, 1, high);
      pen.fillRect(end - 1, 0, 1, high);
      pen.globalAlpha = 1;
    }

    /** The line at the moment that is shown. */
    function head(pen, high, withKnob) {
      if (seat.head === null) return;
      const x = Math.round(xOf(seat.head));
      if (x < -6 || x > width + 6) return;
      pen.fillStyle = colors()["--text"];
      pen.fillRect(x, withKnob ? 8 : 0, 1, high);
      if (!withKnob) return;
      pen.beginPath();
      if (pen.roundRect) pen.roundRect(x - 4, 3, 9, 9, 3);
      else pen.rect(x - 4, 3, 9, 9);
      pen.fill();
    }

    function drawAxis(view) {
      const pen = fit(axis, AXIS);
      if (!pen) return;
      const c = colors();
      pen.textBaseline = "middle";
      pen.font = c.small;
      pauses(pen, AXIS, true);
      for (const { place, text } of view.marks) {
        const x = Math.round(xOf(place));
        pen.fillStyle = c["--border"];
        pen.fillRect(x, AXIS - 5, 1, 5);
        pen.fillStyle = c["--dim"];
        pen.fillText(text, x + 4, AXIS / 2 + 0.5);
      }
      if (seat.range) range(pen, AXIS);
      head(pen, AXIS, true);
    }

    /** The whole chat in a strip, with what the lanes below show of it. */
    function drawStrip() {
      const pen = fit(strip, STRIP);
      if (!pen || !seat.all) return;
      const c = colors();
      const all = { from: 0, until: Math.max(1, seat.clock.length) };
      const step = Math.max(1.5, (STRIP - 4) / Math.max(1, lanes.length));
      const top = (name) => 2 + lanes.findIndex((lane) => lane.name === name) * step;
      const put = (lane, from, until, isBad, alpha) => {
        const x = xOf(seat.clock.place(from), all);
        const wide = Math.max(1, xOf(seat.clock.place(until), all) - x);
        pen.globalAlpha = alpha;
        pen.fillStyle = c[COLORS[lane]];
        pen.fillRect(x, top(lane), wide, Math.max(1, step - 1));
        if (!isBad) return;
        pen.globalAlpha = 1;
        pen.fillStyle = c["--coral"];
        pen.fillRect(Math.min(x + wide, width - 1.5) - 0.5, 0, 1.5, STRIP);
      };
      for (const one of seat.all.crowds) put(one.lane, one.start, one.until, one.failed > 0, 0.35 + 0.65 * Math.min(1, one.busy / Math.max(1, one.until - one.start)));
      for (const event of seat.all.events.values()) put(event.lane, event.start, event.end ?? seat.now, Time.isBad(event.state), event.kind === "turn" ? 0.5 : 0.85);
      pen.globalAlpha = 1;
      const [x, end] = [xOf(seat.view.from, all), xOf(seat.view.until, all)];
      if (x > 0.5 || end < width - 0.5) {
        pen.fillStyle = c["--panel"];
        pen.globalAlpha = 0.62;
        pen.fillRect(0, 0, x, STRIP);
        pen.fillRect(end, 0, width - end, STRIP);
        pen.globalAlpha = 1;
        pen.strokeStyle = c["--muted"];
        pen.lineWidth = 1;
        box(pen, x + 0.5, 0.5, Math.max(4, end - x - 1), STRIP - 1, 3);
        pen.stroke();
      }
      if (seat.head !== null) {
        pen.fillStyle = c["--text"];
        pen.fillRect(Math.round(xOf(seat.head, all)), 0, 1, STRIP);
      }
    }

    /** Draws `next`. `isDim(event)` says which events the filter leaves out. */
    function draw(next, isDim = null) {
      seat = next;
      if (!seat?.view) return;
      measure();
      arrange(seat.lanes);
      if (width < 1) return;
      const view = { marks: Time.marks(seat.clock, seat.view.from, seat.view.until, width), isDim };
      drawStrip();
      drawAxis(view);
      drawField(view);
      const now = Math.round((seat.head ?? 0) / 1000);
      axis.setAttribute("aria-valuemin", "0");
      axis.setAttribute("aria-valuemax", String(Math.round(seat.clock.length / 1000)));
      axis.setAttribute("aria-valuenow", String(now));
      axis.setAttribute("aria-valuetext", Time.timeOfDay(seat.clock.time(seat.head ?? 0), 1000));
    }

    // ---- what is under the pointer ----

    function showTip(found, x, y) {
      const key = found?.event ? `e${found.event.id}` : found?.crowd ? `c${found.crowd.start}` : "";
      field.style.cursor = key ? "pointer" : "";
      if (!key) {
        tip.hidden = true;
        hovered = null;
        return;
      }
      if (hovered !== key) {
        hovered = key;
        const lines = [];
        if (found.event) {
          const event = found.event;
          const { title, about, isCode } = Words.named(event);
          lines.push(make("strong", "", title));
          if (about) lines.push(make(isCode ? "code" : "span", "dbg-tip-about", about));
          const took = event.end === event.start ? "" : event.end ? Time.duration(event.end - event.start) : `${Time.duration(seat.now - event.start)} so far`;
          const waited = event.kind === "request" && event.mid ? `first word after ${Time.duration(event.mid - event.start)}` : event.kind === "tool" && event.mid ? `waited ${Time.duration(event.mid - event.start)}` : "";
          const state = event.state === "done" ? "" : Words.stateOf(event.state)[0];
          lines.push(make("span", "dbg-tip-facts", [Words.whose(event), state, took, waited, Time.timeOfDay(event.start, 1000)].filter(Boolean).join(", ")));
        } else {
          const { count, failed } = found.crowd;
          lines.push(make("strong", "", Words.many(count, "step")), make("span", "dbg-tip-facts", `${failed ? `${failed} failed. ` : ""}Zoom in to see them.`));
        }
        tip.replaceChildren(...lines);
      }
      tip.hidden = false;
      const [wide, all] = [tip.offsetWidth || 0, node.clientWidth || 0];
      tip.style.left = `${Math.max(4, Math.min(x + 12, all - wide - 6))}px`;
      tip.style.top = `${y + 16}px`;
    }

    // ---- what the person does ----

    const placeOf = (canvas, event) => {
      const area = canvas.getBoundingClientRect();
      return [event.clientX - area.left, event.clientY - area.top];
    };

    /** Follows the pointer from its press on `canvas` until it is let go. `move` gets how far it is from there. */
    function drag(canvas, begin) {
      canvas.addEventListener("pointerdown", (event) => {
        if (event.button !== 0 || !seat?.view) return;
        const [x, y] = placeOf(canvas, event);
        const work = begin(x, y, event);
        if (!work) return;
        showTip(null);
        event.preventDefault();
        canvas.setPointerCapture?.(event.pointerId);
        let hasMoved = false;
        const move = (next) => {
          const [now] = placeOf(canvas, next);
          if (!hasMoved && Math.abs(now - x) < 3) return;
          hasMoved = true;
          work.move(now);
        };
        const end = (last) => {
          canvas.removeEventListener("pointermove", move);
          canvas.removeEventListener("pointerup", end);
          canvas.removeEventListener("pointercancel", end);
          if (!hasMoved && last.type === "pointerup") work.press?.();
        };
        canvas.addEventListener("pointermove", move);
        canvas.addEventListener("pointerup", end);
        canvas.addEventListener("pointercancel", end);
      });
    }

    const whole = () => ({ from: 0, until: Math.max(1, seat.clock.length) });

    drag(axis, (x) => {
      const go = (at) => wants.scrub(Math.min(Math.max(0, placeAt(at)), seat.clock.length));
      go(x);
      return { move: go };
    });

    drag(field, (x, y, event) => {
      const before = seat.view;
      const start = placeAt(x);
      if (event.shiftKey) {
        return {
          move: (now) => {
            const other = Math.min(Math.max(0, placeAt(now)), seat.clock.length);
            wants.mark({ from: Math.min(start, other), until: Math.max(start, other) });
          },
          press: () => wants.mark(null),
        };
      }
      return {
        move: (now) => wants.see(Time.moved(before, ((x - now) / width) * (before.until - before.from), whole())),
        press: () => {
          const found = at(x, y);
          if (found?.event) wants.pick(found.event);
          else if (found?.crowd) wants.see(Time.within(seat.clock.place(found.crowd.start), Math.max(Time.NEAREST, seat.clock.place(found.crowd.until) - seat.clock.place(found.crowd.start)), whole()));
          else wants.scrub(Math.min(Math.max(0, start), seat.clock.length));
        },
      };
    });

    field.addEventListener("dblclick", (event) => {
      if (!seat?.view) return;
      const found = at(...placeOf(field, event));
      if (!found?.event) return wants.see(whole());
      const [from, until] = [seat.clock.place(found.event.start), seat.clock.place(found.event.end ?? seat.now)];
      const room = Math.max(until - from, Time.NEAREST) * 1.25;
      return wants.see(Time.within(from - (room - (until - from)) / 2, Math.min(room, whole().until), whole()));
    });

    // In the strip the part that is shown can be moved, and pulled at its edges.
    drag(strip, (x) => {
      const all = whole();
      const [first, last] = [xOf(seat.view.from, all), xOf(seat.view.until, all)];
      const before = { ...seat.view };
      const side = Math.abs(x - first) < 6 ? "from" : Math.abs(x - last) < 6 ? "until" : "";
      if (side) {
        return {
          move: (now) => {
            const place = Math.min(Math.max(0, placeAt(now, all)), all.until);
            const [from, until] = side === "from" ? [Math.min(place, before.until - Time.NEAREST), before.until] : [before.from, Math.max(place, before.from + Time.NEAREST)];
            wants.see({ from: Math.max(0, from), until });
          },
        };
      }
      const room = before.until - before.from;
      const isInside = x >= first && x <= last;
      const start = isInside ? before : Time.within(placeAt(x, all) - room / 2, room, all);
      if (!isInside) wants.see(start);
      return {
        move: (now) => wants.see(Time.moved(start, placeAt(now, all) - placeAt(x, all), all)),
        press: () => { if (isInside) wants.scrub(placeAt(x, all)); },
      };
    });

    node.addEventListener("wheel", (event) => {
      if (!seat?.view || width < 1) return;
      const isZoom = event.ctrlKey || event.metaKey;
      const isSideways = Math.abs(event.deltaX) > Math.abs(event.deltaY) || event.shiftKey;
      const canScroll = scroll.scrollHeight > scroll.clientHeight + 1;
      if (!isZoom && !isSideways && canScroll) return;
      event.preventDefault();
      const size = event.deltaMode === 1 ? 16 : 1;
      if (isZoom) {
        const [x] = placeOf(field, event);
        const factor = Math.exp(Math.max(-60, Math.min(60, event.deltaY * size)) * 0.01);
        wants.see(Time.zoomed(seat.view, placeAt(Math.min(Math.max(0, x), width)), factor, whole()));
      } else {
        const by = (isSideways && event.deltaX ? event.deltaX : event.deltaY) * size;
        wants.see(Time.moved(seat.view, (by / width) * (seat.view.until - seat.view.from), whole()));
      }
    }, { passive: false });

    field.addEventListener("pointermove", (event) => {
      if (!seat?.view || event.buttons) return showTip(null);
      const [x, y] = placeOf(field, event);
      const area = node.getBoundingClientRect();
      return showTip(at(x, y), event.clientX - area.left, event.clientY - area.top);
    });
    field.addEventListener("pointerleave", () => showTip(null));

    return {
      node,
      axis,
      draw,
      /** The theme or the size has changed. */
      refresh() {
        paint = null;
        redraw();
      },
      /** How wide the timeline is, in pixels. */
      get width() {
        if (!width) measure();
        return width;
      },
      hideTip: () => showTip(null),
    };
  }

  globalThis.RecodeDebuggerLanes = { timeline, NAMES };
})();

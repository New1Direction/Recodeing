/* A command on its way out. Its letters leave the phone's screen and fly to the wall that has to hold them. There
   they break and run down the glass, or get through, or they come home when nothing had to stop them. The graphics
   card moves them (booth-effects.js); this file only says when, where to and what they spell. */
(function () {
  "use strict";
  const { booth, boothMist: mist, document: doc } = window;
  if (!booth || !mist || !doc) return;

  const LINE = 16; // letters
  const LINES = 3;
  const CELL = [40, 62]; // pixels for one letter
  const SIZE = [0.047, 0.073]; // and meters, on the glass
  const TURNS = [0, Math.PI / 2, Math.PI, -Math.PI / 2]; // which way each wall faces: front, right, back, left
  const HIGH = 1.42; // where on the glass the text lands
  const ENDS = { stop: 0, through: 1, stay: 2 };
  const HITS_AFTER = 740; // ms, as in the shader
  const LASTS = 3400;
  const FONT = '600 50px ui-monospace, "SF Mono", Menlo, Consolas, monospace';

  const { state } = booth;
  const canvas = doc.createElement("canvas");
  canvas.width = LINE * CELL[0];
  canvas.height = LINES * CELL[1];
  let sentAt = -1e6;

  /* Cuts the command into short lines, and shortens it when it is too long to fly. */
  function lines(command) {
    const most = LINE * LINES;
    const text = command.length > most ? `${command.slice(0, most - 1)}…` : command;
    return text.match(new RegExp(`.{1,${LINE}}`, "gu")) || [" "];
  }

  function spell(rows) {
    const c = canvas.getContext("2d");
    c.fillStyle = "#000";
    c.fillRect(0, 0, canvas.width, canvas.height);
    c.fillStyle = "#fff";
    c.font = FONT;
    c.textAlign = "center";
    c.textBaseline = "middle";
    rows.forEach((row, y) =>
      [...row].forEach((letter, x) => c.fillText(letter, (x + 0.5) * CELL[0], (y + 0.5) * CELL[1], CELL[0])),
    );
    canvas.stale = true;
  }

  /** Sends a command to a wall (0 to 3). `verdict` is "stop", "through" or "stay", and `tone` its color. */
  function launch({ command, wall, verdict, tone }, now) {
    const rows = lines(command);
    const longest = Math.max(...rows.map((row) => row.length));
    spell(rows);
    sentAt = now;
    state.flight = {
      canvas,
      count: rows.length * LINE,
      fly: [0, ENDS[verdict], rows.length * LINE, rows.length],
      to: [TURNS[Math.max(0, wall)], HIGH, longest],
      tone,
    };
    if (verdict !== "stop") return;
    const spots = rows.flatMap((row, y) =>
      [...row].flatMap((letter, x) =>
        letter === " " ? [] : [[(x - (longest - 1) / 2) * SIZE[0], HIGH + ((rows.length - 1) / 2 - y) * SIZE[1]]],
      ),
    );
    mist.splash(wall, spots, now + HITS_AFTER);
  }

  /** Moves the letters on. Says whether there is still something to see. */
  function move(now) {
    if (!state.flight) return false;
    if (now - sentAt > LASTS) {
      state.flight = null;
      return false;
    }
    state.flight.fly[0] = (now - sentAt) / 1000;
    return true;
  }

  window.boothFlight = { launch, move, hitsAfter: HITS_AFTER };
})();

/* The mist on the booth's glass. A finger writes two words on each wall, letter by letter, and water runs down from
   them. The pointer wipes the mist away wherever it touches the glass, and so does a command that broke there. On the
   frosted glass at the front there is a list, and it only ever gets longer. */
(function () {
  "use strict";
  const { booth, boothMath } = window;
  if (!booth || !boothMath) return;

  const WORDS = [
    ["only", "here"],
    ["no", "line"],
    ["no", "push"],
    ["no", "keys"],
  ]; // front, right, back, left
  /* Where water runs down: which word, which letter, how far across it, how long, and how far below the line the
     letter reaches. */
  const DRIPS = [
    [
      [1, 0, 0.14, 92, 0],
      [1, 0, 0.84, 34, 0],
      [1, 2, 0.24, 126, 0],
      [1, 3, 0.52, 58, 0],
      [0, 1, 0.15, 26, 0],
    ],
    [
      [1, 0, 0.5, 66, 0],
      [1, 1, 0.5, 132, 0],
      [1, 2, 0.84, 38, 0],
      [1, 3, 0.5, 88, 0],
      [0, 0, 0.14, 24, 0],
    ],
    [
      [1, 0, 0.16, 48, 54],
      [1, 1, 0.84, 108, 0],
      [1, 2, 0.5, 36, 0],
      [1, 3, 0.14, 134, 0],
      [1, 3, 0.84, 62, 0],
    ],
    [
      [1, 0, 0.14, 118, 0],
      [1, 1, 0.52, 46, 0],
      [1, 3, 0.5, 84, 0],
      [0, 1, 0.5, 30, 0],
    ],
  ];
  const CELL = 512; // each wall has a square of the canvas
  const SPAN = 0.79; // meters of glass that it covers from side to side
  const TALL = 1.1; // and from top to bottom, so it is drawn a little squashed
  const TOP = 1.96; // how high that starts
  const GLASS = [0.8, 2.03];
  const HALF = 0.46; // from the booth's middle to a wall
  const TYPE = { font: '212px "Booth", "Space Grotesk", sans-serif', first: 214, step: 190 };
  const WIPE = { ms: 5200, width: 58, pause: 160 };
  const TRAIL = { ms: 1500, late: 420, shortest: 18, longest: 170 };
  const LIST = {
    top: 1024,
    height: 256,
    font: '46px "Booth", "Space Grotesk", sans-serif',
    first: 66,
    step: 55,
    most: 4,
    ms: 900,
  };

  const { state, words } = booth;
  const { clamp, smooth } = boothMath;
  const ink = words.getContext("2d");
  const drawn = [-1, -1, -1, -1, -1];
  let wipes = [[], [], [], []];
  let trails = [[], [], [], []];
  let list = { lines: [], at: 0 };

  /* Writes a word up to `done` letters. Gives where each letter stands. */
  function writeWord(word, row, done) {
    const y = TYPE.first + row * TYPE.step;
    let x = (CELL - ink.measureText(word).width) / 2;
    return [...word].map((letter, i) => {
      const from = x;
      const width = ink.measureText(letter).width;
      const part = clamp(done - i);
      if (part > 0) {
        ink.save();
        ink.beginPath();
        ink.rect(x - 8, y - 200, (width + 14) * part, 290);
        ink.clip();
        ink.fillText(letter, x, y);
        ink.restore();
      }
      x += width;
      return { from, width };
    });
  }

  function run(x, y, length, width) {
    if (length <= 0) return;
    ink.lineWidth = width;
    ink.beginPath();
    ink.moveTo(x, y);
    ink.lineTo(x + Math.sin(x) * 1.5, y + length);
    ink.stroke();
    ink.beginPath();
    ink.arc(x + Math.sin(x) * 1.5, y + length, width * 0.72, 0, Math.PI * 2); // the drop at its end
    ink.fill();
  }

  /* When the words are finished, water runs down from them. */
  function runDown(wall, letters, done) {
    const wet = clamp((done - 0.7) / 0.3);
    if (!wet) return;
    DRIPS[wall].forEach(([row, letter, across, length, below], i) => {
      const { from, width } = letters[row][letter];
      const y = TYPE.first + row * TYPE.step - 8 + below;
      run(from + width * across, y, length * smooth(0, 1, wet), 5 + (i % 3) * 1.6);
    });
  }

  /* The way down that each broken letter took. */
  const runTrails = (points, now) =>
    points.forEach(({ x, y, at, length, width }) =>
      run(x, y, length * (1 - (1 - clamp((now - at) / TRAIL.ms)) ** 2.4) * (now > at ? 1 : 0), width),
    );

  function wipeAway(points, now) {
    ink.lineWidth = WIPE.width;
    points.slice(1).forEach((p, i) => {
      const from = points[i];
      if (p.at - from.at > WIPE.pause) return;
      ink.globalAlpha = 1 - (now - p.at) / WIPE.ms;
      ink.beginPath();
      ink.moveTo(from.x, from.y);
      ink.lineTo(p.x, p.y);
      ink.stroke();
    });
    ink.globalAlpha = 1;
  }

  /* Green is where there is mist, and red where it has been wiped away. */
  function inSquare(x, y, width, height, draw) {
    ink.save();
    ink.translate(x, y);
    ink.beginPath();
    ink.rect(0, 0, width, height);
    ink.clip();
    ink.fillStyle = "rgb(0 214 0)";
    ink.fillRect(0, 0, width, height);
    ink.fillStyle = ink.strokeStyle = "#f00";
    ink.textBaseline = "alphabetic";
    ink.lineCap = "round";
    draw();
    ink.restore();
    words.stale = true;
  }

  /** Draws one wall's glass. `done` goes from 0 to 1 while the words are written. */
  function write(wall, done, now) {
    wipes = wipes.map((points) => points.filter((p) => now - p.at < WIPE.ms));
    const isMoving = wipes[wall].length > 0 || trails[wall].some((t) => now - t.at < TRAIL.ms);
    const key = Math.round(done * 220) + trails[wall].length * 1000 + (isMoving ? now : 0);
    if (drawn[wall] === key) return;
    drawn[wall] = key;
    const [first, second] = WORDS[wall];
    const reached = done * (first.length + second.length + 1.5);
    inSquare((wall % 2) * CELL, (1 - (wall >> 1)) * CELL, CELL, CELL, () => {
      ink.scale(1, SPAN / TALL);
      ink.font = TYPE.font;
      const letters = [writeWord(first, 0, reached), writeWord(second, 1, reached - first.length)];
      runDown(wall, letters, done);
      runTrails(trails[wall], now);
      wipeAway(wipes[wall], now);
    });
  }

  const onCanvas = (across, high) => ({ x: (across / SPAN + 0.5) * CELL, y: ((TOP - high) / SPAN) * CELL });

  /** Something broke on a wall at `at`: every spot, in meters across and up, leaves a trail down the glass. */
  function splash(wall, spots, at) {
    trails = trails.map((old, i) =>
      i === wall
        ? spots.map(([across, high]) => ({
            ...onCanvas(across + (Math.random() - 0.5) * 0.02, high),
            at: at + Math.random() * TRAIL.late,
            length: TRAIL.shortest + Math.random() ** 2.2 * TRAIL.longest,
            width: 2.6 + Math.random() * 3.2,
          }))
        : old,
    );
  }

  /** Puts the list on the frosted glass. The last line is written by hand when it is new. */
  function note(lines, now) {
    if (lines.length !== list.lines.length) list = { lines, at: now };
    const done = state.isStill ? 1 : clamp((now - list.at) / LIST.ms);
    const key = lines.length * 1000 + Math.round(done * 200);
    if (drawn[4] === key) return;
    drawn[4] = key;
    const shown = lines.slice(-LIST.most);
    inSquare(0, LIST.top, CELL, LIST.height, () => {
      ink.font = LIST.font;
      shown.forEach((line, i) => {
        const isLast = i === shown.length - 1;
        ink.save();
        ink.beginPath();
        ink.rect(0, i * LIST.step + 14, isLast ? 40 + ink.measureText(line).width * done + 8 : CELL, LIST.step + 14);
        ink.clip();
        ink.fillText(line, 40, LIST.first + i * LIST.step);
        ink.restore();
      });
    });
  }

  /** Wipes the mist where a point of the screen, in CSS pixels, meets the glass. Says whether it did. */
  function wipe(x, y, now) {
    const { from, along } = booth.ray(x, y);
    const touched = state.gap.map((gap, wall) => {
      if (state.mist[wall] < 0.4) return null;
      const axis = wall % 2 ? 0 : 2;
      const side = wall < 2 ? 1 : -1;
      const reach = (side * (HALF + gap) - from[axis]) / along[axis];
      const [px, py, pz] = from.map((v, i) => v + along[i] * reach);
      const across = [px, -pz, -px, pz][wall];
      const isOnGlass = reach > 0 && Math.abs(across) < SPAN / 2 && py > GLASS[0] && py < GLASS[1];
      return isOnGlass ? { ...onCanvas(across, py), at: now } : null;
    });
    wipes = wipes.map((points, wall) => (touched[wall] ? [...points, touched[wall]] : points));
    return touched.some(Boolean);
  }

  window.boothMist = { write, wipe, splash, note, lasts: WIPE.ms };
})();

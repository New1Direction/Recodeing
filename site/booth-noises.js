/* The noises of the place, worked out as samples: rain, a lamp, a telephone bell, glass. Nothing here is a recording,
   and nothing here plays. booth-sound.js starts this as a worker when the visitor turns the sound on, so that the
   page never waits for it. It gets the samples per second, and sends one noise after the other. */
(function () {
  "use strict";
  const self = globalThis;
  self.window = self; // where booth-math.js puts its things
  self.importScripts("booth-math.js");
  const { smooth } = self.boothMath;

  const TAU = Math.PI * 2;
  const between = (low, high) => low + Math.random() * (high - low);
  const white = () => Math.random() * 2 - 1;

  // ---- What every noise is made of. `rate` is always samples per second ----

  /** So many seconds of sound. `at` gives the value for a time. */
  const sound = (rate, seconds, at) => {
    const out = new Float32Array(Math.round(rate * seconds));
    for (let i = 0; i < out.length; i++) out[i] = at(i / rate);
    return out;
  };

  /** Lays one sound over another, from a certain second on. What doesn't fit comes round to the start in a loop. */
  function lay(out, piece, from, loud, isLoop) {
    for (let i = 0; i < piece.length; i++) {
      const at = from + i;
      if (at < out.length) out[at] += piece[i] * loud;
      else if (isLoop) out[at - out.length] += piece[i] * loud;
    }
  }

  /** Something struck: it sounds at `hz` and fades. `bend` lets the pitch rise or fall on the way. */
  const struck = (rate, hz, fade, bend = 0) => {
    const ends = fade * 6;
    return sound(rate, ends, (t) => {
      const edge = Math.min(1, t / 0.0008, (ends - t) / fade);
      return Math.sin(TAU * hz * t * (1 + bend * t)) * Math.exp(-t / fade) * edge;
    });
  };

  /** A breath of noise between two pitches. */
  function hiss(rate, seconds, low, high, shape) {
    const [open, shut] = [high, low].map((hz) => 1 - Math.exp((-TAU * hz) / rate));
    let [upper, lower] = [0, 0];
    return sound(rate, seconds, (t) => {
      upper += (white() - upper) * open;
      lower += (upper - lower) * shut;
      return (upper - lower) * shape(t);
    });
  }

  /** Makes the loudest moment of a sound exactly this loud. */
  function levelled(out, peak) {
    let most = 0;
    for (const v of out) most = Math.max(most, Math.abs(v));
    return most ? out.map((v) => (v / most) * peak) : out;
  }

  // ---- What never stops ----

  const LOOP = 5; // seconds
  const SEAM = 0.25;
  /* What the drops fall on: how many in a loop, their pitch, how long they sound, how loud, and how the pitch bends. */
  const FALLS_ON = [
    { drops: 1500, hz: [2100, 6400], fade: [0.0008, 0.0022], loud: 0.2, bend: 0 }, // glass
    { drops: 420, hz: [170, 430], fade: [0.005, 0.012], loud: 0.17, bend: 0 }, // the roof
    { drops: 46, hz: [780, 1500], fade: [0.012, 0.024], loud: 0.09, bend: 9 }, // a puddle
  ];
  const KINDS = 14; // different drops for each

  /* The rain far off, as one wash. Its end runs into its beginning. */
  function wash(rate) {
    const long = Math.round(rate * LOOP);
    const seam = Math.round(rate * SEAM);
    let [a, b, c, low] = [0, 0, 0, 0];
    const shut = 1 - Math.exp((-TAU * 380) / rate);
    const all = sound(rate, LOOP + SEAM, () => {
      const w = white();
      a = 0.99765 * a + w * 0.099046;
      b = 0.963 * b + w * 0.2965164;
      c = 0.57 * c + w * 1.0526913;
      const pink = a + b + c + w * 0.1848;
      low += (pink - low) * shut;
      return (pink - low) * 0.05;
    });
    return all
      .slice(0, long)
      .map((v, i) => (i < seam ? v * Math.sqrt(i / seam) + all[long + i] * Math.sqrt(1 - i / seam) : v));
  }

  /** Rain all around, for the left and the right ear. */
  function rain(rate) {
    const ears = [wash(rate), wash(rate)];
    FALLS_ON.forEach(({ drops, hz, fade, loud, bend }) => {
      const kinds = Array.from({ length: KINDS }, () => struck(rate, between(...hz), between(...fade), bend));
      for (let i = 0; i < drops; i++) {
        const from = Math.floor(Math.random() * ears[0].length);
        const side = Math.random();
        const size = loud * Math.random() ** 3; // most drops are small
        ears.forEach((ear, right) => lay(ear, kinds[i % KINDS], from, size * Math.sqrt(right ? side : 1 - side), true));
      }
    });
    return ears;
  }

  /** The lamp: twice the frequency of the mains, and what rings along with it. */
  const hum = (rate) => [
    sound(rate, 1, (t) =>
      [0.5, 0.32, 0.2, 0.12, 0.09, 0.05].reduce(
        (sum, loud, i) => sum + loud * Math.sin(TAU * 120 * (i + 1) * t + i),
        0,
      ),
    ),
  ];

  // ---- What happens once ----

  /* Two bells and a clapper between them, for as long as the phone shakes. */
  function bell(rate) {
    const out = new Float32Array(Math.round(rate * 1.6));
    const bells = [1310, 1570].map((hz) => {
      const one = new Float32Array(Math.round(rate * 0.6));
      for (const [times, fade, loud] of [
        [1, 0.1, 1],
        [2.72, 0.05, 0.42],
        [5.1, 0.018, 0.2],
      ])
        lay(one, struck(rate, hz * times, fade), 0, loud);
      return one;
    });
    for (const burst of [0, 0.52])
      for (let i = 0; i < 18; i++) lay(out, bells[i % 2], Math.round((burst + i * 0.022) * rate), smooth(0, 3, i + 1));
    return levelled(out, 0.3);
  }

  /* Something hits a pane: a thud, the glass that rings, and the drops that come off it. */
  function glass(rate) {
    const out = hiss(
      rate,
      0.7,
      2600,
      9000,
      (t) => 0.5 * Math.exp(-t / 0.05) + 0.16 * smooth(0.04, 0.14, t) * Math.exp(-t / 0.16),
    );
    for (const [hz, fade, loud] of [
      [92, 0.055, 1],
      [610, 0.03, 0.4],
      [1870, 0.05, 0.22],
      [3120, 0.035, 0.13],
      [4730, 0.02, 0.08],
    ])
      lay(out, struck(rate, hz, fade), 0, loud);
    return levelled(out, 0.5);
  }

  /* The lights go out: a switch, and everything winds down. */
  function dark(rate) {
    const out = sound(rate, 1.1, (t) => Math.sin(TAU * 118 * t * (1 - 0.36 * t)) * Math.exp(-t / 0.3) * 0.5);
    lay(out, struck(rate, 54, 0.12), 0, 1);
    lay(
      out,
      hiss(rate, 0.05, 700, 4200, (t) => Math.exp(-t / 0.008)),
      0,
      0.9,
    );
    return levelled(out, 0.55);
  }

  /* So many small clicks, spread over a time. */
  function clicks(rate, seconds, many, [low, high], when) {
    const out = new Float32Array(Math.round(rate * seconds) + rate / 10);
    for (let i = 0; i < many; i++) {
      const from = Math.round(rate * seconds * when(i / many));
      lay(
        out,
        hiss(rate, 0.03, low, high, (t) => Math.exp(-t / between(0.002, 0.006))),
        from,
        between(0.4, 1),
      );
    }
    return out;
  }

  /* The printer in the phone: it writes a line, moves the paper, and writes the next. */
  function print(rate, lines = 20, seconds = 1.8) {
    const each = seconds / lines;
    const line = hiss(rate, each, 900, 5200, (t) => {
      const isWriting = t < each * 0.72;
      return isWriting ? 0.35 + 0.65 * (Math.sin(TAU * 310 * t) > 0) : 0.12;
    });
    const out = new Float32Array(Math.round(rate * seconds));
    for (let i = 0; i < lines; i++) lay(out, line, Math.round(i * each * rate), 1);
    return levelled(out, 0.13);
  }

  /* Two soft notes, one after the other. */
  function good(rate) {
    const out = new Float32Array(Math.round(rate * 0.9));
    [
      [587, 0],
      [880, 0.09],
    ].forEach(([hz, from]) => {
      lay(out, struck(rate, hz, 0.13), Math.round(from * rate), 1);
      lay(out, struck(rate, hz * 2, 0.05), Math.round(from * rate), 0.18);
    });
    return levelled(out, 0.2);
  }

  /* Everything that happens once, by name. */
  const ONCE = {
    bell,
    glass,
    dark,
    print,
    good,
    lamp: (rate) =>
      levelled(
        clicks(rate, 0.42, 5, [900, 5200], (t) => t ** 0.8),
        0.22,
      ),
    windows: (rate) =>
      levelled(
        clicks(rate, 1.7, 46, [1400, 6500], (t) => t),
        0.12,
      ),
    key: (rate) =>
      levelled(
        hiss(rate, 0.04, 500, 3800, (t) => Math.exp(-t / 0.004)),
        0.12,
      ),
    fly: (rate) =>
      levelled(
        hiss(rate, 0.76, 420, 2300, (t) => smooth(0, 0.7, t) ** 2 * (1 - smooth(0.7, 0.76, t))),
        0.16,
      ),
    gone: (rate) =>
      levelled(
        hiss(rate, 1.2, 260, 1500, (t) => (1 - smooth(0, 1.2, t)) ** 2),
        0.2,
      ),
    flood: (rate) =>
      levelled(
        hiss(rate, 1.6, 90, 620, (t) => smooth(0, 0.25, t) * (1 - smooth(0.6, 1.6, t))),
        0.34,
      ),
    tap: (rate) => levelled(struck(rate, 330, 0.014), 0.14),
    busy: (rate) =>
      levelled(
        sound(rate, 1.25, (t) => {
          const [on, off] = [smooth(0, 0.006, t % 0.5), smooth(0.24, 0.25, t % 0.5)];
          return (Math.sin(TAU * 480 * t) + Math.sin(TAU * 620 * t)) * on * (1 - off);
        }),
        0.07,
      ),
  };

  /* The two pitches a telephone sends for each key. */
  const ROWS = [697, 770, 852, 941];
  const COLUMNS = [1209, 1336, 1477];
  const KEYS = 12;
  const dial = (rate, key) => {
    const [row, column] = [ROWS[Math.floor(key / 3)], COLUMNS[key % 3]];
    return sound(
      rate,
      0.09,
      (t) =>
        (Math.sin(TAU * row * t) + Math.sin(TAU * column * t)) *
        0.035 *
        smooth(0, 0.004, t) *
        (1 - smooth(0.07, 0.09, t)),
    );
  };

  self.onmessage = ({ data: rate }) => {
    const send = (name, ears) =>
      self.postMessage(
        { name, ears },
        ears.map((ear) => ear.buffer),
      );
    const falls = rain(rate);
    const rises = falls.map((ear) => ear.slice().reverse());
    send("falls", falls);
    send("rises", rises);
    send("hum", hum(rate));
    for (const [name, make] of Object.entries(ONCE)) send(name, [make(rate)]);
    for (let key = 0; key < KEYS; key++) send(`key ${key}`, [dial(rate, key)]);
    self.close();
  };
})();

/* What happens in the booth. landing.js and landing-machines.js say what the visitor did through window.boothWalk,
   and each part here acts it out: the phone rings, a command flies at a wall, a budget fills up, workers come and go,
   and time runs back. booth-walk.js moves the camera and asks for it all once per frame. */
(function () {
  "use strict";
  const win = window;
  const { booth, boothMath, boothMist: mist, boothChan: chan, boothFlight: flight, boothShots: shots } = win;
  const { boothKeys: keys } = win;
  if (!booth || !boothMath || !mist || !chan || !flight || !shots || !keys) return;

  const { state, prints } = booth;
  const { clamp, mix, smooth } = boothMath;
  const sound = win.boothSound || { play() {} };
  const calm = win.matchMedia("(prefers-reduced-motion: reduce)");
  const towers = [...win.document.querySelectorAll("[data-tower]")];
  const LONG_AGO = -1e6;
  const MINT = [0.115, 0.767, 0.357];
  const RED = "#ff8d73";
  const PALE = "#7fbf9f";

  /* How much of the way to go in one frame, so that it looks the same at any frame rate. */
  const part = (dt, speed) => (calm.matches ? 1 : 1 - Math.exp(-dt * speed));
  const since = (then, ms, now) => clamp((now - then) / ms);

  let busyUntil = 0;
  let isStale = true;
  function stir(ms) {
    const now = win.performance.now();
    busyUntil = Math.max(busyUntil, now + ms);
    isStale = true;
    return now;
  }

  // ---- The phone. It rings until somebody answers, and the eighth call can put the lights out ----

  const RING = { ms: 940, every: 3200, bursts: [0, 520], burst: 400 };
  const DARK = { falls: 170, ends: 2700, back: 460, light: [0.5, 0.1, 0.8, 0.35, 1] };
  const LINE = /.{1,14}/g; // how much of a command fits on one line of its screen
  const PATIENCE = 3; // how often it is heard before somebody does something
  const phone = { rangAt: LONG_AGO, darkAt: LONG_AGO, command: "npm test", isOver: false, heard: 0 };

  function ringing(now) {
    const t = now - phone.rangAt;
    if (t > RING.ms || calm.matches) return 0;
    return Math.max(...RING.bursts.map((at) => Math.sin(Math.PI * clamp((t - at) / RING.burst))));
  }

  /* How dark it is, from 0 to 1. The lamp comes back with a flutter. */
  function darkness(now) {
    const t = now - phone.darkAt;
    if (calm.matches || t > DARK.ends + DARK.back) return 0;
    if (t < DARK.ends) return smooth(0, DARK.falls, t);
    return (
      1 - DARK.light[Math.min(DARK.light.length - 1, Math.floor(((t - DARK.ends) / DARK.back) * DARK.light.length))]
    );
  }

  function ring(name, now) {
    if (name === "ask" && !phone.isOver && !calm.matches && now - phone.rangAt > RING.every) {
      phone.rangAt = now;
      chan.listen(now);
      if (phone.heard < PATIENCE) sound.play("bell");
      phone.heard += 1;
    }
    const loud = ringing(now);
    if (loud || now - phone.darkAt < DARK.ends + DARK.back) busyUntil = Math.max(busyUntil, now + 50);
    const shake = Math.sin(now * 0.085) * loud;
    state.handset = [shake * 0.0022, 0.004 * loud + Math.abs(shake) * 0.007, 0.004 * loud, shake * 0.052];
    return loud;
  }

  // ---- The probe. A command flies out of the phone, and one of the walls holds it ----

  const TONES = { stop: [1, 0.12, 0.045], through: [1, 0.55, 0.16], stay: MINT };
  const LEANS = [0.3, 1.2, -2.2, -0.62]; // how far the camera walks around to see each wall
  const FACES = [0, Math.PI / 2, Math.PI, -Math.PI / 2]; // which way each wall is from the middle
  const LEAN = { pull: 24, brake: 9.4 };
  const FOG = { most: 0.92, waits: 90, writes: 760 };
  const HEARD = { stop: "glass", through: "gone", stay: "good" };
  const SAID = { stop: ["refused", RED], through: ["allowed", "#ffc46b"], stay: ["allowed", "#b9ffdc"] };
  const probe = { wall: 3, verdict: "stop", hitAt: LONG_AGO, sentAt: LONG_AGO, command: "", lean: LEANS[3], speed: 0 };
  let fog = [0, 0, 0, FOG.most];
  let touch = MINT;

  function send({ wall, verdict, command, isFirst }) {
    const now = stir(3600);
    const isQuiet = isFirst || calm.matches;
    const hitAt = isQuiet ? LONG_AGO : now + flight.hitsAfter;
    Object.assign(probe, { wall, verdict, command, sentAt: now, hitAt });
    if (isQuiet) return;
    flight.launch({ command, wall, verdict, tone: TONES[verdict] }, now);
    sound.play("fly");
    sound.play(HEARD[verdict], flight.hitsAfter);
    chan.watch(now, wall < 0 ? null : FACES[wall]);
    if (verdict === "stay") chan.hop(hitAt);
    else if (verdict === "through") chan.sulk(hitAt);
    else chan.duck(hitAt);
  }

  /* The camera walks to the wall and comes to rest there. */
  function leanOver(dt, weight) {
    const want = (probe.wall < 0 ? 0.12 : LEANS[probe.wall]) * weight;
    if (calm.matches) return Object.assign(probe, { lean: want, speed: 0 });
    probe.speed += ((want - probe.lean) * LEAN.pull - probe.speed * LEAN.brake) * dt;
    probe.lean += probe.speed * dt;
    if (Math.abs(probe.speed) > 0.004) isStale = true;
    return probe;
  }

  function dressWalls(dt, now, { view, middle }) {
    const isHit = now >= probe.hitAt;
    const isHeld = isHit && probe.wall >= 0;
    const beat = 1 - smooth(0.2, 1, since(probe.hitAt, 1500, now));
    fog = fog.map((v, i) => mix(v, isHeld && probe.verdict === "stop" && i === probe.wall ? FOG.most : 0, part(dt, 5)));
    if (fog.some((v) => v > 0.01 && v < FOG.most - 0.02)) isStale = true;
    // The wall is dark until something hits it, so it can change color at once.
    touch =
      view.probe > 0.5 ? TONES[isHeld ? probe.verdict : "stay"] : touch.map((v, i) => mix(v, MINT[i], part(dt, 9)));
    const held = isHeld ? (0.42 + 0.9 * beat) * view.probe : 0;
    const allRight = isHit && probe.verdict === "stay" ? 0.55 * beat * view.probe : 0;
    state.gap = [view.front, view.right, view.back, view.left];
    state.lift = view.lift;
    state.touch = touch;
    state.heat = view.probe > 0.5 && isHeld && probe.verdict !== "stay" ? 1 : 0;
    state.hot = state.gap.map((_, i) => Math.max(view[`hot${i}`], probe.wall === i ? held : allRight));
    state.mist = state.gap.map((_, i) => Math.max(view[`mist${i}`], fog[i] * view.probe));
    shots.writing(middle, calm.matches).forEach(({ wall, done }) => mist.write(wall, done, now));
    if (view.probe > 0.05 && probe.wall >= 0)
      mist.write(probe.wall, isHit ? since(probe.hitAt + FOG.waits, FOG.writes, now) : 0, now);
    return isHeld && probe.verdict === "stop" ? 0.42 * beat * view.probe : 0;
  }

  // ---- The budget. The water is what has been spent, and the roof is the limit ----

  const CEILING = 1.96; // meters of water that a whole budget comes to
  const KICK = { ms: 700, high: 0.05 };
  const tank = {
    want: [0, 2.3],
    level: [0, 0],
    next: 2.8,
    step: 1,
    lines: [["$0.10"], ["$0.10"]],
    kickAt: LONG_AGO,
    limit: "0.10",
  };

  function fill(levels, { limit, next, spent, other, worst, step }) {
    const now = stir(2600);
    const isMoved = limit !== tank.limit;
    if (levels[1] > 1 && tank.want[1] <= 1) sound.play("flood");
    Object.assign(tank, {
      want: levels,
      next: worst,
      step,
      limit,
      kickAt: isMoved ? now : tank.kickAt,
      lines: [
        [`spent  $${spent}`, `next   $${next}`, `limit  $${limit}`],
        [
          levels[1] > 1 ? [`spent  $${other}`, RED] : `spent  $${other}`,
          `limit  $${limit}`,
          levels[1] > 1 ? ["too late", RED] : "",
        ],
      ],
    });
  }

  /* Past the ceiling, the water lifts the roof. */
  const overflow = (level) => (level > 1 ? Math.min(0.4, 0.07 + (level - 1) * 0.25) : 0);

  function pour(dt, now, { view }) {
    tank.level = tank.level.map((v, i) => mix(v, tank.want[i], part(dt, 3.4)));
    const { pair } = view;
    const kick = calm.matches ? 1 : since(tank.kickAt, KICK.ms, now);
    const bounce = KICK.high * (1 - kick) ** 2 * Math.abs(Math.sin(kick * 9.4));
    state.water =
      pair > 0.01
        ? tank.level.map((v, i) => [
            Math.min(v, 1) * CEILING * pair ** 2,
            (i ? overflow(v) : bounce) * pair,
            smooth(1, 1.1, v) * pair,
          ])
        : [];
    const foot = tank.level[0] * CEILING;
    state.next = [foot, tank.next * CEILING, smooth(0.72, 1, pair), tank.step * CEILING];
    if (pair > 0.5 && !calm.matches) busyUntil = Math.max(busyUntil, now + 60); // the water never lies still
  }

  // ---- The workers, each in a booth of its own ----

  const crew = { states: ["waiting", "failed", "waiting"], light: [1, 1, 1], red: [0, 0, 0] };
  const flicker = (now, i) =>
    calm.matches ? 0.82 : 0.82 + 0.18 * Math.sin(now * 0.007 + i * 2.1) * Math.sin(now * 0.0031 + i);
  const LIGHT = { working: flicker, waiting: () => 1, failed: () => 0.62, merging: () => 1.45, merged: () => 1.12 };
  const DONE = {
    working: ["working"],
    waiting: ["3 of 3", "pass"],
    failed: [
      ["2 of 3", RED],
      ["fail", RED],
    ],
    merging: ["merging"],
    merged: ["merged"],
  };

  function work(dt, now, { view }) {
    const isLeft = view.row > 0.3 && crew.states.includes("merged");
    crew.light = crew.light.map((v, i) => {
      const own = LIGHT[crew.states[i]](now, i);
      return mix(v, isLeft && crew.states[i] === "failed" ? 0.34 : own, part(dt, 8));
    });
    crew.red = crew.red.map((v, i) => mix(v, crew.states[i] === "failed" ? 1 : 0, part(dt, 7)));
    if (view.row > 0.3 && crew.states.some((is) => is === "working" || is === "merging"))
      busyUntil = Math.max(busyUntil, now + 100);
  }

  // ---- The booths along the curb ----

  const SEATS = [0, 1.95, 3.9];
  const FLUTTER = [0, 0.55, 0.12, 0.9, 0.4, 1];
  /* The lamps of the others go on while the camera comes nearer. */
  const lampAt = (weight) =>
    FLUTTER[Math.min(FLUTTER.length - 1, Math.floor(clamp((weight - 0.5) / 0.32) * (FLUTTER.length - 1)))];

  let sign = "";
  function putUp(words) {
    if (words !== sign) prints.limit(words);
    sign = words;
  }

  /* The red shaft on the first booth is what the next request could cost. It says so once it stands out of the roof. */
  const tag = win.document.getElementById("next-tag");
  const TAG = { at: [0, 2.72, 0], from: 2.7, to: 3 }; // meters
  function nameShaft({ pair }) {
    if (!tag) return;
    const top = (tank.level[0] + tank.next) * CEILING;
    const shown = smooth(0.6, 1, pair) * smooth(TAG.from, TAG.to, top);
    const spot = shown > 0 && booth.project(TAG.at);
    tag.style.visibility = spot ? "visible" : "";
    if (!spot) return;
    tag.style.opacity = shown.toFixed(3);
    tag.style.transform = `translate(${spot.x.toFixed(1)}px, ${spot.y.toFixed(1)}px) translate(-50%, -50%)`;
  }

  function standBooths(view, red, power) {
    const { pair, row } = view;
    const isRow = smooth(0.4, 0.9, row);
    const flood = smooth(1, 1.06, tank.level[1]) * pair;
    const others = Math.max(pair, row);
    state.rows = [
      [SEATS[0], 0, mix(power, crew.light[0], isRow), Math.max(red, crew.red[0] * isRow)],
      [SEATS[1], 0, lampAt(others) * mix(1, crew.light[1], isRow), Math.max(flood, crew.red[1] * isRow)],
      [SEATS[2], 0, lampAt(row) * crew.light[2], crew.red[2] * isRow],
    ].slice(0, row > 0.02 ? 3 : pair > 0.02 ? 2 : 1);
    state.shown = [1, smooth(0, 0.4, others), smooth(0, 0.45, row)];
    const { SIGNS } = booth;
    const swapped = view.limit;
    if (swapped > 0.5) putUp(pair > 0.5 ? "checks first" : `--max-cost ${tank.limit}`);
    nameShaft(view);
    state.signs = [
      swapped > 0.5 ? SIGNS.limit : SIGNS.name,
      pair > row ? SIGNS.other : SIGNS.name,
      smooth(0.06, 0.3, Math.min(Math.abs(swapped - 0.5), Math.abs(pair - 0.5))),
      pair > 0.02 && row > 0.02 ? smooth(0.1, 0.4, Math.abs(pair - row)) : 1,
    ];
  }

  // ---- Undo: the rain goes back up. The list on the glass stays, and gets longer ----

  const REWIND_MS = 2400;
  const RINGS = { near: 0.55, far: 4.2 };
  const turn = { at: LONG_AGO, way: 1, list: ["1  Fixed two bugs"] };

  function turnTime(isApplied) {
    const now = stir(REWIND_MS + 700);
    const line = `${turn.list.length + 1}  ${isApplied ? "Redone" : "Undone"}`;
    Object.assign(turn, { at: now, way: isApplied ? 1 : -1, list: [...turn.list, line] });
    chan.hop(isApplied ? now : now + REWIND_MS * 0.92);
  }

  function runBack(now, { view }) {
    const t = since(turn.at, REWIND_MS, now);
    const swing = calm.matches ? 0 : Math.sin(Math.PI * t);
    const out = turn.way > 0 ? smooth(0, 1, t) : 1 - smooth(0, 1, t);
    state.ring = [mix(RINGS.near, RINGS.far, out), swing * view.undo];
    state.note = view.undo;
    if (view.undo > 0.02) mist.note(turn.list, now);
    return swing * turn.way;
  }

  // ---- The towers. One window is one run ----

  const WINDOWS = 64;
  const FLOORS = 8.6;
  const LIGHTING_MS = 1700;
  const FOOT = 1.7; // where the camera sees the water end
  const TURN = 37; // the windows light up here and there, not in rows
  const NEARLY = 36; // px
  const suite = { at: Infinity, runs: [] };
  const totals = [...win.document.querySelectorAll("[data-total]")];

  /* Lights one tower's windows, and counts them above it. */
  function lightTower(runs, i, lit) {
    const on = runs.map((isPass, run) => isPass && (run * TURN) % WINDOWS < lit);
    on.forEach((isLit, run) => {
      if (isLit) state.lit[i * 2 + (run >> 5)] |= 1 << (run & 31);
    });
    const text = `${on.filter(Boolean).length} of ${WINDOWS}`;
    if (lit > 0 && totals[i] && totals[i].textContent !== text) totals[i].textContent = text;
  }

  /* `runs` says for each tower which windows light up. The first time, they wait until somebody is looking. */
  function light(runs, isFirst) {
    Object.assign(suite, { at: isFirst ? Infinity : stir(LIGHTING_MS + 200), runs });
    if (!isFirst) sound.play("windows");
  }

  /** Puts the towers behind their places on the page. */
  function standTowers(now, { view }) {
    state.towers = [
      [0, 0, 0, 0],
      [0, 0, 0, 0],
    ];
    if (view.towers < 0.02 || !towers.length) return;
    const { width, height } = shots.size();
    const onScreen = shots.skyline().map(({ left, right, roof, z }) => {
      const [a, b, foot] = [
        [left, roof, z],
        [right, roof, z],
        [left, FOOT, z],
      ].map((p) => booth.project(p));
      return a && b && foot ? { left: a.x, right: b.x, top: a.y, floor: (foot.y - a.y) / FLOORS } : null;
    });
    if (onScreen.includes(null)) return;
    // The names stand above the towers, so they wait until the towers have reached their place.
    const isPlaced = view.towers > 0.9 && Math.abs(onScreen[0].top - towers[0].getBoundingClientRect().top) < NEARLY;
    towers[0].closest(".towers").classList.toggle("is-placed", isPlaced);
    if (isPlaced && suite.at === Infinity) {
      suite.at = stir(LIGHTING_MS + 200);
      sound.play("windows");
    }
    const lit = Math.round((calm.matches ? 1 : since(suite.at, LIGHTING_MS, now)) * WINDOWS);
    state.floor = (onScreen[0].floor / height) * 2;
    state.towers = onScreen.map((b) => [
      (b.left / width) * 2 - 1,
      (b.right / width) * 2 - 1,
      1 - (b.top / height) * 2,
      view.towers,
    ]);
    state.lit.fill(0);
    suite.runs.forEach((runs, i) => lightTower(runs, i, lit));
  }

  // ---- The end. The camera backs away, and she waves ----

  const FAR = 6.2; // meters
  let isLeaving = false;
  function sayGoodbye({ view, near }) {
    const was = isLeaving;
    isLeaving = near.name === "end" && view.dist > FAR;
    if (isLeaving && !was) chan.cheer(stir(1900), 1);
  }

  // ---- The phone's own screen ----

  const FILMED = ["near", "film", "receipt"];
  const still = new win.Image();
  const film = win.document.getElementById("film");
  if (film) still.src = film.getAttribute("poster");

  function probeLines(now) {
    if (!probe.command) return ["", "recode"];
    if (now < probe.hitAt) return [["$", PALE], ...(probe.command.match(LINE) || []).slice(0, 3)];
    return ["", probe.command === "npm test" ? "3 of 3 pass" : SAID[probe.verdict]];
  }

  function showOnPhone(name, now, view) {
    const isFree = view.row < 0.4 && view.limit < 0.4 && view.film < 0.2 && name !== "ask";
    const dialed = isFree && keys.lines(now);
    if (dialed) prints.write(dialed, { size: 72 });
    else if (view.row > 0.4) crew.states.forEach((is, seat) => prints.write(["", ...DONE[is]], { size: 64, seat }));
    else if (view.limit > 0.4) tank.lines.forEach((lines, seat) => prints.write(lines, { size: 54, seat }));
    else if (FILMED.includes(name)) showFilm(view);
    else if (name === "ask" && phone.isOver)
      prints.write(["", phone.command], { size: 64, back: phone.darkAt === LONG_AGO ? undefined : "#4b0f07" });
    else if (name === "ask")
      prints.write([["allow this?", PALE], ...(phone.command.match(LINE) || []).slice(0, 3)], { size: 54 });
    else if (name === "probe") prints.write(probeLines(now), { size: 54 });
    else if (name === "undo") prints.write(["", turn.way > 0 ? "3 of 3 pass" : ["2 of 3 fail", RED]], { size: 64 });
    else prints.write(["", chan.isAsleep(now) ? "zzz" : "recode"], { size: 96 });
  }

  /* The recording runs on the phone too, so that nothing jumps when the video takes over or lets go. */
  function showFilm(view) {
    if (view.film > 0.995 && film.readyState > 1) return; // the video covers it
    if (film && film.readyState > 1) prints.paint(film, `film ${film.currentTime.toFixed(1)}`);
    else if (still.complete && still.naturalWidth) prints.paint(still, "still");
  }

  /* The light that comes from the screen. When the lamp is out, it is the only one. */
  const screenLight = (name, dark) =>
    name === "ask" && phone.isOver && dark > 0.02 ? [1.5, 0.24, 0.12] : [0.32, 1, 0.66];

  // ---- For the page and the camera ----

  const LANDS = [368, 828]; // ms: when her boots come down
  const api = {
    get isStill() {
      return calm.matches;
    },
    cheer() {
      chan.cheer(stir(1900), 2);
      LANDS.forEach((ms) => sound.play("tap", ms));
    },
    welcome: () => chan.cheer(stir(1900), 1),
    ring(command) {
      Object.assign(phone, { rangAt: stir(RING.ms), command, isOver: false, heard: 1 });
      chan.listen(phone.rangAt);
      sound.play("bell");
    },
    hangUp(isCaught) {
      const now = stir(DARK.ends + DARK.back + 400);
      const command = isCaught ? "caught" : ["too late", "#ffc2b3"];
      Object.assign(phone, { rangAt: LONG_AGO, darkAt: isCaught ? LONG_AGO : now, command, isOver: true });
      sound.play(isCaught ? "good" : "dark");
      if (!isCaught) sound.play("lamp", DARK.ends);
      if (isCaught) chan.cheer(now, 2);
      else chan.sulk(now + DARK.ends);
    },
    /* Somebody touched the phone. */
    jingle() {
      phone.rangAt = stir(RING.ms);
      chan.listen(phone.rangAt);
      sound.play("bell");
    },
    /* Somebody pressed one of its keys, to dial or only to answer it. */
    dial(key, isCall) {
      const now = stir(400);
      if (isCall && !keys.isDialing(now)) chan.listen(now);
      keys.press(key, now, isCall);
    },
    probe: send,
    fill,
    print: () => sound.play("print"),
    workers(states) {
      stir(1400);
      if (states.includes("merged") && !crew.states.includes("merged")) sound.play("good");
      crew.states = states;
    },
    turn: turnTime,
    light,
  };

  /** Acts everything out for one frame. Gives what the camera and the rain need to know. */
  function play(dt, now, scene) {
    const { view, near } = scene;
    const loud = ring(near.name, now);
    const dark = darkness(now) * view.ask;
    const red = dressWalls(dt, now, scene);
    pour(dt, now, scene);
    work(dt, now, scene);
    const beat = probe.verdict === "stay" && now >= probe.hitAt ? 1 - smooth(0.2, 1, since(probe.hitAt, 1500, now)) : 0;
    standBooths(view, red, 1 + 0.4 * beat * view.probe);
    standTowers(now, scene);
    const spin = runBack(now, scene);
    sayGoodbye(scene);
    if (keys.follow(now)) {
      sound.play("busy");
      chan.sulk(stir(1900));
    }
    showOnPhone(near.name, now, view);
    state.screenLight = screenLight(near.name, dark);
    if (flight.move(now)) busyUntil = Math.max(busyUntil, now + 50);
    return { spin, dark, lamp: (1 - 0.15 * loud) * (1 - 0.985 * dark), crew: view.row > 0.3 ? crew.states : null };
  }

  /** Says whether something still moves, and forgets it. */
  function isBusy(now) {
    const was = isStale || now < busyUntil;
    isStale = false;
    return was;
  }

  win.boothActs = { api, play, leanOver, isBusy, stir };
})();

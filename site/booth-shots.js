/* Where the camera stands for each part of the page, and how it gets from one part to the next.
   Every part has a data-shot name in index.html; booth-walk.js asks for the view at a scroll position. */
(function () {
  "use strict";
  const win = window;
  const doc = win.document;
  const { booth, boothMath } = win;
  if (!booth || !boothMath) return;

  const { clamp, mix, smooth } = boothMath;
  const NARROW = 860; // px: up to this width the booth stands above the words
  const TIGHT = 1200; // and up to this one it stands a little further to the side
  const ASIDE = 0.08;
  const SIDEWAYS = { aside: 0.18, back: 2.1 }; // on a phone held sideways the words take more than half of the width
  const ROOM = 1.35; // how much further back a tall window may push the camera, unless a view asks for more
  const FULL = 1400; // from here on there is room for the booth beside the long lists
  const ROUND = Math.PI * 2;

  /* az and el are the angles around the booth, dist how far away, x, y and z what the camera looks at, and sx
     and sy where on the screen that point goes. front, right, back and left pull a wall out, hot lights its
     edges and mist fogs it. The others say how much of a scene is there: ask, probe and undo are what the
     visitor can do, limit writes the ceiling on the roof, pair and row are the other booths, and pin holds the
     phone under a part of the page. */
  const BASE = {
    az: 0,
    el: 0.03,
    dist: 8,
    x: 0,
    y: 1.12,
    z: 0,
    sx: 0.4,
    sy: 0.06,
    lamp: 1,
    lift: 0,
    front: 0,
    right: 0,
    back: 0,
    left: 0,
    hot0: 0,
    hot1: 0,
    hot2: 0,
    hot3: 0,
    mist0: 0,
    mist1: 0,
    mist2: 0,
    mist3: 0,
    ask: 0,
    probe: 0,
    undo: 0,
    limit: 0,
    pair: 0,
    row: 0,
    pin: 0,
    film: 0,
    towers: 0,
  };
  /* `leave` is what changes while the part is being read. */
  const SHOTS = {
    hero: { az: -0.24, dist: 8, sx: 0.44, sy: 0.12 },
    ask: { az: 0.18, el: 0.07, dist: 2.35, y: 1.2, z: -0.12, sy: 0, ask: 1, leave: { az: 0.25 } },
    intro: { az: -0.72, el: 0.1, dist: 6.5, sx: 0.42, sy: 0, leave: { az: -0.62 } },
    write: {
      az: 0.14,
      room: 1.6,
      el: 0.05,
      dist: 4.4,
      y: 1.26,
      sx: 0.36,
      front: 0.55,
      hot0: 1,
      mist0: 1,
      leave: { az: 0.34 },
    },
    network: {
      az: 0.8,
      el: 0.34,
      dist: 6,
      x: 0.35,
      y: 1.85,
      sy: 0,
      right: 0.45,
      hot1: 1,
      mist1: 1,
      leave: { az: 0.94 },
    },
    push: { az: 2.7, el: -0.04, dist: 5.1, y: 1.4, sy: 0.02, back: 0.5, hot2: 1, mist2: 1, leave: { az: 2.92 } },
    keys: { az: 4.64, el: 0.02, dist: 3.1, y: 1.42, sx: 0.42, left: 0.2, hot3: 1, mist3: 1, leave: { az: 4.76 } },
    probe: { az: 5.98, room: 1.6, el: 0.05, dist: 4.6, y: 1.16, sx: 0.5, probe: 1 },
    near: { az: 6.52, el: 0.06, dist: 2.3, x: 0.08, y: 1.16, z: -0.2, sx: 0.46, leave: { az: 6.44 } },
    film: { film: 1, pin: 1, az: ROUND, el: 0, lamp: 0.16 },
    receipt: {
      pin: 1,
      az: ROUND,
      el: 0,
      lamp: 0.42,
      via: { az: ROUND, el: 0.02, dist: 1.5, x: 0.2, y: 1.2, z: -0.19, sx: 0.4, sy: -0.02 },
    },
    roof: { az: 5.6, el: 0.46, dist: 6.6, y: 1.72, sx: 0.4, sy: -0.04, limit: 1, leave: { az: 5.74, lift: 0.62 } },
    meter: { az: 6.24, el: 0.05, dist: 8.5, x: 1.05, sx: 0.45, sy: 0.02, pair: 1, limit: 1 },
    kernel: {
      az: 6.5,
      room: 1.6,
      dist: 9,
      x: 1.05,
      y: 1.24,
      sx: 0.45,
      sy: -0.08,
      pair: 1,
      limit: 1,
      leave: { az: 6.58 },
    },
    swarm: { az: 5.18, room: 1.6, el: 0.07, dist: 9.6, x: 2.2, y: 1.08, sx: 0.48, row: 1, leave: { az: 5.28 } },
    undo: { az: 6.1, el: -0.08, dist: 4.5, y: 0.78, sx: 0.42, sy: 0.02, undo: 1 },
    bench: { az: ROUND, el: 0, dist: 4, x: -9, y: 1.7, z: -7, sx: 0, towers: 1 },
    book: { az: 6.52, el: 0.1, dist: 3.2, x: 0.04, y: 0.96, z: -0.2, sx: 0.73, sy: 0, leave: { az: 6.38 } },
    limits: { az: 6.02, el: 0.06, dist: 3.4, x: 0, y: 1.06, z: -0.1, sx: 0.82, sy: 0, leave: { az: 5.9 } },
    end: {
      az: 6.1,
      el: 0.05,
      dist: 5.4,
      y: 1.14,
      sx: 0.44,
      sy: 0.02,
      room: 1.6,
      leave: { az: 6.24, el: 0.035, dist: 17, sy: 0.06 },
    },
  };
  /* Up to FULL the camera looks out over the harbour while the long lists are there. */
  const HARBOUR = {
    book: { az: 6.42, el: 0, dist: 4, x: -14, y: 1.7, z: -8, leave: { x: -15.5 } },
    limits: { az: 6.3, el: 0, dist: 4, x: -16.5, y: 1.6, z: -8, leave: { x: -18 } },
  };
  const ON_NARROW = {
    hero: { sy: 0.43, dist: 9.6 },
    ask: { y: 1.1, sy: 0.53 },
    intro: { dist: 9 },
    write: { az: 0.44 },
    network: { dist: 6.6, sy: 0.48 },
    meter: { dist: 12 },
    kernel: { x: 1, az: 6.5, dist: 12 },
    swarm: { az: 5.1, x: 1.9, sy: 0.4, dist: 12 },
    undo: { sy: 0.18 },
    end: { az: 6.36, dist: 8, leave: { az: 6.28, dist: 14, sy: 0.4 } },
    ...HARBOUR,
  };
  const NARROW_SY = 0.36;
  const HEADER = 0.09; // what the header covers, as a share of the screen
  /* The highest thing in these has to stay clear of the header. In meters. */
  const TALL = { hero: 2.35, intro: 2.35, write: 1.99, probe: 1.95, meter: 2.9, kernel: 2.9, swarm: 2.35, end: 2.35 };
  /* How many meters have to fit across a narrow screen. */
  const SPANS = { write: 1.6, network: 1.5, push: 1.6, keys: 1.6, probe: 1.75, meter: 3.4, kernel: 3.4, swarm: 4 };
  /* Which way each wall is pulled, as x and z. The order is the order of the walls: 0 to 3. */
  const WALLS = { write: [0, 1], network: [1, 0], push: [0, -1], keys: [-1, 0] };
  /* The phone's screen lies under the video, and its slot is where the receipt comes out. `down` is how far that
     point is from the top of the page's part, as a share of its width. `shape` is a whole picture's width by height. */
  const PINS = {
    film: { on: "#film", x: 0.217, y: 1.178, z: -0.1874, width: 0.138, shape: 1280 / 760 },
    receipt: { on: ".slip-feed", x: 0.205, y: 0.9455, z: -0.19, width: 0.098, down: 0 },
  };
  const HOLD = { most: 0.42, extra: 0.12, film: 0.26, hero: 0.14 }; // how long a view stands still, in screens
  const WRITING = { ahead: 0.3, lasts: 0.52, seen: 1.3 };
  const TOWERS_AT = 90; // meters away

  const keys = Object.keys(BASE);
  const wallNames = Object.keys(WALLS);
  const lens = 1 / Math.tan(booth.state.shot.fov / 2);
  const pins = Object.fromEntries(
    Object.entries(PINS).map(([name, pin]) => [name, { ...pin, el: doc.querySelector(pin.on) }]),
  );
  const towers = [...doc.querySelectorAll("[data-tower]")];
  const ease = (t) => t * t * t * (t * (t * 6 - 15) + 10);
  /* From one view to another. The distance shrinks by the same share all the way, so that a dive looks even. */
  const blend = (a, b, t) => ({
    ...Object.fromEntries(keys.map((key) => [key, mix(a[key], b[key], t)])),
    dist: a.dist * (b.dist / a.dist) ** t,
  });

  const sideways = doc.querySelector("#sideways"); // the styles for that phone say when they apply
  const isSideways = () => Boolean(sideways) && win.matchMedia(sideways.media).matches;

  let width = 1;
  let height = 1;
  let stops = [];
  let skyline = []; // the towers as they stand across the water: left, right and roof, in meters

  /* The camera steps back until what matters fits across, and turns to the wall that is pulled out. */
  function onNarrow(full, name) {
    const shot = { ...full, sy: NARROW_SY, ...ON_NARROW[name], sx: 0 };
    const [outX, outZ] = WALLS[name] || [0, 0];
    const cos = Math.cos(shot.az);
    const sin = Math.sin(shot.az);
    const aside = (outX * cos - outZ * sin) * 0.8;
    const fits = ((SPANS[name] || 0) * lens * height) / (2 * width);
    const dist = Math.max(shot.dist * clamp(1.75 - width / height, 1, 1.45), fits);
    const clear = TALL[name] ? 1 - 2 * HEADER - ((TALL[name] - shot.y) * lens) / (dist - 0.5) : 1;
    return { ...shot, x: shot.x + cos * aside, z: shot.z - sin * aside, dist, sy: Math.min(shot.sy, clear) };
  }

  /* Where a tower is on the screen while it is pinned: a wide screen pins the whole scene, a narrow one only them. */
  function pinned(el) {
    const isPinned = (part) => part && win.getComputedStyle(part).position === "sticky";
    const holder = [el.closest(".towers"), el.closest(".bench-stage")].find(isPinned);
    const { left, right, top, bottom } = el.getBoundingClientRect();
    if (!holder) return { left, right, top, bottom };
    const down = parseFloat(win.getComputedStyle(holder).top) - holder.getBoundingClientRect().top;
    return { left, right, top: top + down, bottom: bottom + down };
  }

  function fitted(name) {
    const full = { ...BASE, ...SHOTS[name] };
    if (full.towers && towers.length) return { ...full, sy: 1 - (pinned(towers[0]).bottom / height) * 2 }; // the water starts there
    if (full.pin) return full;
    const isBeside = isSideways();
    if (width <= NARROW && !isBeside) return onNarrow(full, name);
    const back = isBeside ? SIDEWAYS.back : 1.5;
    const dist = full.dist * clamp((back * height) / width, 1, full.room || ROOM);
    const isTight = width <= TIGHT && full.sx > 0;
    const aside = isBeside ? SIDEWAYS.aside : ASIDE;
    const placed = isTight ? { ...full, dist: dist * 1.06, sx: full.sx + aside } : { ...full, dist };
    return width <= FULL ? { ...placed, ...HARBOUR[name] } : placed;
  }

  function stop(el) {
    const name = el.dataset.shot;
    const box = el.getBoundingClientRect();
    const middle = box.top + win.scrollY + box.height / 2;
    const extra = name === "film" ? HOLD.film : HOLD.extra;
    const half = Math.max(0, box.height / 2 - height * HOLD.most) + height * extra;
    const { leave, via, ...view } = fitted(name);
    const until = { ...view, ...leave };
    return { name, view, until, via: via && { ...until, ...via }, from: middle - half, to: middle + half };
  }

  /* The bench's camera looks straight over the water, so a spot on the screen is easy to find in the world. */
  function buildSkyline(view) {
    const eye = [view.x, view.y, view.z + view.dist];
    const across = (px) => eye[0] + (((px / width) * 2 - 1 - view.sx) * TOWERS_AT * width) / (lens * height);
    skyline = towers.map(pinned).map((box) => ({
      left: across(box.left),
      right: across(box.right),
      roof: eye[1] + ((1 - (box.top / height) * 2 - view.sy) * TOWERS_AT) / lens,
      z: eye[2] - TOWERS_AT,
    }));
  }

  /** Measures the page again: where each part is and how it is seen. */
  function measure() {
    width = booth.canvas.clientWidth;
    height = booth.canvas.clientHeight;
    const [first, ...others] = [...doc.querySelectorAll("[data-shot]")].map(stop).sort((a, b) => a.from - b.from);
    if (!first) return;
    const leaves = Math.max(first.to - height * HOLD.hero, win.innerHeight / 2 + 1);
    const bottom = doc.documentElement.scrollHeight - win.innerHeight / 2;
    stops = [{ ...first, from: 0, to: leaves }, ...others].map((s, i, all) =>
      i === all.length - 1 ? { ...s, to: Math.max(s.from + 1, bottom) } : s,
    );
    const bench = stops.find((s) => s.view.towers);
    if (bench) buildSkyline(bench.view);
  }

  /* A narrow page shows only the left part of the recording. Then the camera goes to that part of the phone's screen. */
  function cut(pin, box) {
    if (!pin.shape) return pin;
    const share = Math.min(1, box.width / box.height / pin.shape);
    return {
      ...pin,
      x: pin.x - (pin.width * (1 - share)) / 2,
      width: pin.width * share,
      down: box.height / box.width / 2,
    };
  }

  /* The view that puts a part of the phone exactly under a part of the page, wherever that is now. */
  function onPage(view, name) {
    const whole = view.pin && pins[name];
    if (!whole || !whole.el) return view;
    const box = whole.el.getBoundingClientRect();
    const pin = cut(whole, box);
    return {
      ...view,
      x: pin.x,
      y: pin.y,
      z: pin.z,
      dist: (pin.width * lens * height) / (2 * box.width),
      sx: ((box.left + box.width / 2) / width) * 2 - 1,
      sy: clamp(1 - ((box.top + box.width * pin.down) / height) * 2, -2.4, 2.4),
    };
  }

  /** The view at a scroll position. `inSteps` jumps from one to the next instead of travelling. */
  function at(y, inSteps) {
    const middle = y + win.innerHeight / 2;
    const i = Math.max(
      0,
      stops.findLastIndex((s) => s.from <= middle),
    );
    const here = stops[i];
    const next = stops[i + 1];
    if (!next || middle <= here.to) {
      const read = clamp((middle - here.from) / (here.to - here.from));
      const now = blend(here.view, here.until, inSteps ? 1 : smooth(0, 1, read));
      return { view: onPage(now, here.name), near: here, middle };
    }
    const along = clamp((middle - here.to) / (next.from - here.to));
    const t = inSteps ? Math.round(along) : ease(along);
    const [a, b] = [onPage(here.until, here.name), onPage(next.view, next.name)];
    const view = here.via ? blend(blend(a, here.via, t), blend(here.via, b, t), t) : blend(a, b, t); // `via` bends the way
    return { view, near: t < 0.5 ? here : next, middle };
  }

  /** The walls close enough to be written on, and how far the writing has come. */
  function writing(middle, isStill) {
    return stops.flatMap((s) => {
      const wall = wallNames.indexOf(s.name);
      if (wall < 0 || Math.abs(middle - (s.from + s.to) / 2) > height * WRITING.seen) return [];
      const done = isStill ? 1 : clamp((middle - s.from + height * WRITING.ahead) / (height * WRITING.lasts));
      return [{ wall, done }];
    });
  }

  win.boothShots = {
    measure,
    at,
    writing,
    keys,
    skyline: () => skyline,
    size: () => ({ width, height }),
    isReady: () => stops.length > 0,
  };
})();

"use strict";

// Koi pond: looking straight down into a dark garden pond with koi, lily pads and petals.
// Technique: each koi is a head that steers (wander, flocking, walls, curiosity about the
// cursor) and a chain of spine joints that follows it, so the body bends through every turn. A
// travelling wave down the spine makes it swim; kicks followed by glides vary the speed. The
// body, fins and per-fish colour patches are drawn as Canvas 2D paths, with a shadow on the
// floor below. Caustics are two drifting layers of one small generated tile.

(() => {
  const { register, kit } = globalThis.RecodeScenes;

  const FISH_COUNT = 12;
  const SPINE = 11; // joints per fish
  const WIDTHS = [0.7, 0.94, 1, 0.97, 0.88, 0.75, 0.6, 0.45, 0.32, 0.21, 0.12]; // half-width profile, head to tail
  const BODY_HALF_WIDTH = 0.125; // of the fish length
  const CRUISE = 0.045; // screen heights per second
  const NEIGHBOUR = 0.26;
  const WAVE_STEP = 0.55; // phase lag between joints
  const TURN_RADIUS = 0.5; // tightest turning circle, in body lengths
  const WHITE = [0.93, 0.9, 0.84];
  const RED = [0.85, 0.24, 0.09];
  const INK = [0.07, 0.07, 0.08];
  const GOLD = [0.88, 0.6, 0.17];
  // Each variety: base colour, then groups of marks [colour, count, size as a fraction of length].
  const VARIETIES = {
    kohaku: { base: WHITE, marks: [[RED, 4, 0.085]] },
    sanke: { base: WHITE, marks: [[RED, 3, 0.075], [INK, 4, 0.03]] },
    ogon: { base: GOLD, marks: [[[1, 0.8, 0.42], 2, 0.05]] },
    karasu: { base: INK, marks: [[[0.8, 0.4, 0.1], 1, 0.045]] },
    showa: { base: INK, marks: [[RED, 3, 0.08], [WHITE, 3, 0.045]] },
  };
  const CAST = ["kohaku", "sanke", "ogon", "kohaku", "karasu", "sanke", "kohaku", "ogon", "showa", "kohaku", "sanke", "ogon", "kohaku"];

  const clamp01 = (value) => Math.min(1, Math.max(0, value));
  const mix = (a, b, t) => [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t];
  const css = (c, alpha = 1) => `rgba(${Math.round(clamp01(c[0]) * 255)},${Math.round(clamp01(c[1]) * 255)},${Math.round(clamp01(c[2]) * 255)},${alpha})`;
  const wrapAngle = (angle) => Math.atan2(Math.sin(angle), Math.cos(angle));

  function makeRandom(seed) {
    let state = seed >>> 0;
    return () => {
      state = (state * 1664525 + 1013904223) >>> 0;
      return state / 4294967296;
    };
  }

  function makeFish(random, index) {
    const variety = VARIETIES[CAST[index % CAST.length]];
    const length = 0.17 + random() * 0.1;
    const dir = random() * Math.PI * 2;
    const x = 0.15 + random() * 1.5;
    const y = 0.1 + random() * 0.8;
    const marks = [];
    for (const [color, count, size] of variety.marks) {
      for (let k = 0; k < count; k++) marks.push({ color, joint: 0.5 + random() * 7.5, side: (random() - 0.5) * 1.5, radius: size * (0.7 + random() * 0.7) });
    }
    return {
      x, y, dir, turn: 0, speed: CRUISE, thrust: 0, phase: random() * 6, startle: 0, interest: 1,
      length, depth: random(), cruise: CRUISE * (0.7 + random() * 0.6), wander: random() * 100,
      base: variety.base, marks,
      sx: Float32Array.from({ length: SPINE }, (_, i) => x - Math.cos(dir) * (length / SPINE) * i),
      sy: Float32Array.from({ length: SPINE }, (_, i) => y - Math.sin(dir) * (length / SPINE) * i),
      px: new Float32Array(SPINE), py: new Float32Array(SPINE), nx: new Float32Array(SPINE), ny: new Float32Array(SPINE),
    };
  }

  /** A closed smooth path through `points` ([x, y] pairs). */
  function smoothPath(points) {
    const path = new Path2D();
    const count = points.length;
    const last = points[count - 1];
    path.moveTo((last[0] + points[0][0]) / 2, (last[1] + points[0][1]) / 2);
    for (let i = 0; i < count; i++) {
      const next = points[(i + 1) % count];
      path.quadraticCurveTo(points[i][0], points[i][1], (points[i][0] + next[0]) / 2, (points[i][1] + next[1]) / 2);
    }
    path.closePath();
    return path;
  }

  /** A small tile of thin bright lines; two drifting copies of it read as caustics. */
  function makeCaustics(color) {
    const size = 192;
    const tile = document.createElement("canvas");
    tile.width = tile.height = size;
    const tileCtx = tile.getContext("2d");
    const image = tileCtx.createImageData(size, size);
    const turn = Math.PI * 2;
    for (let y = 0; y < size; y++) for (let x = 0; x < size; x++) {
      const u = x / size, v = y / size;
      const wave = Math.sin(turn * (3 * u + 0.22 * Math.sin(turn * 2 * v))) + Math.sin(turn * (2 * v + 0.3 * Math.sin(turn * 3 * u))) + Math.sin(turn * (2 * u - 3 * v + 0.2 * Math.sin(turn * (u + v))));
      const i = (y * size + x) * 4;
      image.data[i] = color[0] * 255; image.data[i + 1] = color[1] * 255; image.data[i + 2] = color[2] * 255;
      image.data[i + 3] = 255 * Math.pow(Math.max(0, 1 - Math.abs(wave) / 1.9), 3.2);
    }
    tileCtx.putImageData(image, 0, 0);
    return tile;
  }

  register({
    id: "koi",
    name: "Koi pond",
    note: "Koi gliding under lily pads",
    family: "living",
    scale: 0.55,
    warmup: 24,
    create: kit.canvas2d((ctx) => {
      const random = makeRandom(90210);
      const fish = Array.from({ length: FISH_COUNT }, (_, index) => makeFish(random, index)).sort((a, b) => a.depth - b.depth);
      // Lily pads sit in three loose groups near the corners, away from the text column.
      const pads = [[0.07, 0.1], [0.2, 0.05], [0.13, 0.27], [0.03, 0.42], [0.93, 0.9], [0.82, 0.97], [0.97, 0.7], [0.9, 0.08], [0.3, 0.97]].map(([u, v], index) => ({
        u, v, radius: 0.06 + random() * 0.055, spin: random() * 6, bob: random() * 6, flower: index === 2 || index === 4,
      }));
      const petals = Array.from({ length: 8 }, () => ({ u: random(), v: random(), spin: random() * 6, size: 0.008 + random() * 0.006, drift: 0.5 + random() }));
      const ripples = [];
      let floor = null, floorKey = "", caustics = null, veil = null, padSprites = [], lastPulse = 0, rippleClock = 2;

      function palette(colors) {
        const isLight = 0.2126 * colors.bg[0] + 0.7152 * colors.bg[1] + 0.0722 * colors.bg[2] > 0.5;
        const water = isLight ? mix(mix(colors.bg, colors.a, 0.16), [0.55, 0.66, 0.62], 0.35) : mix(colors.bg, colors.a, 0.05).map((v, i) => v * 0.8 + [0.004, 0.03, 0.034][i]);
        const leaf = mix(mix(colors.a, [0.16, 0.42, 0.2], 0.55), colors.bg, isLight ? 0.1 : 0.2).map((v) => v * (isLight ? 0.8 : 0.5));
        return { isLight, water, leaf, bloom: mix(colors.b, [1, 0.9, 0.92], 0.6), glint: mix(colors.a, [0.8, 0.95, 1], 0.6) };
      }

      function buildFloor(width, height, tones) {
        const canvas = document.createElement("canvas");
        canvas.width = Math.max(2, width >> 1);
        canvas.height = Math.max(2, height >> 1);
        const c = canvas.getContext("2d");
        const w = canvas.width, h = canvas.height;
        c.fillStyle = css(tones.water);
        c.fillRect(0, 0, w, h);
        const stones = makeRandom(4242);
        for (let i = 0; i < 420; i++) { // pebbles and silt on the pond floor, low contrast
          const lift = stones() - 0.45;
          c.fillStyle = lift > 0 ? css(mix(tones.water, [1, 1, 1], 0.5), 0.05 + 0.07 * lift) : css([0, 0, 0], -0.5 * lift * (tones.isLight ? 0.3 : 1));
          c.beginPath();
          c.ellipse(stones() * w, stones() * h, (0.008 + stones() * 0.03) * h, (0.006 + stones() * 0.018) * h, stones() * 3, 0, 7);
          c.fill();
        }
        const shade = c.createRadialGradient(w * 0.5, h * 0.48, h * 0.2, w * 0.5, h * 0.5, w * 0.62);
        shade.addColorStop(0, "rgba(0,0,0,0)");
        shade.addColorStop(1, `rgba(0,0,0,${tones.isLight ? 0.22 : 0.6})`);
        c.fillStyle = shade;
        c.fillRect(0, 0, w, h);
        const sky = c.createLinearGradient(0, 0, w * 0.7, h); // a band of sky on the surface
        sky.addColorStop(0.15, css(tones.glint, 0));
        sky.addColorStop(0.42, css(tones.glint, tones.isLight ? 0.2 : 0.055));
        sky.addColorStop(0.7, css(tones.glint, 0));
        c.fillStyle = sky;
        c.fillRect(0, 0, w, h);
        return canvas;
      }

      function steer(frame, aspect) {
        const dt = Math.min(0.05, frame.dt || 1 / 30);
        const cursorX = frame.pointer.x * aspect, cursorY = 1 - frame.pointer.y;
        const scatter = frame.pulse > lastPulse + 0.3;
        lastPulse = frame.pulse;
        for (const f of fish) {
          let ax = Math.cos(f.dir), ay = Math.sin(f.dir);
          f.wander += dt * 0.35;
          const drift = Math.sin(f.wander * 1.3) + 0.6 * Math.sin(f.wander * 3.1 + f.length * 40);
          ax += -Math.sin(f.dir) * drift * 0.35; ay += Math.cos(f.dir) * drift * 0.35;
          for (const other of fish) { // keep apart, loosely travel together
            if (other === f) continue;
            const dx = other.x - f.x, dy = other.y - f.y, distance = Math.hypot(dx, dy);
            if (distance > NEIGHBOUR || distance < 1e-4) continue;
            const near = 1 - distance / NEIGHBOUR;
            ax += (-dx / distance) * near * near * 3 + Math.cos(other.dir) * near * 0.25 + dx * 0.4;
            ay += (-dy / distance) * near * near * 3 + Math.sin(other.dir) * near * 0.25 + dy * 0.4;
          }
          const margin = 0.12; // turn back before the bank, gently
          ax += Math.max(0, margin - f.x) * 9 - Math.max(0, f.x - (aspect - margin)) * 9;
          ay += Math.max(0, margin - f.y) * 9 - Math.max(0, f.y - (1 - margin)) * 9;
          // Curiosity: a moving cursor might be food. Interest wears off once they have had a look.
          const cx = cursorX - f.x, cy = cursorY - f.y, cd = Math.hypot(cx, cy) + 1e-4;
          const lure = frame.pointer.active * f.interest * clamp01(1.4 - cd * 1.6) * clamp01((cd - 0.06) * 9); // they circle it, not pile on it
          ax += (cx / cd) * lure * 1.8; ay += (cy / cd) * lure * 1.8;
          if (frame.pointer.active > 0.2 && cd < 0.14) f.interest = Math.max(0, f.interest - dt * 0.4);
          if (frame.pointer.active < 0.05) f.interest = Math.min(1, f.interest + dt * 0.12);
          if (scatter) {
            const away = Math.atan2(f.y - (frame.pointer.active > 0.1 ? cursorY : 0.5), f.x - (frame.pointer.active > 0.1 ? cursorX : aspect / 2));
            f.dir = away + (random() - 0.5) * 1.2;
            f.speed = 0.15 + random() * 0.13; f.thrust = 1; f.startle = 1;
            if (f.depth > 0.75) ripples.push({ x: f.x, y: f.y, age: 0, life: 2.6, size: 0.13 });
            continue;
          }
          const want = wrapAngle(Math.atan2(ay, ax) - f.dir);
          const agility = f.speed / (TURN_RADIUS * f.length) + 3 * f.startle; // a fish turns with its body: no tighter than its own length allows
          f.turn += (Math.max(-agility, Math.min(agility, want * 2.2)) - f.turn) * Math.min(1, dt * 3);
          // Kick, then glide; a sharp turn needs a kick too. Busier agent, livelier pond.
          if (random() < dt * (0.22 + 0.7 * frame.activity + lure) || (Math.abs(want) > 1.2 && f.thrust < 0.15)) { f.speed += f.cruise * (0.8 + random() * 1.4); f.thrust = 1; }
          const rest = f.cruise * (0.45 + 0.9 * frame.activity) * (1 - 0.5 * lure * clamp01(1 - cd * 5));
          f.speed += (rest - f.speed) * dt * 0.7;
          f.thrust = Math.max(0, f.thrust - dt * 0.9);
          f.startle = Math.max(0, f.startle - dt * 0.8);
        }
        for (const f of fish) {
          f.dir += f.turn * dt;
          f.x += Math.cos(f.dir) * f.speed * dt; f.y += Math.sin(f.dir) * f.speed * dt;
          f.phase += dt * (2.2 + 95 * f.speed + 5 * f.thrust);
          const link = f.length / SPINE;
          f.sx[0] = f.x; f.sy[0] = f.y;
          for (let i = 1; i < SPINE; i++) { // each joint is pulled along by the one in front
            const dx = f.sx[i] - f.sx[i - 1], dy = f.sy[i] - f.sy[i - 1], d = Math.hypot(dx, dy) || 1;
            f.sx[i] = f.sx[i - 1] + (dx / d) * link; f.sy[i] = f.sy[i - 1] + (dy / d) * link;
          }
        }
        rippleClock -= dt * (0.6 + 2 * frame.activity);
        if (rippleClock < 0) { rippleClock = 1.5 + random() * 3; ripples.push({ x: random() * aspect, y: random(), age: 0, life: 4 + random() * 3, size: 0.05 + random() * 0.09 }); }
        if (frame.pointer.active > 0.9 && Math.hypot(frame.pointer.vx, frame.pointer.vy) > 0.5 && random() < dt * 3) ripples.push({ x: cursorX, y: cursorY, age: 0, life: 2.5, size: 0.07 });
        for (const ripple of ripples) ripple.age += dt;
        while (ripples.length && (ripples[0].age > ripples[0].life || ripples.length > 24)) ripples.shift();
      }

      /** Displace the spine by the swimming wave and return the body outline in pixels. */
      function pose(f, H) {
        const size = 0.78 + 0.3 * f.depth;
        const amplitude = f.length * (0.035 + 0.05 * f.thrust + 0.5 * Math.min(0.08, f.speed));
        for (let i = 0; i < SPINE; i++) {
          const a = Math.max(0, i - 1), b = Math.min(SPINE - 1, i + 1);
          const tx = f.sx[a] - f.sx[b], ty = f.sy[a] - f.sy[b], d = Math.hypot(tx, ty) || 1;
          const t = i / (SPINE - 1);
          const wave = Math.sin(f.phase - i * WAVE_STEP) * amplitude * (0.12 + Math.pow(t, 1.5));
          f.nx[i] = -ty / d; f.ny[i] = tx / d;
          f.px[i] = (f.x + (f.sx[i] - f.x) * size + f.nx[i] * wave) * H;
          f.py[i] = (f.y + (f.sy[i] - f.y) * size + f.ny[i] * wave) * H;
        }
        const half = f.length * size * BODY_HALF_WIDTH * H;
        const outline = [[f.px[0] + f.ny[0] * half * 0.75, f.py[0] - f.nx[0] * half * 0.75]]; // snout
        for (let i = 0; i < SPINE; i++) outline.push([f.px[i] + f.nx[i] * half * WIDTHS[i], f.py[i] + f.ny[i] * half * WIDTHS[i]]);
        for (let i = SPINE - 1; i >= 0; i--) outline.push([f.px[i] - f.nx[i] * half * WIDTHS[i], f.py[i] - f.ny[i] * half * WIDTHS[i]]);
        f.half = half; f.size = size;
        f.path = smoothPath(outline);
      }

      function fins(f, H, tones, fill) {
        const L = f.length * f.size * H, tail = SPINE - 1;
        const along = Math.atan2(-f.nx[tail], f.ny[tail]) + Math.PI + Math.sin(f.phase - SPINE * WAVE_STEP) * 0.55; // pointing backwards
        ctx.fillStyle = fill;
        const at = (angle, reach) => [f.px[tail] + Math.cos(along + angle) * L * reach, f.py[tail] + Math.sin(along + angle) * L * reach];
        ctx.beginPath(); // a soft forked tail that trails behind the last joint
        ctx.moveTo(f.px[tail - 1], f.py[tail - 1]);
        ctx.quadraticCurveTo(...at(-0.75, 0.12), ...at(-0.5, 0.3));
        ctx.quadraticCurveTo(...at(-0.12, 0.22), ...at(0, 0.14));
        ctx.quadraticCurveTo(...at(0.12, 0.22), ...at(0.5, 0.3));
        ctx.quadraticCurveTo(...at(0.75, 0.12), f.px[tail - 1], f.py[tail - 1]);
        ctx.fill();
        const heading = Math.atan2(-f.nx[2], f.ny[2]) + Math.PI;
        for (const side of [1, -1]) { // pectoral fins, sculling
          const spread = heading - side * (0.85 + 0.3 * Math.sin(f.phase * 0.5 + side) + Math.max(0, f.turn * side) * 0.4); // the inside fin opens in a turn
          const rootX = f.px[2] + f.nx[2] * side * f.half * 0.8, rootY = f.py[2] + f.ny[2] * side * f.half * 0.8;
          ctx.beginPath();
          ctx.ellipse(rootX + Math.cos(spread) * L * 0.08, rootY + Math.sin(spread) * L * 0.08, L * 0.1, L * 0.042, spread, 0, 7);
          ctx.fill();
        }
      }

      function drawFish(f, H, tones) {
        const sink = (1 - f.depth) * 0.4; // deeper fish take on the colour of the water
        const tint = (color) => mix(color, tones.water, sink);
        const L = f.length * f.size * H;
        fins(f, H, tones, css(tint(mix(f.base, WHITE, 0.5)), 0.6));
        ctx.fillStyle = css(tint(f.base));
        ctx.fill(f.path);
        for (const mark of f.marks) {
          const i = Math.floor(mark.joint), t = mark.joint - i;
          const bodyW = f.half * (WIDTHS[i] + (WIDTHS[i + 1] - WIDTHS[i]) * t);
          const lat = Math.max(-0.5, Math.min(0.5, mark.side * 0.52)) * bodyW;
          const x = f.px[i] + (f.px[i + 1] - f.px[i]) * t + f.nx[i] * lat;
          const y = f.py[i] + (f.py[i + 1] - f.py[i]) * t + f.ny[i] * lat;
          const ry = Math.min(mark.radius * L, bodyW * 0.74), rx = Math.min(mark.radius * L * 1.45, bodyW * 1.15);
          if (ry < 0.6) continue;
          ctx.fillStyle = css(tint(mark.color)); ctx.beginPath(); ctx.ellipse(x, y, rx, ry, Math.atan2(f.ny[i], f.nx[i]) + 1.57, 0, 7); ctx.fill();
        }
        ctx.lineCap = "round"; ctx.lineWidth = f.half * 0.46; ctx.strokeStyle = "rgba(255,255,255,0.13)";
        ctx.beginPath(); ctx.moveTo(f.px[0], f.py[0]);
        for (let i = 1; i < SPINE - 2; i++) ctx.lineTo(f.px[i], f.py[i]);
        ctx.stroke();
        ctx.fillStyle = "rgba(0,0,0,0.75)"; // eyes
        for (const side of [1, -1]) { ctx.beginPath(); ctx.arc(f.px[0] + f.nx[0] * side * f.half * 0.5, f.py[0] + f.ny[0] * side * f.half * 0.5, Math.max(0.8, f.half * 0.13), 0, 7); ctx.fill(); }
      }

      function bakePadSprites(H, tones) {
        return pads.map((pad) => {
          const r = Math.max(4, pad.radius * H), side = Math.ceil(r * 2.5), cx = side * 0.5, cy = side * 0.5;
          const shadow = document.createElement("canvas"), lit = document.createElement("canvas");
          shadow.width = shadow.height = lit.width = lit.height = side;
          const sc = shadow.getContext("2d"), lc = lit.getContext("2d");
          sc.fillStyle = `rgba(0,0,0,${tones.isLight ? 0.16 : 0.34})`;
          sc.beginPath(); sc.moveTo(cx, cy); sc.arc(cx, cy, r, 0.16, Math.PI * 2 - 0.16); sc.closePath(); sc.fill();
          lc.beginPath(); lc.moveTo(cx, cy); lc.arc(cx, cy, r, 0.16, Math.PI * 2 - 0.16); lc.closePath();
          const sheen = lc.createRadialGradient(cx - r * 0.35, cy - r * 0.4, r * 0.1, cx, cy, r);
          sheen.addColorStop(0, css(mix(tones.leaf, [1, 1, 1], 0.14))); sheen.addColorStop(1, css(mix(tones.leaf, [0, 0, 0], 0.3)));
          lc.fillStyle = sheen; lc.fill();
          lc.strokeStyle = css(mix(tones.leaf, [1, 1, 1], 0.3), 0.3); lc.lineWidth = Math.max(0.6, r * 0.018); lc.beginPath();
          for (let k = 1; k < 12; k++) { const a = 0.16 + (k / 12) * (Math.PI * 2 - 0.32); lc.moveTo(cx, cy); lc.lineTo(cx + Math.cos(a) * r * 0.93, cy + Math.sin(a) * r * 0.93); }
          lc.stroke();
          if (pad.flower) {
            for (let ring = 0; ring < 3; ring++) {
              lc.fillStyle = css(mix(tones.bloom, [1, 1, 1], ring * 0.22), 0.9);
              for (let k = 0; k < 9 - ring * 2; k++) {
                const a = ring * 0.4 + (k / (9 - ring * 2)) * Math.PI * 2, reach = r * (0.36 - ring * 0.1);
                lc.beginPath(); lc.ellipse(cx + r * 0.25 + Math.cos(a) * reach * 0.6, cy - r * 0.2 + Math.sin(a) * reach * 0.6, reach * 0.62, reach * 0.26, a, 0, 7); lc.fill();
              }
            }
          }
          return { r, half: side * 0.5, shadow, lit };
        });
      }

      function drawPad(pad, sprite, W, H, time, isShadow) {
        const x = pad.u * W + Math.sin(time * 0.11 + pad.bob) * H * 0.006 + (isShadow ? sprite.r * 0.3 : 0);
        const y = pad.v * H + Math.cos(time * 0.09 + pad.bob) * H * 0.005 + (isShadow ? sprite.r * 0.38 : 0);
        const spin = pad.spin + Math.sin(time * 0.05 + pad.bob) * 0.15;
        const c = Math.cos(spin), s = Math.sin(spin);
        ctx.setTransform(c, s, -s, c, x, y);
        ctx.drawImage(isShadow ? sprite.shadow : sprite.lit, -sprite.half, -sprite.half);
      }

      return {
        draw(frame) {
          const W = ctx.canvas.width, H = ctx.canvas.height, aspect = W / H;
          const tones = palette(frame.colors);
          const key = `${W}x${H}:${frame.colors.bg}:${frame.colors.a}`;
          if (key !== floorKey) {
            floorKey = key; floor = buildFloor(W, H, tones); caustics = ctx.createPattern(makeCaustics(tones.glint), "repeat");
            veil = document.createElement("canvas"); veil.width = Math.max(2, W >> 2); veil.height = Math.max(2, H >> 2); padSprites = bakePadSprites(H, tones);
          }
          steer(frame, aspect);
          ctx.setTransform(1, 0, 0, 1, 0, 0); ctx.globalCompositeOperation = "source-over"; ctx.globalAlpha = 1;
          ctx.drawImage(floor, 0, 0, W, H);
          const light = veil.getContext("2d"), zoom = veil.height / 260;
          light.setTransform(1, 0, 0, 1, 0, 0); light.clearRect(0, 0, veil.width, veil.height); light.fillStyle = caustics;
          for (const [scale, vx, vy, alpha] of [[3.1, 3.1, 1.7, 0.06], [2.2, -2.3, 2.6, 0.05]]) {
            const step = 192 * scale * zoom, inv = 1 / (scale * zoom);
            const ox = ((frame.time * vx * zoom) % step + step) % step, oy = ((frame.time * vy * zoom) % step + step) % step;
            light.globalAlpha = alpha * (tones.isLight ? 1.5 : 1);
            light.setTransform(scale * zoom, 0, 0, scale * zoom, ox - step, oy - step);
            light.fillRect(0, 0, (veil.width + step * 2) * inv, (veil.height + step * 2) * inv);
          }
          ctx.globalCompositeOperation = "lighter"; ctx.drawImage(veil, 0, 0, W, H); ctx.globalCompositeOperation = "source-over";
          ctx.fillStyle = `rgba(0,0,0,${tones.isLight ? 0.16 : 0.3})`;
          for (const f of fish) {
            pose(f, H);
            const drop = (0.02 + 0.035 * f.depth) * H;
            ctx.setTransform(1, 0, 0, 1, drop * 0.8, drop);
            ctx.fill(f.path);
          }
          for (let idx = 0; idx < pads.length; idx++) drawPad(pads[idx], padSprites[idx], W, H, frame.time, true);
          ctx.setTransform(1, 0, 0, 1, 0, 0);
          for (const f of fish) drawFish(f, H, tones);
          for (const petal of petals) {
            petal.u = (petal.u + (frame.dt || 0) * 0.0035 * petal.drift + 1) % 1;
            const x = petal.u * (W + 40) - 20, y = ((petal.v + 0.03 * Math.sin(frame.time * 0.07 * petal.drift + petal.spin)) % 1) * H;
            ctx.fillStyle = css(tones.bloom, 0.8);
            ctx.beginPath();
            ctx.ellipse(x, y, petal.size * H, petal.size * H * 0.55, petal.spin + frame.time * 0.04 * petal.drift, 0, 7);
            ctx.fill();
          }
          for (let idx = 0; idx < pads.length; idx++) drawPad(pads[idx], padSprites[idx], W, H, frame.time, false);
          ctx.setTransform(1, 0, 0, 1, 0, 0);
          ctx.lineWidth = Math.max(1, H * 0.0016);
          for (const ripple of ripples) { // rings on the surface
            const life = ripple.age / ripple.life;
            for (const ring of [1, 0.62]) {
              ctx.strokeStyle = css(tones.isLight ? [1, 1, 1] : tones.glint, 0.3 * (1 - life) * (1 - life) * ring);
              ctx.beginPath();
              ctx.arc(ripple.x * H, ripple.y * H, ripple.size * H * (0.15 + life) * ring, 0, 7);
              ctx.stroke();
            }
          }
        },
      };
    }),
  });
})();

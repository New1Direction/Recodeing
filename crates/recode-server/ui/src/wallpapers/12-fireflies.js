"use strict";

// Fireflies: a long-exposure photograph of a rice paddy at night that never finishes exposing.
// Technique: each firefly is a phase oscillator that nudges its neighbours when it flashes
// (pulse-coupled, as in real synchronous fireflies). Waves of agreement form, break and form
// again. The busier the agent, the stronger the coupling, so heavy work pulls the whole field
// into one slow heartbeat. Flight paths are kept on a slowly fading layer, which gives the
// dashed light-trails of firefly photography. The cursor is a breeze the fireflies ride away on.

(() => {
  const { register, kit } = globalThis.RecodeScenes;

  const COUNT = 130;
  const NEIGHBOUR_RADIUS = 0.17;
  const HORIZON = 0.58; // fraction of the height where the far bank meets the water
  const TRAIL_SAMPLES = 34; // how many past positions each firefly's streak is drawn from
  const FLASH_DECAY = 1.5;
  const CRUISE_HEIGHT = 0.32; // fraction of the height fireflies tend back toward
  const CRUISE_RANGE = 0.26; // how far from that height they roam freely
  const RESTING_GLOW = 0.16; // light a firefly gives off between flashes

  function css(rgb, alpha) {
    const [r, g, b] = rgb.map((value) => Math.round(Math.min(1, Math.max(0, value)) * 255));
    return `rgba(${r},${g},${b},${alpha})`;
  }
  const mix = (a, b, t) => a.map((value, index) => value + (b[index] - value) * t);

  function makeRandom(seed) {
    let state = Math.floor(seed * 1e6) % 4294967296 || 12345;
    return () => {
      state = (state * 1664525 + 1013904223) % 4294967296;
      return state / 4294967296;
    };
  }

  function makeFlies(random) {
    return Array.from({ length: COUNT }, () => {
      const depth = 0.35 + random() * 0.65; // nearer fireflies are larger and lower
      return {
        x: random(),
        y: HORIZON - 0.04 - random() * 0.42 * depth + (1 - depth) * 0.05,
        px: 0,
        py: 0,
        vx: 0,
        vy: 0,
        phase: random(),
        rate: 0.15 + random() * 0.05, // flashes per second, each a little different
        heading: random() * Math.PI * 2,
        depth,
        glow: 0,
        path: [],
      };
    });
  }

  /** The unchanging part of the picture: sky, mist, hills, water. Redrawn only when needed. */
  function paintScenery(target, width, height, colors, random) {
    const ctx = target.getContext("2d");
    const horizon = height * HORIZON;
    const night = mix(colors.bg, [0.02, 0.04, 0.09], 0.35);
    const dusk = mix(colors.bg, colors.b, 0.22);
    const sky = ctx.createLinearGradient(0, 0, 0, horizon);
    sky.addColorStop(0, css(mix(night, [0, 0, 0], 0.45), 1));
    sky.addColorStop(0.7, css(night, 1));
    sky.addColorStop(1, css(mix(night, dusk, 0.75), 1));
    ctx.fillStyle = sky;
    ctx.fillRect(0, 0, width, horizon);

    // A low moon behind thin cloud, off to one side.
    const moonX = width * 0.76;
    const moonY = horizon * 0.42;
    const halo = ctx.createRadialGradient(moonX, moonY, 0, moonX, moonY, height * 0.42);
    halo.addColorStop(0, css(mix(dusk, [1, 1, 1], 0.5), 0.5));
    halo.addColorStop(0.1, css(mix(dusk, [1, 1, 1], 0.3), 0.26));
    halo.addColorStop(1, css(dusk, 0));
    ctx.fillStyle = halo;
    ctx.fillRect(0, 0, width, horizon);
    ctx.fillStyle = css(mix(dusk, [1, 1, 0.95], 0.75), 0.5);
    ctx.beginPath();
    ctx.arc(moonX, moonY, height * 0.012, 0, Math.PI * 2);
    ctx.fill();

    // Three ranges of hills, each lighter and softer with distance, built from summed sines.
    for (let range = 0; range < 3; range++) {
      const far = 1 - range / 2;
      const base = horizon - height * (0.01 + 0.02 * far);
      const tone = mix(mix(night, [0, 0, 0], 0.3 + 0.35 * (1 - far)), dusk, 0.45 * far);
      const offsets = [random() * 9, random() * 9, random() * 9];
      ctx.fillStyle = css(tone, 1);
      ctx.beginPath();
      ctx.moveTo(0, horizon);
      for (let x = 0; x <= width; x += 4) {
        const u = x / width;
        const ridge =
          Math.sin(u * 3.1 + offsets[0]) * 0.5 + Math.sin(u * 7.3 + offsets[1]) * 0.28 + Math.sin(u * 17.0 + offsets[2]) * 0.1;
        ctx.lineTo(x, base - (0.5 + 0.5 * ridge) * height * (0.05 + 0.09 * far));
      }
      ctx.lineTo(width, horizon);
      ctx.closePath();
      ctx.fill();
    }

    // Still water: the sky upside-down and darker, with a band of mist sitting on it.
    const water = ctx.createLinearGradient(0, horizon, 0, height);
    water.addColorStop(0, css(mix(night, dusk, 0.5), 1));
    water.addColorStop(0.35, css(mix(night, [0, 0, 0], 0.35), 1));
    water.addColorStop(1, css(mix(night, [0, 0, 0], 0.7), 1));
    ctx.fillStyle = water;
    ctx.fillRect(0, horizon, width, height - horizon);
    const mist = ctx.createLinearGradient(0, horizon - height * 0.07, 0, horizon + height * 0.06);
    mist.addColorStop(0, css(dusk, 0));
    mist.addColorStop(0.55, css(mix(dusk, [1, 1, 1], 0.3), 0.34));
    mist.addColorStop(1, css(dusk, 0));
    ctx.fillStyle = mist;
    ctx.fillRect(0, horizon - height * 0.07, width, height * 0.13);
    // Moonlight laid on the water in broken horizontal strokes.
    for (let stroke = 0; stroke < 46; stroke++) {
      const depth = random();
      const y = horizon + depth * depth * (height - horizon) * 0.75 + 2;
      const half = width * (0.012 + 0.05 * depth) * (0.4 + random());
      ctx.fillStyle = css(mix(dusk, [1, 1, 1], 0.45), 0.05 + 0.07 * (1 - depth));
      ctx.fillRect(moonX + (random() - 0.5) * width * 0.16 * (0.3 + depth) - half, y, half * 2, Math.max(1, height * 0.0016));
    }
  }

  /** Rice plants in the foreground, as dark blades. Their sway is drawn every frame. */
  function makeReeds(random) {
    return Array.from({ length: 150 }, () => {
      const near = random();
      return { x: random(), near, height: 0.05 + 0.16 * near * (0.6 + 0.4 * random()), lean: (random() - 0.5) * 0.7, width: 0.5 + near * 1.6 };
    }).sort((first, second) => first.near - second.near);
  }

  register({
    id: "fireflies",
    name: "Fireflies",
    note: "A paddy field falling into step",
    family: "living",
    scale: 0.55,
    warmup: 24,
    create: kit.canvas2d((ctx) => {
      const scenery = document.createElement("canvas"), trails = document.createElement("canvas"), glowSprite = document.createElement("canvas");
      let sceneryKey = "", random = makeRandom(0.5), flies = [], reeds = [];

      function prepare(frame) {
        const { width, height } = ctx.canvas;
        if (!flies.length) { random = makeRandom(frame.seed); flies = makeFlies(random); reeds = makeReeds(random); }
        const key = `${width}x${height}:${frame.colors.bg.join()}:${frame.colors.b.join()}:${frame.colors.a.join()}`;
        if (key === sceneryKey) return;
        sceneryKey = key;
        scenery.width = trails.width = width; scenery.height = trails.height = height;
        glowSprite.width = glowSprite.height = 64;
        const gc = glowSprite.getContext("2d"), warm = mix([0.82, 1.0, 0.36], frame.colors.a, 0.3);
        const grad = gc.createRadialGradient(32, 32, 0, 32, 32, 32);
        grad.addColorStop(0, css(mix(warm, [1, 1, 0.9], 0.5), 0.55));
        grad.addColorStop(0.3, css(warm, 0.2));
        grad.addColorStop(1, css(warm, 0));
        gc.fillStyle = grad; gc.fillRect(0, 0, 64, 64);
        paintScenery(scenery, width, height, frame.colors, makeRandom(frame.seed + 0.37));
      }

      function step(frame) {
        const dt = Math.min(0.05, frame.dt || 1 / 30);
        const coupling = 0.01 + 0.085 * frame.activity; // how hard a neighbour's flash pulls
        const pointerY = 1 - frame.pointer.y;
        const fired = [];
        for (const fly of flies) {
          fly.px = fly.x;
          fly.py = fly.y;
          fly.phase += fly.rate * dt;
          if (fly.phase >= 1) {
            fly.phase -= 1;
            fly.glow = 1;
            fired.push(fly);
          }
          fly.glow = Math.max(0, fly.glow - dt * FLASH_DECAY);
          // Wandering flight in slow curves, plus a breeze blowing away from the cursor.
          fly.heading += (random() - 0.5) * 1.6 * dt + Math.sin(frame.time * 0.3 + fly.depth * 20) * 0.4 * dt;
          const dx = fly.x - frame.pointer.x;
          const dy = fly.y - pointerY;
          const away = Math.hypot(dx, dy) + 0.01;
          const push = frame.pointer.active * Math.max(0, 0.18 - away) * 1.2;
          const speed = 0.05 + 0.035 * fly.depth;
          fly.vx += (Math.cos(fly.heading) * speed + (dx / away) * push - fly.vx) * dt * 1.8;
          // A gentle pull back toward the middle of the air keeps anyone from skating along an edge.
          // Cubic, so it is negligible in open air and only matters close to the top or the water.
          const offCentre = (CRUISE_HEIGHT - fly.y) / CRUISE_RANGE;
          const drift = offCentre * offCentre * offCentre * 0.045;
          fly.vy += (Math.sin(fly.heading) * speed * 0.55 + drift + (dy / away) * push - fly.vy) * dt * 1.8;
          fly.x += fly.vx * dt;
          fly.y += fly.vy * dt;
          if (fly.x < -0.02) fly.x = fly.px = 1.02;
          if (fly.x > 1.02) fly.x = fly.px = -0.02;
          fly.path.push({ x: fly.x, y: fly.y, glow: fly.glow });
          if (fly.path.length > TRAIL_SAMPLES) fly.path.shift();
          const ceiling = 0.06;
          const floor = HORIZON - 0.015;
          if (fly.y < ceiling || fly.y > floor) {
            fly.heading = -fly.heading;
            fly.y = Math.min(floor, Math.max(ceiling, fly.y));
          }
        }
        // A flash advances every nearby firefly's clock a little: this is what makes them agree.
        for (const source of fired) {
          for (const fly of flies) {
            if (fly === source || fly.phase < 0.3) continue;
            const distance = Math.hypot(fly.x - source.x, fly.y - source.y);
            if (distance < NEIGHBOUR_RADIUS) fly.phase = Math.min(1, fly.phase + coupling * (1 - distance / NEIGHBOUR_RADIUS));
          }
        }
      }

      function exposeTrails(width, height, colors, pulse) {
        const layer = trails.getContext("2d");
        layer.globalCompositeOperation = "source-over";
        layer.clearRect(0, 0, width, height);
        layer.globalCompositeOperation = "lighter";
        layer.lineCap = "round";
        const warm = mix([0.82, 1.0, 0.36], colors.a, 0.3), alphas = [0.045, 0.14, 0.38, 0.82], buckets = [[], [], [], []];
        for (const fly of flies) {
          const path = fly.path;
          for (let index = 1; index < path.length; index++) {
            const from = path[index - 1], to = path[index];
            if (Math.abs(to.x - from.x) > 0.5) continue;
            const age = index / path.length, light = (RESTING_GLOW + to.glow * to.glow + 0.25 * pulse) * age * age;
            if (light < 0.012) continue;
            buckets[light < 0.08 ? 0 : light < 0.24 ? 1 : light < 0.55 ? 2 : 3].push(from.x * width, from.y * height, to.x * width, to.y * height);
          }
        }
        layer.lineWidth = Math.max(1.2, height * 0.0036);
        for (let b = 0; b < 4; b++) {
          const segs = buckets[b];
          if (!segs.length) continue;
          layer.strokeStyle = css(warm, alphas[b]); layer.beginPath();
          for (let k = 0; k < segs.length; k += 4) { layer.moveTo(segs[k], segs[k + 1]); layer.lineTo(segs[k + 2], segs[k + 3]); }
          layer.stroke();
        }
      }

      function drawGlows(width, height, _colors, pulse) {
        ctx.globalCompositeOperation = "lighter";
        for (const fly of flies) {
          const light = fly.glow * fly.glow + 0.2 * pulse;
          if (light < 0.03) continue;
          const x = fly.x * width, y = fly.y * height, radius = (0.02 + 0.045 * light) * height * fly.depth;
          ctx.globalAlpha = Math.min(1, light);
          ctx.drawImage(glowSprite, x - radius, y - radius, radius * 2, radius * 2);
        }
        ctx.globalAlpha = 1;
        ctx.globalCompositeOperation = "source-over";
      }

      function drawReflection(width, height) {
        // The trail layer, flipped about the waterline and squashed, as a smeared reflection.
        const horizon = height * HORIZON;
        ctx.save();
        ctx.globalCompositeOperation = "lighter";
        ctx.globalAlpha = 0.34;
        ctx.translate(0, horizon);
        ctx.scale(1, -0.72);
        ctx.drawImage(trails, 0, 0, width, horizon, 0, -horizon, width, horizon);
        ctx.restore();
      }

      function drawReeds(width, height, colors, time, breeze) {
        ctx.lineCap = "round";
        const groups = [[], [], []];
        for (const reed of reeds) groups[reed.near < 0.34 ? 0 : reed.near < 0.67 ? 1 : 2].push(reed);
        for (let g = 0; g < 3; g++) {
          if (!groups[g].length) continue;
          const midNear = g * 0.4 + 0.15;
          ctx.strokeStyle = css(mix(mix(colors.bg, [0, 0, 0], 0.45), colors.a, 0.07 + 0.1 * midNear), 1);
          ctx.lineWidth = Math.max(1, (1.1 + g * 0.4) * height * 0.0022);
          ctx.beginPath();
          for (const reed of groups[g]) {
            const baseX = reed.x * width, top = height - reed.height * height;
            const sway = (Math.sin(time * 0.45 + reed.x * 21) * 0.006 + breeze * 0.02) * width * (0.4 + reed.near);
            ctx.moveTo(baseX, height + 2);
            ctx.quadraticCurveTo(baseX + reed.lean * 14, height - reed.height * height * 0.55, baseX + reed.lean * 46 + sway, top);
          }
          ctx.stroke();
        }
      }

      return {
        draw(frame) {
          prepare(frame);
          const { width, height } = ctx.canvas;
          step(frame);
          exposeTrails(width, height, frame.colors, frame.pulse);
          ctx.globalCompositeOperation = "source-over";
          ctx.drawImage(scenery, 0, 0);
          drawReflection(width, height);
          ctx.globalCompositeOperation = "lighter";
          ctx.drawImage(trails, 0, 0);
          drawGlows(width, height, frame.colors, frame.pulse);
          drawReeds(width, height, frame.colors, frame.time, frame.pointer.vx * frame.pointer.active * 0.5);
        },
      };
    }),
  });
})();

/* Tools for modelling Recodeing-chan: smooth lines, grids of points, tubes, locks of hair, stitches.
   Every place is written in the pixels of her model sheet: x and y as seen from the front, z from the side. */
window.boothChanShapes = (() => {
  "use strict";
  const TALL = 1198; // pixels from the soles of her boots to the top of her curl
  const MIDDLE = { x: 420, y: 1216, z: 385 };

  const clamp = (v, low = 0, high = 1) => Math.min(high, Math.max(low, v));
  const mix = (a, b, t) => a + (b - a) * t;
  const mixed = (a, b, t) => a.map((v, i) => mix(v, b[i], t));
  const smooth = (a, b, v) => {
    const t = clamp((v - a) / (b - a));
    return t * t * (3 - 2 * t);
  };
  const add = (a, b, k = 1) => [a[0] + b[0] * k, a[1] + b[1] * k, a[2] + b[2] * k];
  const sub = (a, b) => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
  const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
  const cross = (a, b) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
  const unit = (a) => {
    const l = Math.hypot(a[0], a[1], a[2]) || 1;
    return [a[0] / l, a[1] / l, a[2] / l];
  };
  const mirrored = (p) => [2 * MIDDLE.x - p[0], ...p.slice(1)];

  function between(a, b, c, d, t) {
    return b.map((v, k) => {
      const [p, r, s] = [a[k], c[k], d[k]];
      return v + 0.5 * t * (r - p + t * (2 * p - 5 * v + 4 * r - s + t * (3 * (v - r) + s - p)));
    });
  }
  /** A smooth line through points. It is asked for a place from 0 to 1. */
  function line(points) {
    const last = points.length - 1;
    const at = (i) => points[clamp(i, 0, last)];
    return (t) => {
      const i = Math.min(last - 1, Math.floor(clamp(t) * last));
      return between(at(i - 1), at(i), at(i + 1), at(i + 2), clamp(t) * last - i);
    };
  }
  /** The same, but it comes back to where it began. */
  function loop(points) {
    const n = points.length;
    const at = (i) => points[(i + n * 2) % n];
    return (t) => {
      const s = (t - Math.floor(t)) * n;
      const i = Math.floor(s);
      return between(at(i - 1), at(i), at(i + 1), at(i + 2), s - i);
    };
  }
  /** Looks a number up between rows of [place, value], without swinging past them. */
  function table(rows) {
    const slope = rows.slice(1).map(([x, y], i) => (y - rows[i][1]) / (x - rows[i][0]));
    const lean = rows.map((_, i) => {
      const [before, after] = [slope[i - 1], slope[i]];
      if (before === undefined || after === undefined) return before ?? after;
      return before * after <= 0 ? 0 : (2 * before * after) / (before + after);
    });
    return (x) => {
      if (x <= rows[0][0]) return rows[0][1];
      if (x >= rows.at(-1)[0]) return rows.at(-1)[1];
      const i = rows.findLastIndex((r) => r[0] <= x);
      const wide = rows[i + 1][0] - rows[i][0];
      const t = (x - rows[i][0]) / wide;
      const u = 1 - t;
      const hermite = rows[i][1] * (1 + 2 * t) * u * u + rows[i + 1][1] * (3 - 2 * t) * t * t;
      return hermite + wide * t * u * (lean[i] * u - lean[i + 1] * t);
    };
  }

  /** The way a surface faces at (u, v), measured from its neighbours. */
  function facing(surface, u, v, step = 0.004) {
    const across = sub(surface(u + step, v), surface(u - step, v));
    const along = sub(surface(u, Math.min(1, v + step)), surface(u, Math.max(0, v - step)));
    return unit(cross(across, along));
  }

  /** A place on a rounded ring, at an angle. */
  function around([y, x, w, z, front, back, n], a) {
    if (w < 0.01) return [x, y, z];
    const [c, s] = [Math.cos(a), Math.sin(a)];
    const r = 1 / (Math.abs(c / w) ** n + Math.abs(s / (s > 0 ? front : back)) ** n) ** (1 / n);
    return [x + c * r, y, z + s * r];
  }

  /** Collects the points of the whole figure. */
  function mesher(bones, fine = 1) {
    const out = { place: [], normal: [], paint: [], blend: [], joints: [], weights: [], order: [], pieces: [] };
    const names = new Map(bones.map(([name], i) => [name, i]));
    const more = (n) => Math.max(1, Math.round(n * fine));

    /* Up to four bones hold a point. Their shares add up to one. */
    function hold(shares) {
      const list = (typeof shares === "string" ? [[shares, 1]] : shares).filter(([, w]) => w > 0.001);
      const best = [...list].sort((a, b) => b[1] - a[1]).slice(0, 4);
      const sum = best.reduce((s, [, w]) => s + w, 0) || 1;
      for (let i = 0; i < 4; i++) {
        const [name, w] = best[i] || [bones[0][0], 0];
        if (!names.has(name)) throw new Error(`there is no bone called ${name}`);
        out.joints.push(names.get(name));
        out.weights.push(w / sum);
      }
    }

    function normalsOf(points, columns, rows, wide, isHoop) {
      const sums = points.map(() => [0, 0, 0]);
      for (let r = 0; r < rows; r++)
        for (let c = 0; c < columns; c++) {
          const [a, b] = [r * wide + c, r * wide + ((c + 1) % wide)];
          const n = cross(sub(points[b + wide], points[a]), sub(points[a + wide], points[b]));
          for (const i of [a, b, a + wide, b + wide]) sums[i] = add(sums[i], n);
        }
      for (let c = 0; isHoop && c < wide; c++) {
        const both = add(sums[c], sums[rows * wide + c]);
        [sums[c], sums[rows * wide + c]] = [both, both];
      }
      for (const r of [0, rows]) {
        const row = points.slice(r * wide, r * wide + wide);
        if (!row.every((p) => Math.hypot(...sub(p, row[0])) < 0.01)) continue;
        const all = sums.slice(r * wide, r * wide + wide).reduce((s, n) => add(s, n), [0, 0, 0]);
        for (let c = 0; c < wide; c++) sums[r * wide + c] = all; // the rows that end in one point
      }
      return sums.map(unit);
    }

    /* Closed pieces face away from their own middle; open ones say which way they look. */
    function isInsideOut(points, normals, look) {
      if (look) return normals.reduce((s, n) => s + dot(n, look), 0) < 0;
      const middle = points.reduce((s, p) => add(s, p, 1 / points.length), [0, 0, 0]);
      return points.reduce((s, p, i) => s + dot(sub(p, middle), normals[i]), 0) < 0;
    }

    /**
     * A grid of points, `columns` across and `rows` along. `closed` joins its two sides and `hoop` its two ends.
     * `paint` and `blend` say how it is coloured (the paint may change from square to square), and `bones` who
     * holds it.
     */
    function grid(name, columns, rows, point, { closed, hoop, paint, blend = () => 0, bones: held, look } = {}) {
      const [across, along] = [more(columns), more(rows)];
      const wide = closed ? across : across + 1;
      const spots = Array.from({ length: (along + 1) * wide }, (_, i) => [
        (i % wide) / across,
        Math.floor(i / wide) / along,
      ]);
      const points = spots.map(([u, v]) => point(u, v));
      const plain = normalsOf(points, across, along, wide, hoop);
      const isTurned = isInsideOut(points, plain, look);
      const paintOf = typeof paint === "function" ? paint : () => paint;
      const made = new Map();
      const isPoint = [0, along].map((r) => {
        const row = points.slice(r * wide, r * wide + wide);
        return row.every((p) => Math.hypot(...sub(p, row[0])) < 0.01);
      });
      const one = (i) => {
        const r = Math.floor(i / wide);
        return (r === 0 && isPoint[0]) || (r === along && isPoint[1]) ? r * wide : i;
      };

      function vertex(i, colour) {
        const key = i * 32 + colour;
        if (made.has(key)) return made.get(key);
        const [p, n, turn] = [points[i], plain[i], isTurned ? -1 : 1];
        made.set(key, out.paint.length);
        out.place.push((p[0] - MIDDLE.x) / TALL, (MIDDLE.y - p[1]) / TALL, (p[2] - MIDDLE.z) / TALL);
        out.normal.push(n[0] * turn, -n[1] * turn, n[2] * turn);
        out.paint.push(colour);
        out.blend.push(clamp(blend(...spots[i], p)));
        hold(typeof held === "function" ? held(p, ...spots[i]) : held);
        return out.paint.length - 1;
      }

      const from = out.order.length;
      for (let r = 0; r < along; r++)
        for (let c = 0; c < across; c++) {
          const colour = paintOf((c + 0.5) / across, (r + 0.5) / along);
          const [a, b] = [r * wide + c, r * wide + ((c + 1) % wide)];
          // the sheet's y runs down, so a turn in its pixels is the other way round in space
          const round = isTurned ? [a, b, b + wide, a + wide] : [a, a + wide, b + wide, b];
          const [i, j, k, l] = round.map((n) => vertex(one(n), colour));
          if (i !== j && j !== k) out.order.push(i, j, k);
          if (i !== k && k !== l && l !== i) out.order.push(i, k, l);
        }
      out.pieces.push({ name, from, to: out.order.length });
    }

    /**
     * A tube along a line. `size` gives its half width, or two of them; `flat` is the way the first one points.
     * `round` is how far its ends stick out, and `square` makes it boxy (1 is round, less is squarer).
     */
    function tube(
      name,
      path,
      size,
      { sides = 10, rows = 10, flat = [1, 0, 0], round = 0.5, square = 1, ends = 3, ...rest },
    ) {
      const cap = ends / (rows + 2 * ends);
      const bulge = (k) => Math.sign(k) * Math.abs(k) ** square;
      const point = (u, v) => {
        // the first and the last rows round off the ends
        const t = clamp((v - cap) / (1 - 2 * cap));
        const past = v < cap ? 1 - v / cap : v > 1 - cap ? (v - 1 + cap) / cap : 0;
        const ahead = unit(sub(path(Math.min(1, t + 0.01)), path(Math.max(0, t - 0.01))));
        const side = unit(
          sub(
            flat,
            ahead.map((k) => k * dot(ahead, flat)),
          ),
        );
        const up = cross(ahead, side);
        const [a, b = a] = [size(t)].flat();
        const turn = past * Math.PI * 0.5;
        const shrink = past >= 1 ? 0 : Math.cos(turn) ** square;
        const out_ = bulge(Math.sin(turn)) * Math.min(a, b) * round * 2 * (v < 0.5 ? -1 : 1);
        const w = u * Math.PI * 2;
        const at = add(path(t), ahead, out_);
        return add(add(at, side, bulge(Math.cos(w)) * a * shrink), up, bulge(Math.sin(w)) * b * shrink);
      };
      grid(name, sides, rows + 2 * ends, point, { closed: true, ...rest });
    }

    /**
     * A lock of hair between two edges that meet in its tip. `thick` is how far it stands out in front, and
     * `ridges` how many combed lines run along it.
     */
    function lock(
      name,
      left,
      right,
      thick,
      { rows = 12, sides = 12, ridges = 0, deep = 0.1, back = 0.45, sink = 0, ...rest },
    ) {
      const [a, b] = [line(left), line(right)];
      const middle = (v) => mixed(a(v), b(v), 0.5);
      const point = (u, v) => {
        const [l, r] = [a(v), b(v)];
        const turn = u * Math.PI * 2;
        const t = 0.5 - 0.5 * Math.cos(turn);
        const wide = Math.hypot(...sub(r, l));
        if (wide < 0.5) return mixed(l, r, 0.5);
        const ahead = unit(sub(middle(Math.min(1, v + 0.02)), middle(Math.max(0, v - 0.02))));
        const across = unit(sub(r, l));
        const front = cross(across, ahead);
        const face = front[2] < 0 ? front.map((k) => -k) : front;
        const swell = Math.sin(turn);
        const comb = swell > 0 && ridges ? 1 - deep * (0.5 + 0.5 * Math.cos(t * Math.PI * 2 * ridges)) : 1;
        const most = Math.min(thick, wide * 0.55) * (swell > 0 ? 1 : back);
        const tucked = sink * (1 - smooth(0, 0.2, v)); // where it starts, under its neighbours
        return add(mixed(l, r, t), face, Math.sign(swell) * Math.abs(swell) ** 0.62 * most * comb - tucked);
      };
      grid(name, sides, rows, point, { closed: true, blend: (u) => 0.5 - 0.5 * Math.cos(u * Math.PI * 2), ...rest });
    }

    /** A tube that comes back to where it began. */
    function hoop(name, points, size, { sides = 10, rows = 32, flat = [0, 1, 0], ...rest }) {
      const path = loop(points);
      const point = (u, v) => {
        const ahead = unit(sub(path(v + 0.005), path(v - 0.005)));
        const side = unit(
          sub(
            flat,
            ahead.map((k) => k * dot(ahead, flat)),
          ),
        );
        const up = cross(ahead, side);
        const [a, b] = [size(v)].flat();
        const w = u * Math.PI * 2;
        return add(add(path(v), side, Math.cos(w) * a), up, Math.sin(w) * (b ?? a));
      };
      grid(name, sides, rows, point, { closed: true, hoop: true, ...rest });
    }

    /**
     * Rounded rings on top of each other. Each is [y, x, half width, z, depth in front, depth behind, squareness];
     * 2 is an oval and more is squarer. `turn` moves the points together where they are needed.
     */
    function stack(name, rings, { columns = 24, rows = 12, bend = (p) => p, turn = (u) => u, ...rest }) {
      const at = line(rings);
      const point = (u, v) => bend(around(at(v), turn(u) * Math.PI * 2));
      grid(name, columns, rows, point, { closed: true, ...rest });
    }

    /** A round thing that lies flat on a surface: rows of [distance from its middle, height]. */
    function disc(name, middle, up, rows, { sides = 18, ...rest }) {
      const n = unit(up);
      const side = unit(cross([0, 1, 0], n));
      const top = cross(n, side);
      const at = line(rows);
      const point = (u, v) => {
        const [r, high] = at(v);
        const w = u * Math.PI * 2;
        return add(add(add(middle, side, Math.cos(w) * r), top, Math.sin(w) * r), n, high);
      };
      grid(name, sides, (rows.length - 1) * 2, point, { closed: true, look: n, ...rest });
    }

    /** One stitch, or any other small rounded bar, lying on a surface that faces `up`. */
    function bar(name, from, to, up, { wide = 4.4, high = 3.4, lift = 0.35, sides = 6, rows = 1, ...rest }) {
      const n = unit(up);
      const path = line([add(from, n, high * lift), add(to, n, high * lift)]);
      const side = cross(unit(sub(to, from)), n);
      tube(name, path, () => [wide, high], { sides, rows, flat: side, round: 0.5, ends: 2, ...rest });
    }

    return { grid, tube, hoop, stack, disc, lock, bar, out };
  }

  return {
    TALL,
    MIDDLE,
    clamp,
    mix,
    mixed,
    smooth,
    add,
    sub,
    dot,
    cross,
    unit,
    mirrored,
    line,
    loop,
    table,
    around,
    facing,
    mesher,
  };
})();

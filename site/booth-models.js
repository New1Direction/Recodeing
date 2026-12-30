// The booth, the phone and the street, built from bevelled boxes, tubes and flat pictures.
// A vertex is: place (3), normal (3), picture position (2), material, moving part.
window.boothModels = (() => {
  "use strict";
  const STRIDE = 10,
    WALL = 0.46,
    SHELF = 0.911,
    KEYPAD = { x: 0.217, y: SHELF + 0.168, z: -0.181, across: 0.043, down: 0.0325, wide: 0.034, tall: 0.024 };
  const PART = { ground: 0, front: 1, right: 2, back: 3, left: 4, roof: 5, phone: 6, handset: 7, street: 9 };
  const MAT = {
    frame: 0,
    steel: 1,
    green: 2,
    black: 3,
    cord: 4,
    lamp: 5,
    sign: 6,
    screen: 7,
    paper: 8,
    concrete: 9,
    ceiling: 10,
    key: 11,
    pipe: 12,
    pole: 13,
    light: 14,
    tile: 15,
  };
  // Color and roughness, then how metallic it is.
  const TONES = [
    [0.04, 0.046, 0.048, 0.36, 0.5],
    [0.6, 0.64, 0.65, 0.3, 0.9],
    [0.085, 0.56, 0.31, 0.3, 0],
    [0.016, 0.018, 0.019, 0.34, 0],
    [0.02, 0.022, 0.022, 0.5, 0],
    [0.9, 1, 0.95, 0.5, 0],
    [0.02, 0.02, 0.02, 0.5, 0],
    [0.01, 0.012, 0.012, 0.2, 0],
    [0.7, 0.7, 0.68, 0.8, 0],
    [0.24, 0.25, 0.25, 0.85, 0],
    [0.62, 0.66, 0.64, 0.6, 0],
    [0.6, 0.63, 0.61, 0.42, 0],
    [0.36, 0.39, 0.4, 0.42, 0.6],
    [0.085, 0.09, 0.092, 0.85, 0],
    [0.02, 0.02, 0.02, 0.4, 0],
    [0.055, 0.06, 0.06, 0.42, 0],
  ];

  const sub = (a, b) => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
  const cross = (a, b) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
  const unit = (a) => {
    const l = Math.hypot(...a) || 1;
    return a.map((v) => v / l);
  };
  const mixed = (a, b, t) => a.map((v, i) => v + (b[i] - v) * t);

  function builder() {
    const data = [];
    let place = (p) => p,
      spin = (n) => n;
    const put = (p, n, uv, mat, part) => {
      const q = place(p),
        m = spin(n);
      data.push(q[0], q[1], q[2], m[0], m[1], m[2], uv[0], uv[1], mat, part);
    };
    const tri = (pts, normals, uvs, mat, part) =>
      pts.forEach((p, i) => put(p, normals[i], uvs ? uvs[i] : [0, 0], mat, part));
    const quad = (pts, normals, uvs, mat, part) =>
      [
        [0, 1, 2],
        [0, 2, 3],
      ].forEach((t) =>
        tri(
          t.map((i) => pts[i]),
          t.map((i) => normals[i]),
          uvs && t.map((i) => uvs[i]),
          mat,
          part,
        ),
      );

    /** A box around `c`, with edges cut at `cut` and shaded round, so they catch the light. */
    function box(c, size, mat, part, cut = 0.004) {
      const h = size.map((v) => v / 2),
        e = Math.min(cut, ...h.map((v) => v * 0.9)),
        inner = h.map((v) => v - e);
      const corner = (s, axis) => c.map((v, i) => v + s[i] * (i === axis ? h[i] : inner[i])),
        axisNormal = (axis, s) => [0, 1, 2].map((i) => (i === axis ? s : 0));
      for (let axis = 0; axis < 3; axis++)
        for (const s of [-1, 1]) {
          const [u, w] = [(axis + 1) % 3, (axis + 2) % 3],
            at = (a, b) => {
              const k = [0, 0, 0];
              k[axis] = s;
              k[u] = a;
              k[w] = b;
              return corner(k, axis);
            };
          const n = axisNormal(axis, s),
            ring = [at(-1, -1), at(1, -1), at(1, 1), at(-1, 1)];
          quad(s > 0 ? ring : ring.reverse(), [n, n, n, n], null, mat, part);
        }
      for (let axis = 0; axis < 3; axis++)
        for (const s of [-1, 1])
          for (const t of [-1, 1]) {
            const [u, w] = [(axis + 1) % 3, (axis + 2) % 3],
              k = (d) => {
                const v = [0, 0, 0];
                v[axis] = d;
                v[u] = s;
                v[w] = t;
                return v;
              };
            const n1 = axisNormal(u, s),
              n2 = axisNormal(w, t);
            quad(
              [corner(k(-1), u), corner(k(1), u), corner(k(1), w), corner(k(-1), w)],
              [n1, n1, n2, n2],
              null,
              mat,
              part,
            );
          }
      for (const x of [-1, 1])
        for (const y of [-1, 1])
          for (const z of [-1, 1]) {
            const s = [x, y, z];
            tri(
              [0, 1, 2].map((i) => corner(s, i)),
              [0, 1, 2].map((i) => axisNormal(i, s[i])),
              null,
              mat,
              part,
            );
          }
    }

    /** A tube along `path`; `radius` is a number or a function of how far along it is (0 to 1). */
    function tube(path, radius, mat, part, sides = 8, caps = true) {
      const size = typeof radius === "function" ? radius : () => radius,
        rings = [];
      let side = null;
      path.forEach((p, i) => {
        const along = unit(sub(path[Math.min(i + 1, path.length - 1)], path[Math.max(i - 1, 0)]));
        side = unit(cross(along, cross(side || (Math.abs(along[1]) > 0.9 ? [1, 0, 0] : [0, 1, 0]), along)));
        const up = cross(along, side),
          r = size(i / (path.length - 1));
        rings.push(
          Array.from({ length: sides + 1 }, (_, k) => {
            const a = (k / sides) * Math.PI * 2,
              n = [0, 1, 2].map((j) => side[j] * Math.cos(a) + up[j] * Math.sin(a));
            return { n, p: p.map((v, j) => v + n[j] * r) };
          }),
        );
      });
      for (let i = 0; i + 1 < rings.length; i++)
        for (let k = 0; k < sides; k++) {
          const [a, b, c, d] = [rings[i][k], rings[i][k + 1], rings[i + 1][k + 1], rings[i + 1][k]];
          quad([a.p, b.p, c.p, d.p], [a.n, b.n, c.n, d.n], null, mat, part);
        }
      if (caps)
        [
          [rings[0], path[0], sub(path[0], path[1])],
          [rings.at(-1), path.at(-1), sub(path.at(-1), path.at(-2))],
        ].forEach(([ring, c, out]) => {
          const n = unit(out);
          for (let k = 0; k < sides; k++) tri([c, ring[k].p, ring[k + 1].p], [n, n, n], null, mat, part);
        });
    }

    /** A coiled wire along the smooth line through `stops`. It is straight at both ends. */
    function coil(stops, { turns, wide, thick }, mat, part) {
      const STEPS = 9,
        last = stops.length - 1,
        pick = (i) => stops[Math.min(last, Math.max(0, i))];
      const line = (t) => {
        const i = Math.min(last - 1, Math.floor(t * last)),
          k = t * last - i,
          [a, b, c, d] = [pick(i - 1), pick(i), pick(i + 1), pick(i + 2)];
        return b.map((v, j) => {
          const [p, q, r] = [c[j] - a[j], 2 * a[j] - 5 * v + 4 * c[j] - d[j], 3 * v - a[j] - 3 * c[j] + d[j]];
          return v + 0.5 * k * (p + k * (q + k * r));
        });
      };
      let side = [1, 0, 0];
      const path = Array.from({ length: turns * STEPS + 1 }, (_, i) => {
        const t = i / (turns * STEPS),
          along = unit(sub(line(Math.min(1, t + 0.004)), line(Math.max(0, t - 0.004)))),
          turn = (i / STEPS) * Math.PI * 2,
          r = wide * Math.min(1, t * 14, (1 - t) * 14);
        side = unit(cross(along, cross(side, along)));
        const up = cross(along, side);
        return line(t).map((v, j) => v + r * (side[j] * Math.cos(turn) + up[j] * Math.sin(turn)));
      });
      tube(path, thick, mat, part, 6);
    }

    /** A flat picture facing `z`, taken from the decal sheet; `uv` is [left, top, right, bottom]. */
    const picture = (c, w, h, mat, part, uv) =>
      quad(
        [
          [c[0] - w / 2, c[1] - h / 2, c[2]],
          [c[0] + w / 2, c[1] - h / 2, c[2]],
          [c[0] + w / 2, c[1] + h / 2, c[2]],
          [c[0] - w / 2, c[1] + h / 2, c[2]],
        ],
        Array(4).fill([0, 0, 1]),
        [
          [uv[0], uv[3]],
          [uv[2], uv[3]],
          [uv[2], uv[1]],
          [uv[0], uv[1]],
        ],
        mat,
        part,
      );

    /** Everything built inside `make` is turned by quarter turns around the middle of the booth. */
    function turned(quarters, make) {
      const t = [(x, z) => [x, z], (x, z) => [z, -x], (x, z) => [-x, -z], (x, z) => [-z, x]][quarters],
        was = [place, spin];
      place = spin = (p) => {
        const [x, z] = t(p[0], p[2]);
        return [x, p[1], z];
      };
      make();
      [place, spin] = was;
    }
    return { data, box, tube, coil, picture, quad, turned, count: () => data.length / STRIDE };
  }

  // Where things are on the decal sheet (1024 by 1024), as [left, top, right, bottom].
  const SHEET = 1024,
    spot = (x, y, w, h) => [x / SHEET, y / SHEET, (x + w) / SHEET, (y + h) / SHEET];
  const DECALS = {
    sign: [0, 0, 1024, 152],
    limit: [0, 700, 1024, 152],
    other: [0, 860, 1024, 152],
    keys: [0, 160, 768, 64],
    notice: [0, 240, 256, 360],
    models: [272, 240, 512, 118],
    editors: [272, 372, 512, 118],
    tasks: [272, 504, 512, 118],
  };

  function wall(b, part, isDoor) {
    const z = WALL;
    for (const u of [-0.41, 0.41]) b.box([u, 1.055, z], [0.03, 1.99, 0.03], MAT.steel, part, 0.006);
    for (const [y, h] of [
      [2.046, 0.032],
      [0.755, 0.04],
      [0.345, 0.03],
    ])
      b.box([0, y, z], [0.8, h, 0.028], MAT.steel, part, 0.006);
    b.box([0, 0.2, z], [0.8, 0.275, 0.018], MAT.frame, part, 0.004);
    if (isDoor)
      b.tube(
        [
          [0.41, 1.0, z + 0.012],
          [0.41, 1.005, z + 0.042],
          [0.41, 1.34, z + 0.042],
          [0.41, 1.345, z + 0.012],
        ],
        0.0085,
        MAT.steel,
        part,
        10,
      );
  }

  function phone(b) {
    const P = PART.phone,
      x = 0.165,
      front = -0.195,
      top = SHELF + 0.345;
    b.box([x, SHELF + 0.1725, front - 0.08], [0.285, 0.345, 0.16], MAT.green, P, 0.024);
    b.box([x + 0.052, top - 0.078, front], [0.158, 0.102, 0.014], MAT.black, P, 0.006);
    b.picture([x + 0.052, top - 0.078, front + 0.0076], 0.138, 0.082, MAT.screen, P, [0, 0, 1, 1]);
    b.box([x + 0.052, SHELF + 0.118, front], [0.15, 0.134, 0.008], MAT.black, P, 0.005);
    for (let r = 0; r < 4; r++)
      for (let c = 0; c < 3; c++) {
        const k = [KEYPAD.x + (c - 1) * KEYPAD.across, KEYPAD.y - r * KEYPAD.down, KEYPAD.z - 0.006],
          [l, t] = DECALS.keys,
          i = r * 3 + c;
        b.box(k, [KEYPAD.wide, KEYPAD.tall, 0.012], MAT.key, P, 0.004);
        b.picture([k[0], k[1], k[2] + 0.0063], 0.024, 0.024, MAT.paper, P, spot(l + i * 64, t, 64, 64));
      }
    b.box([x + 0.04, SHELF + 0.035, front], [0.105, 0.014, 0.01], MAT.black, P, 0.003);
    b.box([x + 0.112, SHELF + 0.035, front + 0.002], [0.018, 0.012, 0.01], MAT.light, P, 0.003);
    for (const y of [SHELF + 0.075, top - 0.062])
      b.box([x - 0.088, y, front + 0.006], [0.06, 0.036, 0.022], MAT.black, P, 0.008);

    // The back: a plate with four screws, slits for air, and a cable that leads nowhere.
    const back = front - 0.16;
    b.box([x, SHELF + 0.185, back], [0.226, 0.262, 0.01], MAT.frame, P, 0.003);
    for (const u of [-0.096, 0.096])
      for (const y of [0.072, 0.298])
        b.box([x + u, SHELF + y, back - 0.006], [0.013, 0.013, 0.006], MAT.steel, P, 0.003);
    for (let i = 0; i < 5; i++)
      b.box([x, SHELF + 0.216 + i * 0.015, back - 0.0055], [0.13, 0.006, 0.004], MAT.black, P, 0.001);
    b.box([x - 0.062, SHELF + 0.104, back - 0.01], [0.024, 0.02, 0.014], MAT.black, P, 0.003);
    b.tube(
      [
        [x - 0.062, SHELF + 0.104, back - 0.014],
        [x - 0.063, SHELF + 0.09, back - 0.034],
        [x - 0.066, SHELF + 0.04, back - 0.046],
        [x - 0.082, SHELF + 0.007, back - 0.05],
        [x - 0.19, SHELF + 0.007, back - 0.046],
      ],
      0.0042,
      MAT.cord,
      P,
      8,
    );

    // The handset: a slim grip between two round ends, a little bowed.
    const hx = x - 0.088,
      hz = front + 0.04,
      EAR = { from: 0.5, to: 0.74, round: 0.8 }; // where an end begins, is full, and starts to round off
    b.tube(
      Array.from({ length: 57 }, (_, i) => {
        const s = i / 28 - 1;
        return [hx, SHELF + 0.181 + s * 0.136, hz + 0.017 * (1 - s * s)];
      }),
      (t) => {
        const s = Math.abs(t * 2 - 1),
          k = Math.min(1, Math.max(0, (s - EAR.from) / (EAR.to - EAR.from))),
          end = Math.max(0, (s - EAR.round) / (1 - EAR.round));
        return (0.0128 + 0.0142 * k * k * (3 - 2 * k)) * Math.sqrt(Math.max(0.004, 1 - end * end));
      },
      MAT.black,
      PART.handset,
      20,
    );

    // The cord hangs from it, lies on the shelf in one loop and goes into the phone's side.
    b.coil(
      [
        [hx, SHELF + 0.056, hz],
        [hx - 0.003, SHELF + 0.03, hz + 0.003],
        [hx - 0.017, SHELF + 0.0095, hz + 0.017],
        [hx - 0.06, SHELF + 0.0088, hz + 0.028],
        [hx - 0.106, SHELF + 0.0088, hz + 0.004],
        [hx - 0.112, SHELF + 0.0088, hz - 0.045],
        [hx - 0.084, SHELF + 0.017, hz - 0.086],
        [hx - 0.05, SHELF + 0.03, hz - 0.095],
      ],
      { turns: 46, wide: 0.0062, thick: 0.0021 },
      MAT.cord,
      P,
    );
  }

  /* A directory lying on its back, with its title on the spine. */
  function directory(b, [x, y, z], [w, h, d], title) {
    const G = PART.ground;
    b.box([x, y, z - 0.003], [w - 0.008, h - 0.004, d - 0.004], MAT.key, G, 0.001);
    for (const s of [-1, 1]) b.box([x, y + s * (h / 2 - 0.0015), z], [w, 0.003, d], MAT.black, G, 0.001);
    b.box([x, y, z + d / 2 - 0.002], [w, h, 0.004], MAT.black, G, 0.001);
    b.picture([x, y, z + d / 2 + 0.0012], w - 0.006, h - 0.004, MAT.paper, G, spot(...title));
  }

  function booth() {
    const b = builder(),
      G = PART.ground,
      R = PART.roof;
    b.box([0, 0.028, 0], [1.16, 0.056, 1.16], MAT.concrete, G, 0.014);
    b.box([0, 0.062, 0], [0.9, 0.012, 0.9], MAT.tile, G, 0.003);
    for (const x of [-WALL, WALL])
      for (const z of [-WALL, WALL]) b.box([x, 1.1, z], [0.052, 2.1, 0.052], MAT.frame, G, 0.01);
    [PART.front, PART.right, PART.back, PART.left].forEach((part, i) => b.turned(i, () => wall(b, part, i === 0)));

    b.box([0, 2.232, 0], [1.1, 0.062, 1.1], MAT.frame, R, 0.022);
    b.box([0, 2.276, 0], [0.94, 0.03, 0.94], MAT.frame, R, 0.012);
    b.box([0, 2.085, 0], [0.86, 0.012, 0.86], MAT.ceiling, R, 0.002);
    for (let i = 0; i < 4; i++)
      b.turned(i, () => {
        b.box([0, 2.134, WALL + 0.012], [0.984, 0.126, 0.04], MAT.frame, R, 0.01);
        b.picture([0, 2.134, WALL + 0.0355], 0.82, 0.1217, MAT.sign, R, spot(...DECALS.sign));
      });
    b.box([0, 2.066, 0], [0.66, 0.03, 0.1], MAT.ceiling, R, 0.008);
    b.tube(
      [
        [-0.29, 2.036, 0],
        [0.29, 2.036, 0],
      ],
      0.014,
      MAT.lamp,
      R,
      10,
    );

    b.box([0, SHELF - 0.011, -0.27], [0.86, 0.022, 0.34], MAT.steel, G, 0.006);
    b.box([0, SHELF - 0.034, -0.112], [0.86, 0.03, 0.014], MAT.frame, G, 0.004);
    const under = SHELF - 0.189;
    directory(b, [-0.17, under + 0.024, -0.27], [0.205, 0.048, 0.27], DECALS.models);
    directory(b, [-0.163, under + 0.072, -0.274], [0.2, 0.046, 0.265], DECALS.editors);
    directory(b, [0.15, under + 0.026, -0.272], [0.215, 0.05, 0.275], DECALS.tasks);
    b.box([0, SHELF - 0.195, -0.27], [0.86, 0.012, 0.32], MAT.steel, G, 0.003);
    b.picture([-0.285, 1.52, -0.436], 0.13, 0.183, MAT.paper, G, spot(...DECALS.notice));
    phone(b);
    const mainCount = b.count();

    // ---- the street ----
    const S = PART.street,
      pole = [6.4, -1.72];
    b.tube(
      [
        [pole[0], 0, pole[1]],
        [pole[0], 9.5, pole[1]],
      ],
      (t) => 0.165 - 0.05 * t,
      MAT.pole,
      S,
      18,
    );
    for (let i = 0; i < 9; i++)
      b.tube(
        [
          [pole[0] + (i % 2 ? 0.13 : -0.13), 1.9 + i * 0.42, pole[1]],
          [pole[0] + (i % 2 ? 0.27 : -0.27), 1.9 + i * 0.42, pole[1]],
        ],
        0.01,
        MAT.pipe,
        S,
        6,
      );
    b.box([pole[0], 1.62, pole[1] + 0.175], [0.22, 0.62, 0.012], MAT.pipe, S, 0.004);
    b.box([pole[0], 7.1, pole[1]], [2.1, 0.09, 0.09], MAT.pipe, S, 0.01);
    b.box([pole[0], 6.4, pole[1]], [1.5, 0.08, 0.08], MAT.pipe, S, 0.01);
    b.tube(
      [
        [pole[0] - 0.42, 4.9, pole[1]],
        [pole[0] - 0.42, 5.75, pole[1]],
      ],
      0.24,
      MAT.pipe,
      S,
      18,
    );
    const wire = (from, to, sag) =>
      b.tube(
        Array.from({ length: 25 }, (_, i) => {
          const t = i / 24,
            p = mixed(from, to, t);
          p[1] -= sag * 4 * t * (1 - t);
          return p;
        }),
        0.011,
        MAT.black,
        S,
        4,
        false,
      );
    for (const [dx, y] of [
      [-0.95, 7.18],
      [-0.45, 7.18],
      [0.45, 7.18],
      [0.95, 7.18],
      [-0.6, 6.47],
      [0.6, 6.47],
    ]) {
      wire([pole[0] + dx, y, pole[1]], [pole[0] + dx - 26, y + 0.4, pole[1] - 5], 1.1);
      wire([pole[0] + dx, y, pole[1]], [pole[0] + dx + 24, y + 0.2, pole[1] - 2], 1.0);
    }

    // The phone line comes down the pole and stops short of the roof: its plug is out.
    b.tube(
      [
        [6.25, 6.3, -1.66],
        [4.6, 5.0, -1.4],
        [2.9, 3.86, -1.12],
        [1.6, 3.12, -0.88],
        [0.98, 2.8, -0.74],
        [0.82, 2.62, -0.69],
        [0.8, 2.47, -0.68],
      ],
      0.012,
      MAT.cord,
      S,
      8,
    );
    b.box([0.8, 2.4, -0.68], [0.062, 0.12, 0.05], MAT.key, S, 0.01);
    for (const side of [-0.014, 0.014]) b.box([0.8 + side, 2.325, -0.68], [0.008, 0.05, 0.018], MAT.steel, S, 0.002);

    for (let x = -14; x <= 14; x += 2) {
      b.tube(
        [
          [x, 0, -1.95],
          [x, 0.78, -1.95],
        ],
        0.03,
        MAT.pipe,
        S,
        10,
      );
    }
    for (const y of [0.76, 0.44])
      b.tube(
        [
          [-14, y, -1.95],
          [14, y, -1.95],
        ],
        0.026,
        MAT.pipe,
        S,
        10,
      );
    b.box([0, 0.055, -1.35], [30, 0.11, 0.16], MAT.concrete, S, 0.02);
    b.box([0, 0.04, -2.32], [90, 0.16, 0.24], MAT.concrete, S, 0.02);
    return { data: new Float32Array(b.data), mainCount, count: b.count() };
  }

  /** The four panes, one after another: front, right, back, left. `kind` holds the wall's number. */
  function panes() {
    const b = builder();
    [PART.front, PART.right, PART.back, PART.left].forEach((part, i) =>
      b.turned(i, () => {
        const [l, r, y0, y1] = [-0.395, 0.395, 0.36, 2.03];
        b.quad(
          [
            [l, y0, WALL],
            [r, y0, WALL],
            [r, y1, WALL],
            [l, y1, WALL],
          ],
          Array(4).fill([0, 0, 1]),
          [
            [l, y0],
            [r, y0],
            [r, y1],
            [l, y1],
          ],
          i,
          part,
        );
      }),
    );
    return { data: new Float32Array(b.data), count: b.count() };
  }

  /** A box of water: four sides and a surface, from 0 to 1 high. The surface can bulge. */
  function tank() {
    const b = builder(),
      GRID = 12,
      at = (i) => (i / GRID) * 2 - 1;
    const flat = (points, normal) => b.quad(points, Array(4).fill(normal), null, 0, 0);
    for (let i = 0; i < 4; i++)
      b.turned(i, () =>
        flat(
          [
            [-1, 0, 1],
            [1, 0, 1],
            [1, 1, 1],
            [-1, 1, 1],
          ],
          [0, 0, 1],
        ),
      );
    for (let i = 0; i < GRID; i++)
      for (let j = 0; j < GRID; j++)
        flat(
          [
            [at(i), 1, at(j + 1)],
            [at(i + 1), 1, at(j + 1)],
            [at(i + 1), 1, at(j)],
            [at(i), 1, at(j)],
          ],
          [0, 1, 0],
        );
    return { data: new Float32Array(b.data), count: b.count() };
  }

  return { booth, panes, tank, TONES, PART, DECALS, KEYPAD, SHEET, SHELF, WALL, STRIDE };
})();

/* Recodeing-chan's head: her face, the cat hood with its ears, the curl on top and every lock of hair.
   Measured from the front, side and back views of her model sheet. R is her own right, which we see on the left. */
window.boothChanHead = (() => {
  "use strict";
  const { mix, mixed, smooth, clamp, add, unit, mirrored, line, loop, table, facing } = window.boothChanShapes;

  // ---- What the parts are made of ----
  const PAINT = {
    hood: 0, lining: 1, mint: 2, cloth: 3, skin: 4, hair: 5, tips: 6, shirt: 7,
    boots: 8, tail: 9, thread: 10, hand: 11, button: 12, face: 13,
  };

  // ---- Face ----
  const FACE = { x: 420, y: 505, z: 400, wide: 168, up: 225, down: 121, deep: 163 };

  /** How far forward her face comes at a place seen from the front. */
  function faceDepth(x, y) {
    const [dx, dy] = [Math.abs(x - FACE.x), y - FACE.y];
    const lower = smooth(-30, 40, dy);
    const [a, b] = [dx / FACE.wide, Math.abs(dy) / (dy > 0 ? FACE.down : FACE.up)];
    const flat = mix(2.4, 3.6, lower * smooth(0.2, 1, b / (a + b + 0.001)));
    const left = 1 - Math.min(0.9999, a ** 2.5 + b ** flat);
    const nose = 6.5 * Math.exp(-((dx / 24) ** 2) - ((y - 543) / 17) ** 2);
    const muzzle = 13 * Math.exp(-(((y - 562) / 42) ** 2) - (dx / 110) ** 2);
    return FACE.z + FACE.deep * left ** 0.36 + (nose + muzzle) * smooth(0, 0.2, left);
  }

  function face(m) {
    const outline = (a) => {
      const [c, s] = [Math.abs(Math.cos(a)), Math.abs(Math.sin(a))];
      const [n, tall] = Math.sin(a) > 0 ? [3.1, FACE.down] : [2.3, FACE.up];
      return 1 / ((c / FACE.wide) ** n + (s / tall) ** n) ** (1 / n);
    };
    const point = (u, v) => {
      const a = u * Math.PI * 2;
      const out = Math.sin(clamp(v / 0.86) * Math.PI * 0.5) * 0.999;
      const r = outline(a) * (v > 0.86 ? 1 - (v - 0.86) * 0.9 : out);
      const [x, y] = [FACE.x + Math.cos(a) * r, FACE.y + Math.sin(a) * r];
      return [x, y, v > 0.86 ? FACE.z - (v - 0.86) * 560 : faceDepth(x, y)];
    };
    const paint = (u, v) => (v > 0.88 ? PAINT.hair : PAINT.face);
    m.grid("face", 40, 16, point, { closed: true, paint, bones: "head", look: [0, 0, 1] });
    const neck = line([[420, 612, 385], [420, 650, 388], [420, 705, 384]]);
    m.tube("neck", neck, () => [44, 40], { sides: 16, rows: 3, paint: PAINT.skin, bones: "neck" });
  }

  // ---- Hood ----
  /* Half of each ring, from the middle of the top to the middle of the bottom. */
  const WIDEST = [
    [420, 128, 350], [500, 134, 347], [600, 178, 338], [686, 255, 325], [738, 345, 311], [770, 435, 297],
    [779, 515, 284], [760, 588, 272], [708, 638, 264], [620, 661, 260], [520, 667, 262], [420, 668, 266],
  ];
  const SEAM = [
    [420, 197, 507], [490, 205, 490], [555, 232, 463], [618, 275, 436], [676, 335, 404], [726, 400, 373],
    [760, 468, 343], [776, 535, 318], [752, 596, 306], [690, 642, 316], [560, 664, 352], [420, 668, 392],
  ];
  const EDGE = [
    [420, 236, 560], [486, 243, 556], [548, 262, 540], [602, 296, 505], [652, 347, 458], [694, 405, 418],
    [724, 466, 386], [739, 535, 357], [722, 590, 347], [672, 632, 352], [560, 655, 380], [420, 662, 430],
  ];
  const BACK = [420, 455, 10];
  const FULLNESS = [1.8, 1.8, 1.8, 1.9, 2, 2.1, 2.2, 2.3, 2.4, 2.4, 2.4, 2.4];
  const HOLLOW = [420, 440];

  const whole = (half) => loop([...half, ...half.slice(1, -1).reverse().map(mirrored)]);
  /* The back is an even dome near its middle and takes the shape of the widest ring on the way out. */
  const DOME = { wide: 350, tall: 262, z: 296 };
  const behind = (t) =>
    WIDEST.map(([x, y, z], i) => {
      const [dx, dy] = [x - BACK[0], y - BACK[1]];
      const far = Math.hypot(dx, dy);
      const even = 1 / Math.hypot(dx / far / DOME.wide, dy / far / DOME.tall);
      const own = smooth(0.05, 0.95, t);
      const [turn, n] = [t * Math.PI * 0.5, 2 / mix(2, FULLNESS[i], own)];
      const out = (mix(even, far, own) / far) * Math.sin(turn) ** n;
      return [BACK[0] + dx * out, BACK[1] + dy * out, mix(BACK[2], mix(DOME.z, z, own), 1 - Math.cos(turn) ** n)];
    });
  const inside = (closer, deeper) =>
    EDGE.map(([x, y, z]) => [mix(x, HOLLOW[0], closer), mix(y, HOLLOW[1], closer), Math.max(200, z - deeper)]);
  const RIDGE = EDGE.map((e, i) => add(mixed(SEAM[i], e, 0.62), [(e[0] - 420) * 0.008, -2, 15]));
  const NECKLINE = WIDEST.map((w, i) => mixed(w, SEAM[i], 0.5).map((v, k) => (k === 0 ? 420 + (v - 420) * 1.006 : v)));
  const RINGS = [
    ...[0, 0.16, 0.33, 0.5, 0.67, 0.84].map(behind),
    WIDEST, NECKLINE, SEAM, RIDGE, EDGE,
    inside(0.05, 24), inside(0.1, 80), inside(0.2, 170), inside(0.5, 260),
  ].map(whole);
  const AT = { seam: 8, edge: 10 };
  const HOOD_ROWS = [0, 0.5, 1, 1.5, 2, 3, 4, 5, 6, 7, 8, 8.5, 9, 9.5, 10, 10.5, 11, 12, 13, 14];

  /** A place on the hood: `u` runs around it from the top, `s` from the back of the head to the lining. */
  function hoodAt(u, s) {
    const last = RINGS.length - 1;
    const i = clamp(Math.floor(s), 0, last - 1);
    const t = s - i;
    const ring = (k) => (k < 0 ? RINGS[-k](u + 0.5) : RINGS[Math.min(k, last)](u));
    const [a, b, c, d] = [i - 1, i, i + 1, i + 2].map(ring);
    return b.map((v, k) => {
      const [p, r, q] = [a[k], c[k], d[k]];
      return v + 0.5 * t * (r - p + t * (2 * p - 5 * v + 4 * r - q + t * (3 * (v - r) + q - p)));
    });
  }
  const hoodFacing = (u, s) => {
    const n = facing((a, b) => hoodAt(a, b * 14), u, s / 14, 0.006);
    const p = hoodAt(u, s);
    const out = [p[0] - 420, p[1] - 440, p[2] - 300];
    return n[0] * out[0] + n[1] * out[1] + n[2] * out[2] < 0 ? n.map((k) => -k) : n;
  };
  /* The two sewn crosses on her left: where each stitch begins and ends on the hood. */
  const CROSSES = [
    [[0.12, 6.6], [0.14, 7.3]], [[0.12, 7.1], [0.135, 6.6]],
    [[0.145, 6.7], [0.17, 7.4]], [[0.15, 7.3], [0.165, 6.8]],
  ];

  function hood(m) {
    const row = (v) => {
      const k = v * (HOOD_ROWS.length - 1);
      const i = Math.min(HOOD_ROWS.length - 2, Math.floor(k));
      return mix(HOOD_ROWS[i], HOOD_ROWS[i + 1], k - i);
    };
    m.grid("hood", 72, HOOD_ROWS.length - 1, (u, v) => hoodAt(u, row(v)), {
      closed: true,
      paint: (u, v) => (row(v) > AT.edge ? PAINT.lining : PAINT.hood),
      blend: (u, v) => row(v) / (RINGS.length - 1),
      bones: "head",
    });
  }

  function crosses(m) {
    for (const [a, b] of CROSSES) {
      const up = unit(add(hoodFacing(...a), hoodFacing(...b)));
      m.bar("hood cross", hoodAt(...a), hoodAt(...b), up, { wide: 5.8, high: 5, lift: 0.7, sides: 8, paint: PAINT.thread, bones: "head" });
    }
  }

  /* Walks along the seam and puts a stitch down at every step. */
  function stitchHood(m) {
    const STEP = 70;
    const HALF = 17.5;
    const COUNT = 12;
    const spots = [[0, 0]];
    let [far, last] = [0, hoodAt(0, AT.seam)];
    for (let u = 0.001; u < 0.5; u += 0.001) {
      const p = hoodAt(u, AT.seam);
      far += Math.hypot(p[0] - last[0], p[1] - last[1], p[2] - last[2]);
      last = p;
      spots.push([far, u]);
    }
    const where = table(spots);
    for (let k = -COUNT; k <= COUNT; k++) {
      const place = (d) => Math.sign(d) * where(Math.abs(d));
      const [a, b] = [place(k * STEP - HALF), place(k * STEP + HALF)];
      const up = hoodFacing(place(k * STEP), AT.seam);
      m.bar("hood stitch", hoodAt(a, AT.seam), hoodAt(b, AT.seam), up, { paint: PAINT.thread, bones: "head" });
    }
  }

  // ---- Ears ----
  /* From inside the hood to the tip: the edge near the middle, the outer edge, and how deep it is there: the back,
     the front near the middle and the front outside. */
  const EAR = [
    [[462, 190], [694, 372], 158, 326, 290], [[500, 139], [717, 312], 161, 334, 293],
    [[540, 112], [725, 248], 170, 340, 295], [[580, 93], [724, 190], 184, 338, 295],
    [[613, 79], [720, 146], 199, 333, 298], [[636, 72], [715, 112], 214, 325, 298],
    [[655, 68], [706, 88], 232, 311, 294], [[670, 66.6], [697, 76], 249, 295, 288], [[684, 69.5], [684, 69.5], 271, 271, 271],
  ];
  const EAR_RIMS = [[0.25, 0.2], [0.25, 0.2], [0.27, 0.26], [0.35, 0.34], [0.42, 0.42], [0.5, 0.5], [0.5, 0.5], [0.5, 0.5], [0.5, 0.5]];
  const EAR_OPEN = 3.7;

  function ears(m, side, flip) {
    const rings = line(EAR.map(([a, b, ...deep], i) => [...a, ...b, ...deep, ...EAR_RIMS[i]]));
    const last = EAR.length - 1;
    const around = (h) => {
      const [ax, ay, bx, by, back, nearZ, farZ, rimA, rimB] = rings(h / last);
      const open = Math.sqrt(1 - (1 - clamp((EAR_OPEN - h) / 1.8)) ** 2);
      const front = (t) => mix(nearZ, farZ, t);
      const at = (t, z) => [mix(ax, bx, t), mix(ay, by, t), z];
      const deep = front(0.5) - 48 - back;
      const wall = Math.min(48, (nearZ - back) * 0.45);
      const shut = smooth(EAR_OPEN, EAR_OPEN + 1.1, h); // above the opening the front is one round cushion
      const middle = mix(0.5, (rimA + 1 - rimB) / 2, open);
      const reach = mix(0.06 + 0.22 * shut, (1 - rimB - rimA) / 2, open);
      const [from, to] = [middle - reach, middle + reach];
      const puff = Math.min(9, (nearZ - back) * 0.09);
      const closed = mix(-2, puff, shut);
      const wallIn = reach * mix(0.5, 0.14, open);
      const panel = [[from, -3], [from + wallIn, -24], [middle, -30], [to - wallIn, -24], [to, -3]];
      return loop([
        ...panel.map(([t, z]) => at(t, front(t) + mix(closed * (1 - shut * (2 * t - 1) ** 2 * 0.5), z, open))),
        at(mix(to, 1, 0.5), front(1) + 3), at(0.985, farZ - wall * 0.5), at(1, farZ - wall),
        at(0.92, back + deep * 0.42), at(0.72, back + deep * 0.1), at(0.5, back), at(0.28, back + deep * 0.1),
        at(0.08, back + deep * 0.42), at(0, nearZ - wall), at(0.015, nearZ - wall * 0.5), at(mix(0, from, 0.5), front(0) + 2),
      ]);
    };
    const ROWS = [0, 0.8, 1.3, 1.7, 2.1, 2.5, 2.8, 3.05, 3.27, 3.45, 3.58, 3.66, 3.7, 3.95, 4.4, 4.9, 5.4, 5.9, 6.4, 6.8, 7.2, 7.55, 7.8, 8];
    const steps = table(ROWS.map((h, i) => [i / (ROWS.length - 1), h]));
    const known = new Map();
    const point = (u, v) => {
      if (!known.has(v)) known.set(v, around(steps(v)));
      return flip(known.get(v)(u));
    };
    m.grid(`ear ${side}`, 32, ROWS.length - 1, point, {
      closed: true,
      paint: (u, v) => (u > 1 / 16 && u < 3 / 16 && steps(v) < EAR_OPEN ? PAINT.mint : PAINT.hood),
      bones: (p, u, v) => {
        const h = steps(v);
        const [base, tip] = [smooth(0.7, 1.9, h), smooth(3, 5.6, h)];
        return [["head", 1 - base], [`ear${side}`, base * (1 - tip)], [`earTip${side}`, base * tip]];
      },
    });
  }

  function curl(m) {
    const path = line([
      [432, 176, 440], [440, 138, 451], [444, 104, 455], [441, 76, 452], [425, 50, 440], [400, 36, 420],
      [375, 33, 400], [350, 38, 380], [330, 49, 366], [318, 61, 356],
    ]);
    const size = table([[0, 17], [0.12, 18], [0.24, 20.5], [0.36, 21], [0.46, 18.5], [0.57, 15], [0.68, 13], [0.79, 9.5], [0.9, 5.5], [1, 0.8]]);
    m.tube("curl", path, size, {
      sides: 14, rows: 16, flat: [0, 0, 1], paint: PAINT.hair,
      bones: (p, u, v) => [
        ["curl1", 1 - smooth(0.15, 0.4, v)],
        ["curl2", smooth(0.15, 0.4, v) * (1 - smooth(0.5, 0.75, v))],
        ["curl3", smooth(0.5, 0.75, v)],
      ],
    });
  }

  // ---- Hair ----
  /* The hair under the hood runs down from the crown in rays: the middle and the end of each. */
  const CROWN = [420, 226, 480];
  const RAYS = [
    [[172, 400, 360], [178, 560, 352]], [[182, 390, 398], [182, 575, 392]], [[208, 365, 434], [198, 580, 424]],
    [[250, 328, 470], [234, 520, 458]], [[298, 300, 500], [272, 410, 476]], [[340, 286, 522], [320, 366, 508]],
    [[380, 280, 536], [368, 348, 520]], [[420, 279, 540], [420, 344, 524]],
  ];
  function cap(m) {
    const all = [...RAYS, ...RAYS.slice(0, -1).reverse().map((ray) => ray.map(mirrored))];
    const [mid, end] = [line(all.map((r) => r[0])), line(all.map((r) => r[1]))];
    m.grid("hair under the hood", 42, 8, (u, v) => {
      const comb = 2.6 * Math.cos(u * Math.PI * 2 * 14) * Math.sin(Math.PI * Math.min(1, v * 1.4));
      return add(line([CROWN, mid(u), end(u)])(v), [0, -comb * 0.5, comb]);
    }, { paint: PAINT.hair, bones: "head", look: [0, -0.3, 1] });
  }

  /* The face on the sheet stands 8 pixels to the side of the hood; here they share one middle. */
  const placed = (points) => points.map(([x, y, z]) => [x - 8, y, z]);
  const sway = (bone, from, most = 0.8) => (p, u, v) => {
    const w = smooth(from, 1, v) * most;
    return [["head", 1 - w], [bone, w]];
  };

  const LOCKS = {
    "side bang": {
      a: [[312, 228, 478], [244, 318, 468], [216, 372, 440], [201, 420, 424], [198, 470, 420], [205, 515, 430], [222, 547, 452], [248, 568, 482], [278, 575, 506], [304, 569, 521]],
      b: [[350, 226, 490], [300, 300, 515], [275, 350, 508], [262, 400, 498], [257, 440, 494], [259, 480, 496], [266, 515, 504], [278, 543, 512], [290, 559, 518], [304, 569, 521]],
      thick: 12.2, ridges: 2, bone: "lock", rows: 14, sides: 14,
    },
    "under lock": {
      a: [[212, 385, 430], [184, 440, 424], [178, 480, 418], [182, 520, 422], [195, 557, 436], [214, 588, 458], [240, 606, 480], [266, 614, 498], [288, 612, 508]],
      b: [[242, 385, 456], [222, 450, 466], [216, 500, 464], [226, 540, 468], [245, 566, 478], [262, 584, 488], [272, 597, 497], [280, 606, 503], [288, 612, 508]],
      thick: 9.5, sink: 16, ridges: 1, bone: "lock",
    },
    "small lock": {
      a: [[240, 540, 458], [246, 580, 462], [262, 606, 472], [280, 628, 482], [297, 639, 492], [310, 634, 500], [317, 622, 505]],
      b: [[262, 540, 474], [270, 575, 478], [283, 600, 486], [293, 613, 492], [302, 619, 498], [310, 621, 503], [317, 622, 505]],
      thick: 6.1, sink: 12, bone: "lock", rows: 9, sides: 8,
    },
    "long tip": {
      a: [[196, 505, 408], [191, 550, 395], [195, 585, 387], [207, 613, 386], [225, 638, 395], [247, 656, 414], [270, 666, 436], [288, 667, 454], [299, 664, 464]],
      b: [[214, 505, 418], [214, 550, 428], [228, 586, 443], [248, 605, 453], [265, 618, 459], [278, 631, 462], [288, 645, 464], [295, 657, 465], [299, 664, 464]],
      thick: 7.5, sink: 10, ridges: 1, bone: "lock", rows: 14, paint: PAINT.tips,
    },
    "round tip": {
      a: [[172, 510, 400], [158, 545, 398], [149, 578, 398], [150, 600, 400], [160, 619, 404], [177, 632, 410], [196, 636, 416], [213, 630, 420]],
      b: [[196, 505, 412], [194, 545, 412], [198, 575, 414], [206, 594, 416], [207, 608, 417], [206, 618, 418], [208, 626, 419], [213, 630, 420]],
      thick: 9.5, sink: 10, bone: "lock", paint: PAINT.tips,
    },
    "ear lock": {
      a: [[262, 290, 478], [214, 350, 440], [184, 410, 408], [172, 460, 392], [170, 505, 388], [177, 545, 394], [190, 570, 408], [205, 582, 426]],
      b: [[300, 290, 502], [262, 350, 486], [238, 410, 474], [228, 460, 468], [224, 505, 462], [220, 545, 454], [214, 570, 442], [205, 582, 426]],
      thick: 8.2, sink: 12, ridges: 2, bone: "lock", rows: 12, sides: 12,
    },
    "side lock": {
      a: [[250, 300, 470], [205, 370, 440], [176, 440, 418], [165, 490, 410], [166, 530, 410], [176, 562, 414], [190, 583, 420], [207, 597, 426]],
      b: [[280, 300, 490], [240, 380, 462], [214, 450, 440], [203, 500, 432], [201, 540, 430], [203, 565, 429], [205, 582, 428], [207, 597, 426]],
      thick: 9.5, sink: 12, ridges: 1, bone: "lock",
    },
    "flick": {
      a: [[185, 400, 425], [158, 440, 410], [145, 470, 402], [132, 500, 392], [116, 520, 376], [98, 534, 356]],
      b: [[205, 410, 432], [180, 450, 420], [166, 482, 410], [150, 508, 398], [127, 526, 380], [98, 534, 356]],
      thick: 7.5, sink: 12, bone: "flick", rows: 9, sides: 10,
    },
    "flick tip": {
      a: [[171, 455, 412], [163, 487, 404], [148, 508, 393], [125, 526, 374], [105, 534, 358], [88, 538, 344]],
      b: [[180, 455, 414], [171, 505, 407], [160, 543, 398], [140, 562, 382], [112, 559, 361], [88, 538, 344]],
      thick: 8.2, sink: 8, bone: "flick", paint: PAINT.tips, rows: 9, sides: 10,
    },
  };
  const ON_HER_RIGHT = {
    "brow bang": {
      a: [[338, 224, 490], [285, 305, 510], [262, 360, 500], [252, 410, 490], [254, 450, 488], [264, 485, 490]],
      b: [[386, 222, 496], [352, 295, 538], [337, 350, 543], [316, 398, 542], [290, 447, 533], [264, 485, 498]],
      thick: 8.2, ridges: 1, bone: "bang",
    },

    "high flick": {
      a: [[250, 320, 478], [215, 360, 460], [190, 392, 444], [178, 412, 434], [170, 428, 428], [166, 440, 426]],
      b: [[262, 330, 484], [235, 380, 468], [212, 410, 456], [195, 425, 446], [180, 436, 436], [166, 440, 426]],
      thick: 6.1, sink: 12, bone: "flick", rows: 7, sides: 8,
    },
    "high flick tip": {
      a: [[226, 344, 470], [205, 375, 460], [183, 397, 445], [160, 412, 426], [140, 420, 408], [123, 427, 392]],
      b: [[231, 346, 472], [217, 382, 464], [198, 412, 452], [170, 438, 434], [143, 442, 411], [123, 427, 392]],
      thick: 7.5, sink: 7, bone: "flick", paint: PAINT.tips, rows: 9, sides: 10,
    },
  };
  const ON_HER_LEFT = {
    "brow bang": {
      a: [[456, 222, 496], [474, 295, 538], [487, 340, 545], [499, 370, 549], [515, 400, 548], [540, 430, 541], [565, 460, 528], [594, 478, 498]],
      b: [[508, 224, 490], [558, 305, 510], [582, 360, 500], [594, 410, 490], [595, 440, 487], [594, 460, 487], [594, 470, 488], [594, 478, 490]],
      thick: 8.2, ridges: 1, bone: "bang",
    },
    "pinned lock": {
      a: [[578, 268, 484], [630, 350, 476], [650, 395, 458], [662, 420, 446], [675, 439, 434]],
      b: [[550, 300, 494], [606, 388, 482], [632, 421, 462], [654, 435, 447], [675, 439, 434]],
      thick: 6.1, sink: 20, bone: "lock", rows: 7, sides: 8,
    },
  };
  const FRINGE = {
    "fringe right": {
      a: [[370, 221, 490], [344, 300, 530], [336, 350, 534], [338, 392, 542], [347, 432, 548], [364, 462, 554], [387, 482, 560], [410, 490, 562]],
      b: [[408, 220, 502], [402, 300, 572], [396, 350, 590], [390, 400, 594], [390, 440, 586], [396, 464, 576], [403, 480, 568], [410, 490, 562]],
      thick: 9.5, ridges: 1, rows: 14,
    },
    "fringe left": {
      a: [[438, 220, 502], [446, 300, 570], [454, 350, 586], [459, 400, 588], [461, 440, 582], [466, 460, 576], [474, 468, 572], [482, 473, 570]],
      b: [[480, 222, 490], [495, 292, 530], [502, 340, 534], [501, 385, 542], [496, 420, 550], [491, 448, 560], [486, 464, 567], [482, 473, 570]],
      thick: 8.8, ridges: 1, rows: 14,
    },
    "fringe middle": {
      a: [[395, 218, 500], [378, 300, 570], [370, 350, 588], [370, 392, 592], [381, 436, 592], [402, 464, 590], [430, 483, 586], [456, 496, 582], [479, 496, 578]],
      b: [[467, 218, 500], [468, 300, 572], [463, 350, 590], [461, 400, 594], [462, 440, 592], [464, 462, 588], [468, 478, 584], [473, 489, 580], [479, 496, 578]],
      thick: 16.3, ridges: 3, rows: 16, sides: 18,
    },
  };

  function locks(m, all, side, flip) {
    for (const [name, { a, b, thick, bone = "bang", paint = PAINT.hair, ...rest }] of Object.entries(all))
      m.lock(`${name} ${side}`.trim(), placed(a).map(flip), placed(b).map(flip), thick, {
        paint, bones: bone === "bang" ? sway("bang", 0.35, 0.5) : sway(`${bone}${side}`, 0.3), ...rest,
      });
  }

  /* The green cross in her hair. */
  function pin(m) {
    const [at, up] = [[617, 392, 480], unit([0.6, -0.1, 0.79])];
    const on = (dx, dy) => add(at, [dx, dy, -(up[0] * dx + up[1] * dy) / up[2]]);
    const look = { wide: 9, high: 7, sides: 12, square: 0.55, round: 0.3, ends: 3, paint: PAINT.mint, bones: "head" };
    m.bar("pin", on(-24, 35), on(24, -34), up, { ...look, high: 8.5 });
    m.bar("pin", on(-18, -21), on(28, 23), up, look);
  }

  /* Each step is short, so that the page can draw a frame between two of them. */
  const steps = [
    face,
    hood,
    stitchHood,
    crosses,
    (m) => ears(m, "L", (p) => p),
    (m) => ears(m, "R", mirrored),
    curl,
    cap,
    (m) => locks(m, LOCKS, "R", (p) => p),
    (m) => locks(m, LOCKS, "L", mirrored),
    (m) => locks(m, ON_HER_RIGHT, "R", (p) => p),
    (m) => locks(m, ON_HER_LEFT, "L", (p) => p),
    (m) => locks(m, FRINGE, "", (p) => p),
    pin,
  ];

  return { PAINT, FACE, faceDepth, steps };
})();

/* Recodeing-chan's body: shirt, collar and buckle, overalls, boots, arms, cape and tail, and the bones that move
   her. Measured from her model sheet, like her head. */
window.boothChanBody = (() => {
  "use strict";
  const { mix, mixed, smooth, clamp, add, sub, unit, mirrored, line, loop, table, around, facing, mesher } =
    window.boothChanShapes;
  const { PAINT } = window.boothChanHead;
  const CENTRE = 420;

  // ---- Bones: name, parent and the place it turns around ----
  const TAIL = [[420, 962, 236], [468, 1006, 206], [532, 1048, 166], [598, 1063, 126], [652, 1038, 96], [680, 990, 82], [681, 958, 82]];
  const PAIRS = [
    ["ear", "head", [612, 205, 270]], ["earTip", "ear", [664, 122, 274]],
    ["lock", "head", [610, 380, 462]], ["flick", "head", [652, 418, 430]],
    ["arm", "chest", [536, 716, 384]], ["fore", "arm", [610, 736, 384]], ["hand", "fore", [706, 746, 384]],
    ["thigh", "hips", [510, 1000, 372]], ["foot", "thigh", [510, 1096, 372]],
    ["capeFront", "chest", [500, 684, 470]], ["capeFrontTip", "capeFront", [538, 722, 480]],
    ["capeSide", "chest", [546, 662, 392]], ["capeSideTip", "capeSide", [614, 680, 402]],
    ["capeBack", "chest", [528, 672, 290]], ["capeBackTip", "capeBack", [606, 768, 262]],
  ];
  const BONES = [
    ["root", null, [420, 1216, 385]], ["hips", "root", [420, 985, 376]], ["spine", "hips", [420, 900, 378]],
    ["chest", "spine", [420, 790, 380]], ["neck", "chest", [420, 676, 384]], ["head", "neck", [420, 634, 384]],
    ["curl1", "head", [437, 142, 448]], ["curl2", "curl1", [441, 78, 452]], ["curl3", "curl2", [392, 35, 414]],
    ["bang", "head", [420, 330, 560]],
    ["cape", "chest", [420, 690, 268]], ["capeTip", "cape", [420, 800, 226]],
    ...TAIL.slice(0, 5).map((p, i) => [`tail${i + 1}`, i ? `tail${i}` : "hips", p]),
    ...["L", "R"].flatMap((side) =>
      PAIRS.map(([name, parent, at]) => [
        name + side,
        PAIRS.some(([other]) => other === parent) ? parent + side : parent,
        side === "L" ? at : mirrored(at),
      ]),
    ),
  ];

  // ---- Overalls ----
  const OVERALLS = {
    z: 376,
    n: 2.35,
    wide: table([[780, 119], [800, 132], [830, 152], [870, 172], [900, 187], [940, 199], [975, 206], [1010, 208], [1040, 197], [1058, 176], [1068, 156]]),
    front: table([[780, 122], [850, 146], [900, 154], [950, 157], [1000, 155], [1040, 142], [1058, 122], [1068, 104]]),
    back: table([[780, 128], [850, 138], [900, 143], [950, 152], [1000, 160], [1040, 154], [1058, 136], [1068, 118]]),
  };
  /* The bib is high in front and falls away to the sides. */
  const BIB = table([[0, 785], [0.76, 785], [0.84, 797], [0.915, 832], [0.965, 866], [1, 890]]);
  const LEGS = 1068;

  const crease = (dx, y) => 46 * smooth(930, 1062, y) * Math.exp(-Math.abs(dx) / 17) + 14 * smooth(990, 1064, y) * Math.exp(-((dx / 46) ** 2));
  /** How deep the overalls are at a place seen from the front (or from behind, with `side` -1). */
  function overallsDepth(x, y, side = 1) {
    const dx = x - CENTRE;
    const [w, d] = [OVERALLS.wide(y), side > 0 ? OVERALLS.front(y) : OVERALLS.back(y)];
    const left = 1 - Math.min(1, Math.abs(dx / w) ** OVERALLS.n);
    return OVERALLS.z + side * (d * left ** (1 / OVERALLS.n) - crease(dx, y));
  }
  const overallsFacing = (x, y, side = 1) => {
    const d = (a, b) => overallsDepth(a, b, side);
    return unit([d(x - 3, y) - d(x + 3, y), d(x, y - 3) - d(x, y + 3), 6 * side].map((k, i) => (i < 2 ? k * side : k)));
  };
  /* More points where the legs meet. */
  const gather = (u) => u + 0.045 * Math.sin(u * Math.PI * 4);
  const legs = (p) => {
    const down = smooth(985, 1066, p[1]) * 0.85;
    const left = smooth(-14, 14, p[0] - CENTRE);
    const up = smooth(920, 790, p[1]);
    return [["hips", (1 - down) * (1 - up)], ["spine", up * (1 - smooth(850, 780, p[1]))], ["chest", up * smooth(850, 780, p[1])],
      ["thighL", down * left], ["thighR", down * (1 - left)]];
  };

  function overalls(m) {
    const ROWS = [-0.075, -0.03, 0, 0.03, 0.12, 0.24, 0.36, 0.47, 0.57, 0.66, 0.74, 0.81, 0.87, 0.92, 0.96, 1, 1.03];
    const rowAt = table(ROWS.map((r, i) => [i / (ROWS.length - 1), r]));
    const point = (u, v) => {
      const [a, r] = [gather(u) * Math.PI * 2, rowAt(v)];
      const top = Math.sin(a) > 0 ? BIB(Math.abs(Math.cos(a))) : 890;
      const y = r < 0 ? top - r * 160 : r > 1 ? LEGS - 6 : mix(top, LEGS, r);
      const inner = r < 0 ? 10 * smooth(0, 0.05, -r) : r > 1 ? 60 : 0;
      const edge = r >= 0 && r < 0.03 ? 1.5 : 0;
      const ring = [y, CENTRE, OVERALLS.wide(y) - inner - edge, OVERALLS.z, OVERALLS.front(y) - inner - edge, OVERALLS.back(y) - inner - edge, OVERALLS.n];
      const p = around(ring, a);
      const dent = crease(p[0] - CENTRE, y);
      return [p[0], p[1], p[2] - Math.sign(p[2] - OVERALLS.z) * Math.min(dent, Math.abs(p[2] - OVERALLS.z) * 0.8)];
    };
    m.grid("overalls", 72, ROWS.length - 1, point, { closed: true, paint: PAINT.cloth, bones: legs });
  }

  function trimmings(m) {
    [[333, 809], [507, 809]].forEach(([x, y]) => button(m, x, y));
    for (const side of [1, -1])
      for (const y of [965, 1004, 1040]) {
        const at = (d) => [CENTRE + side * (OVERALLS.wide(y + d) + 0.5), y + d, 366];
        m.bar("side stitch", at(-10), at(10), [side, 0, 0], { paint: PAINT.thread, bones: legs(at(0)) });
      }
    for (const [side, flip] of [["R", (p) => p], ["L", mirrored]]) turnUp(m, side, flip);
  }

  /* A pocket is a soft pad that follows the cloth under it, with a row of stitches inside its edge. */
  function pocket(m, name, outline, side, stitches, high = 6) {
    const edge = loop(outline);
    const n = outline.length;
    const middle = outline.reduce((s, p) => [s[0] + p[0] / n, s[1] + p[1] / n], [0, 0]);
    const on = ([x, y], up) => add([x, y, overallsDepth(x, y, side)], overallsFacing(x, y, side), up);
    const RIM = [[0, 1], [0.45, 1], [0.8, 1], [0.9, 1.1], [0.965, 1], [0.995, 0.6], [1, -0.4]];
    const rim = line(RIM);
    m.grid(name, 32, RIM.length - 1, (u, v) => {
      const [out, up] = rim(v);
      return on(mixed(middle, edge(u), out), up * high);
    }, { closed: true, paint: PAINT.cloth, bones: legs, look: [0, 0, side] });
    for (const [a, b] of stitches) {
      const up = overallsFacing(...mixed(a, b, 0.5), side);
      m.bar(`${name} stitch`, on(a, high), on(b, high), up, { wide: 3.6, high: 3, paint: PAINT.thread, bones: legs });
    }
  }

  function pockets(m) {
    const half = [[420, 850], [380, 850], [348, 850.5], [339, 856], [338, 880], [338.5, 910], [349, 936], [371, 953], [395, 959]];
    const front = [...half, [420, 960.5], ...half.slice(1).reverse().map(([x, y]) => [2 * CENTRE - x, y])];
    const seen = [[[352, 862], [352, 879]], [[351, 891], [352, 911]], [[358, 924], [372, 936]], [[381, 940], [396, 943.5]]];
    const other = seen.map((pair) => pair.map(([x, y]) => [2 * CENTRE - x, y]));
    pocket(m, "front pocket", front, 1, [...seen, [[409, 945], [431, 945]], ...other], 7);
    const back = [[72, 921], [94, 919.5], [117, 919], [140, 919.5], [162, 921], [165, 945], [164, 975], [155, 998], [137, 1012], [117, 1015], [97, 1012], [79, 998], [70, 975], [69, 945]];
    const around_ = [[[78, 933], [96, 932]], [[108, 932], [126, 932]], [[138, 932], [156, 933]], [[157, 946], [157, 961]], [[155, 973], [148, 988]], [[137, 1000], [123, 1004]], [[111, 1004], [97, 1000]], [[86, 988], [79, 973]], [[77, 961], [77, 946]]];
    for (const side of [1, -1]) {
      const at = ([x, y]) => [CENTRE + side * x, y];
      pocket(m, "back pocket", back.map(at), -1, around_.map((pair) => pair.map(at)));
    }
  }

  function straps(m) {
    const path = [[334, 818, 498], [336, 780, 498], [339, 735, 494], [342, 700, 489], [344, 672, 466], [344, 652, 400], [343, 662, 342], [341, 700, 290], [340, 770, 274], [342, 840, 258], [345, 905, 247]];
    for (const flip of [(p) => p, mirrored]) {
      const at = line(path.map(flip));
      m.tube("strap", at, () => [21.5, 6], {
        sides: 12, rows: 26, flat: [1, 0, 0], round: 0.4, paint: PAINT.cloth,
        bones: (p) => [["chest", smooth(880, 760, p[1])], ["spine", 1 - smooth(880, 760, p[1])]],
      });
    }
  }

  function button(m, x, y) {
    const up = unit([(x - CENTRE) * 0.0035, 0.02, 1]);
    const at = add([x, y, overallsDepth(x, y)], up, 13);
    const held = { bones: [["chest", 0.55], ["spine", 0.45]] };
    m.disc("button", at, up, [[0, 10], [10, 10], [15, 10.5], [20, 13], [24, 13], [27, 9], [27.5, 3], [25, -2]], { sides: 22, paint: PAINT.button, ...held });
    for (const k of [1, -1]) {
      const on = (d) => add(at, [d * 9, d * 9 * k, 0], 1).map((v, i) => (i === 2 ? v + 10 : v));
      m.bar("button thread", on(-1), on(1), up, { wide: 3.6, high: 3.2, paint: PAINT.tips, ...held });
    }
  }

  function turnUp(m, side, flip) {
    const [x, z] = [331, 362];
    const ring = (y, k) => [y, x, 84 - k, z, 118 - k, 116 - k, 2.7];
    const rings = [ring(1064, 26), ring(1059, 10), ring(1058, 4), ring(1062, 0), ring(1078, -1), ring(1093, 0), ring(1099, 4), ring(1100, 12), ring(1092, 22)];
    m.stack(`turn-up ${side}`, rings, {
      columns: 30, rows: 14, bend: flip, paint: PAINT.cloth,
      bones: [[`thigh${side}`, 0.7], [`foot${side}`, 0.3]],
    });
  }

  function boot(m, side, flip) {
    const [x, z] = [326, 375];
    const ring = (y, w, front, back, n = 2.7) => [y, x, w, z, front, back, n];
    const rings = [
      ring(1086, 40, 84, 84, 2.2), ring(1092, 56, 112, 100, 2.3), ring(1100, 70, 130, 113, 2.4), ring(1112, 81, 145, 125, 2.5), ring(1130, 88.5, 156, 134, 2.6),
      ring(1156, 92, 161, 139.5), ring(1178, 91.5, 159, 139.5), ring(1187, 90.5, 157, 138), ring(1190, 88, 153.5, 135), ring(1193, 90.5, 156.5, 138),
      ring(1204, 89.5, 154, 136.5), ring(1212, 85, 147, 130), ring(1216, 74, 134, 117), ring(1216, 0, 0.1, 0.1),
    ];
    m.stack(`boot ${side}`, rings, { columns: 32, rows: 22, bend: flip, paint: PAINT.boots, bones: `foot${side}` });
    const at = (dx) => {
      const a = Math.PI / 2 - dx / 118;
      return flip(around(ring(1156, 92, 161, 139.5), a));
    };
    for (const [from, to] of [[-52, -28], [-13, 14], [29, 53]]) {
      const [a, b] = [at(from), at(to)];
      m.bar("boot stitch", a, b, sub(mixed(a, b, 0.5), flip([x, 1156, z])), { wide: 3.4, high: 3.2, paint: PAINT.thread, bones: `foot${side}` });
    }
  }

  // ---- Shirt, collar and buckle ----
  const upTo = (p) => {
    const [chest, neck] = [smooth(900, 800, p[1]), smooth(700, 640, p[1])];
    return [["spine", 1 - chest], ["chest", chest * (1 - neck)], ["neck", chest * neck]];
  };
  function shirt(m) {
    const ring = (y, w, front, back) => [y, CENTRE, w, 378, front, back, 2.3];
    m.stack("shirt", [
      ring(640, 62, 62, 72), ring(655, 88, 82, 90), ring(690, 106, 103, 112), ring(730, 116, 111, 120), ring(785, 122, 116, 122),
      ring(835, 143, 131, 129), ring(880, 165, 142, 134), ring(925, 180, 146, 136),
    ], { columns: 32, rows: 14, paint: PAINT.shirt, bones: upTo });
    const ringOf = (half) => [...half, ...half.slice(1, -1).reverse().map(mirrored)];
    const collar = { sides: 12, rows: 40, paint: PAINT.shirt };
    const lower = [[420, 703, 474], [364, 690, 474], [306, 672, 444], [272, 664, 386], [284, 666, 312], [340, 678, 250], [420, 684, 222]];
    const upper = [[420, 676, 474], [368, 652, 468], [314, 640, 434], [288, 638, 382], [298, 642, 320], [348, 652, 270], [420, 656, 250]];
    const backward = (v) => 0.5 - 0.5 * Math.cos(v * Math.PI * 2);
    m.hoop("collar", ringOf(lower), (v) => 27 + 6 * backward(v), { ...collar, bones: [["chest", 0.7], ["neck", 0.3]] });
    m.hoop("collar roll", ringOf(upper), (v) => 23 + 3 * backward(v), { ...collar, bones: [["chest", 0.35], ["neck", 0.65]] });
    buckle(m);
  }

  function buckle(m) {
    const [w, h, r, z] = [31, 28.5, 9, 505];
    const at = (x, y) => [CENTRE + 6 + x, 692 + y, z + y * -0.16];
    const corner = (sx, sy) => [[w, h - r], [w - r * 0.3, h - r * 0.3], [w - r, h]].map(([x, y]) => at(sx * x, sy * y));
    const sides = [
      ...corner(1, 1), at(0, h), ...corner(-1, 1).reverse(), at(-w, 0),
      ...corner(-1, -1), at(0, -h), ...corner(1, -1).reverse(), at(w, 0),
    ];
    const held = { paint: PAINT.mint, bones: [["chest", 0.7], ["neck", 0.3]] };
    m.hoop("buckle", sides, () => [6, 6.8], { sides: 10, rows: 64, flat: [0, 0, 1], ...held });
    m.bar("buckle tongue", at(0, -h - 6), at(0, -h + 9), [0, -0.1, 1], { wide: 6, high: 9, sides: 10, ...held });
  }

  // ---- Arms ----
  /* The 1 in `blend` marks her arms: they don't get the shadow that her own hands cast. */
  const ARM = () => 1;
  function arm(m, side, flip) {
    const held = (p, u, v) => [[`arm${side}`, 1 - smooth(0.35, 0.75, v)], [`fore${side}`, smooth(0.35, 0.75, v)]];
    const at = (points) => line(points.map(flip));
    const turn = { sides: 18, flat: [0, 1, 0] };
    m.tube(`sleeve ${side}`, at([[322, 718, 384], [270, 726, 384], [215, 736, 384], [160, 743, 384]]), table([[0, 41], [0.5, 47], [1, 53]]), { ...turn, rows: 8, paint: PAINT.shirt, blend: ARM, bones: held });
    m.stack(`sleeve cuff ${side}`, [[134, 44], [124, 52], [121, 57], [126, 59.5], [146, 59], [166, 58], [172, 55], [170, 48], [160, 44]].map(([x, r]) => [x, 746, r, 384, r, r, 2]), {
      columns: 24, rows: 14, paint: PAINT.shirt, blend: ARM, bones: `fore${side}`,
      bend: ([y, x, z]) => flip([x, y, z]),
    });
    const bones = `hand${side}`;
    m.stack(`hand ${side}`, [[20, 0], [24, 21], [36, 39], [56, 54], [80, 59.5], [104, 57], [124, 50], [136, 40]].map(([x, r]) => [x, 747, r, 384, r * 1.02, r * 1.02, 2.1]), {
      columns: 24, rows: 16, paint: PAINT.hand, blend: ARM, bones, bend: ([y, x, z]) => flip([x, y, z]),
    });
    const thumb = [[-1, 0], [-0.93, 0.36], [-0.7, 0.72], [-0.3, 0.96], [0.1, 1], [0.5, 0.87], [0.85, 0.52], [1, 0]];
    m.stack(`thumb ${side}`, thumb.map(([k, r]) => [99 + k * 38, 773 - k * 6, 30 * r, 420, 30 * r, 30 * r, 2]), {
      columns: 16, rows: 10, paint: PAINT.hand, blend: ARM, bones, bend: ([y, x, z]) => flip([x, y, z]),
    });
  }

  // ---- Cape ----
  /* From her right front edge round the back to her left one: the neck, the middle and the hem. */
  const NECK = [[352, 690, 482], [338, 676, 474], [322, 664, 458], [304, 654, 430], [292, 648, 396], [290, 647, 360], [300, 650, 324], [326, 658, 294], [368, 668, 270], [420, 672, 260]];
  const MIDDLE = [[326, 720, 490], [310, 714, 489], [288, 708, 480], [256, 698, 460], [222, 682, 420], [210, 674, 368], [220, 690, 322], [258, 728, 284], [330, 774, 250], [420, 792, 234]];
  const HEM = [
    [316, 754, 480], [300, 760, 480], [276, 765, 476], [244, 765, 466], [207, 751, 450], [174, 718, 422],
    [156, 682, 372], [157, 730, 318], [178, 803, 272], [234, 865, 238], [320, 908, 210], [420, 928, 194],
  ];
  const CAPE = { thick: 4.6, hem: 0.965 };
  const whole = (half) => line([...half, ...half.slice(0, -1).reverse().map(mirrored)]);
  const [neckline, waist, hem] = [NECK, MIDDLE, HEM].map(whole);
  /** The cape without its thickness: `u` runs around her, `v` from the neck to the hem. */
  const cloth = (u, v) => line([neckline(u), waist(u), hem(u)])(v);

  const CHAINS = [["capeFront", "R", 0.02], ["capeSide", "R", 0.24], ["capeBack", "R", 0.4], ["cape", "", 0.5], ["capeBack", "L", 0.6], ["capeSide", "L", 0.76], ["capeFront", "L", 0.98]];
  function capeBones(u, v) {
    const i = clamp(CHAINS.findLastIndex(([, , at]) => at <= u), 0, CHAINS.length - 2);
    const t = smooth(CHAINS[i][2], CHAINS[i + 1][2], u);
    const [loose, tip] = [smooth(0.06, 0.5, v), smooth(0.5, 1, v) * 0.75];
    return [
      ["chest", 1 - loose],
      ...[[CHAINS[i], 1 - t], [CHAINS[i + 1], t]].flatMap(([[name, side], w]) => [
        [name + side, w * loose * (1 - tip)],
        [`${name}Tip${side}`, w * loose * tip],
      ]),
    ];
  }

  function cape(m) {
    const ACROSS = 18;
    const OUTSIDE = 9;
    /* Around the cut edge of the cloth: down the outside, round the hem and up the inside. */
    const strip = (t) => {
      const k = t * ACROSS;
      if (k <= OUTSIDE) return [k / OUTSIDE, 1];
      if (k <= OUTSIDE + 2) return [1, 1 - (k - OUTSIDE)];
      return [1 - (k - OUTSIDE - 2) / (ACROSS - OUTSIDE - 2), -1];
    };
    const outward = (u, v) => facing(cloth, clamp(u, 0.012, 0.988), clamp(v, 0.03, 0.97), 0.012);
    const sign = outward(0.5, 0.5)[2] < 0 ? 1 : -1; // behind her, the outside looks back
    const point = (t, w) => {
      const [v, side] = strip(t);
      const past = Math.min(1, Math.min(w, 1 - w) / 0.02);
      const u = clamp((w - 0.02) / 0.96);
      const thick = CAPE.thick * side * Math.sqrt(1 - (1 - past) ** 2);
      return add(cloth(u, v), outward(u, v), thick * sign);
    };
    m.grid("cape", ACROSS, 56, point, {
      closed: true, paint: PAINT.mint,
      bones: (p, t, w) => capeBones(clamp((w - 0.02) / 0.96), strip(t)[0]),
    });
    stitchCape(m, (u, v) => add(cloth(u, v), outward(u, v), CAPE.thick * sign), (u, v) => outward(u, v).map((k) => k * sign));
  }

  function stitchCape(m, on, up) {
    const [STEP, HALF, INSET] = [45, 14, 0.88];
    const spots = [[0, 0]];
    let [far, last] = [0, on(0, INSET)];
    for (let u = 0.002; u <= 1; u += 0.002) {
      const p = on(u, INSET);
      far += Math.hypot(...sub(p, last));
      last = p;
      spots.push([far, u]);
    }
    const where = table(spots);
    const count = Math.floor(far / STEP);
    const start = (far - (count - 1) * STEP) / 2;
    for (let k = 0; k < count; k++) {
      const [a, b] = [where(start + k * STEP - HALF), where(start + k * STEP + HALF)];
      const u = (a + b) / 2;
      m.bar("cape stitch", on(a, INSET), on(b, INSET), up(u, INSET), { paint: PAINT.thread, bones: capeBones(u, INSET) });
    }
  }

  function tail(m) {
    const size = table([[0, 26], [0.12, 30], [0.5, 34], [0.85, 36.5], [1, 33]]);
    m.tube("tail", line(TAIL), size, {
      sides: 18, rows: 24, flat: [0, 0, 1], round: 0.52, paint: PAINT.tail,
      bones: (p, u, v) => {
        const k = clamp(v * 1.12 - 0.06) * 5;
        const i = Math.min(4, Math.floor(k));
        const t = smooth(0.2, 1, k - i);
        return i < 4 ? [[`tail${i + 1}`, 1 - t], [`tail${i + 2}`, t]] : "tail5";
      },
    });
  }

  const steps = [
    shirt,
    overalls,
    pockets,
    straps,
    trimmings,
    ...[["R", (p) => p], ["L", mirrored]].flatMap(([side, flip]) => [(m) => boot(m, side, flip), (m) => arm(m, side, flip)]),
    cape,
    tail,
  ];

  return { BONES, steps, start: (fine) => mesher(BONES, fine) };
})();

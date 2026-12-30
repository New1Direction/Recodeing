/* How Recodeing-chan moves: her bones, a spring in everything soft on her, and the poses she can take.
   Angles are in radians: x leans forward, y turns to her left and z leans to her right. */
window.boothChanRig = (() => {
  "use strict";
  const { TALL, MIDDLE, clamp, mix, smooth, add, sub, dot, cross, unit } = window.boothChanShapes;
  const spot = ([x, y, z]) => [(x - MIDDLE.x) / TALL, (MIDDLE.y - y) / TALL, (z - MIDDLE.z) / TALL];
  const { BONES } = window.boothChanBody;
  const bones = BONES.map(([name, parent, at]) => ({
    name,
    parent: BONES.findIndex(([other]) => other === parent),
    rest: spot(at),
  }));
  const placeOf = new Map(bones.map(({ name }, i) => [name, i]));

  // ---- Turning things ----
  const STILL = [0, 0, 0, 1];
  const times = (a, b) => [
    a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
    a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
    a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
    a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
  ];
  const turned = (q, v) => {
    const t = cross(q, v).map((k) => 2 * k);
    return add(add(v, t, q[3]), cross(q, t));
  };
  function turnOf([x, y, z]) {
    const [sx, cx, sy, cy, sz, cz] = [x, y, z].flatMap((a) => [Math.sin(a / 2), Math.cos(a / 2)]);
    return times(times([0, sy, 0, cy], [sx, 0, 0, cx]), [0, 0, sz, cz]);
  }
  /** The shortest turn that brings one direction onto another. */
  function turnTo(a, b) {
    const c = cross(a, b);
    const w = 1 + dot(a, b);
    if (w < 0.0001) return STILL;
    const l = Math.hypot(...c, w);
    return [...c.map((k) => k / l), w / l];
  }

  // ---- What is soft ----
  /* Bone: the next point it points at, how stiff its spring is, how soon it calms down, and how far it may swing. */
  const both = (name, [tip, ...rest]) => {
    const mirror = (t) => (typeof t === "string" ? `${t}R` : [2 * MIDDLE.x - t[0], t[1], t[2]]);
    return { [`${name}L`]: [typeof tip === "string" ? `${tip}L` : tip, ...rest], [`${name}R`]: [mirror(tip), ...rest] };
  };
  const SOFT = {
    curl1: ["curl2", 520, 0.2, 0.012],
    curl2: ["curl3", 330, 0.18, 0.026],
    curl3: [[318, 61, 356], 220, 0.16, 0.034],
    bang: [[463, 496, 578], 420, 0.3, 0.012],
    ...both("ear", ["earTip", 760, 0.34, 0.016]),
    ...both("earTip", [[674, 66, 270], 420, 0.26, 0.022]),
    ...both("lock", [[549, 660, 464], 300, 0.24, 0.026]),
    ...both("flick", [[752, 538, 344], 340, 0.2, 0.02]),
    cape: ["capeTip", 230, 0.32, 0.03],
    capeTip: [[420, 928, 194], 130, 0.26, 0.05],
    ...both("capeFront", ["capeFrontTip", 300, 0.34, 0.012]),
    ...both("capeFrontTip", [[556, 760, 480], 190, 0.28, 0.02]),
    ...both("capeSide", ["capeSideTip", 260, 0.34, 0.016]),
    ...both("capeSideTip", [[684, 700, 380], 160, 0.28, 0.034]),
    ...both("capeBack", ["capeBackTip", 230, 0.32, 0.026]),
    ...both("capeBackTip", [[640, 838, 252], 130, 0.26, 0.046]),
    tail1: ["tail2", 260, 0.4, 0.016],
    tail2: ["tail3", 210, 0.36, 0.026],
    tail3: ["tail4", 165, 0.32, 0.038],
    tail4: ["tail5", 130, 0.28, 0.05],
    tail5: [[681, 935, 82], 100, 0.24, 0.06],
  };
  const soft = bones.map(({ name, rest }) => {
    if (!SOFT[name]) return null;
    const [tip, stiff, calm, reach] = SOFT[name];
    const to = typeof tip === "string" ? bones[placeOf.get(tip)].rest : spot(tip);
    return { arm: sub(to, rest), long: Math.hypot(...sub(to, rest)), speed: Math.sqrt(stiff), calm, reach };
  });

  /* Moves a weight on a spring for a while, exactly, so a slow frame can't make it fly off. */
  function swing(weight, target, { speed, calm, reach }, dt) {
    const quick = speed * Math.sqrt(1 - calm * calm);
    const fade = Math.exp(-calm * speed * dt);
    const [c, s] = [Math.cos(quick * dt), Math.sin(quick * dt)];
    const off = sub(weight.at, target);
    const push = off.map((o, i) => (weight.speed[i] + calm * speed * o) / quick);
    const next = off.map((o, i) => fade * (o * c + push[i] * s));
    weight.speed = off.map((o, i) => -calm * speed * next[i] + fade * quick * (push[i] * c - o * s));
    const far = Math.hypot(...next);
    if (far > reach) weight.speed = weight.speed.map((v) => v * 0.8);
    weight.at = add(target, next, far > reach ? reach / far : 1);
  }

  // ---- Poses ----
  /* The angles for her left side; her right side is the mirror image. */
  const pair = (name, [x, y, z]) => ({ [`${name}L`]: [x, y, z], [`${name}R`]: [x, -y, -z] });
  const REST = {
    ...pair("arm", [-0.1, -0.06, -0.98]),
    ...pair("fore", [0, -0.42, 0.06]),
    ...pair("hand", [0, -0.12, 0]),
    ...pair("capeSide", [0, 0, -0.62]),
    ...pair("capeSideTip", [0, 0, -0.34]),
    ...pair("capeFront", [0, 0, -0.16]),
    ...pair("capeFrontTip", [0, 0, -0.1]),
    ...pair("capeBack", [0, 0, -0.1]),
    ...pair("capeBackTip", [0, 0, 0]),
  };
  const POSES = {
    wave: {
      armR: [0, 0.62, -0.5],
      foreR: [0, 0.2, -0.5],
      handR: [0, 0, -0.2],
      capeSideR: [0, 0.1, 0.16],
      capeSideTipR: [0, 0, 0.1],
      head: [0, 0, 0.09],
    },
    cheer: {
      ...pair("arm", [0, -0.5, 0.46]),
      ...pair("fore", [0, -0.24, 0.5]),
      ...pair("capeSide", [0, -0.1, -0.06]),
      ...pair("capeSideTip", [0, 0, -0.04]),
      head: [-0.1, 0, 0],
    },
    sulk: {
      ...pair("ear", [-0.32, 0, -0.5]),
      ...pair("earTip", [-0.1, 0, -0.3]),
      ...pair("arm", [-0.55, -0.1, -0.95]),
      ...pair("fore", [0, -0.9, 0]),
      head: [0.2, 0, 0],
      chest: [0.06, 0, 0],
      tail1: [-0.35, 0, 0],
      tail3: [0, 0, 0.3],
    },
    sit: {
      ...pair("thigh", [-1.36, -0.16, 0.05]),
      ...pair("arm", [-0.7, -0.16, -0.92]),
      ...pair("fore", [0, -0.7, 0]),
      spine: [0.05, 0, 0],
      tail1: [0.5, 0, 0],
      tail2: [0.12, 0, 0],
    },
    sleep: {
      head: [0.24, 0.1, 0.13],
      neck: [0.1, 0, 0.03],
      chest: [0.05, 0, 0],
      ...pair("ear", [-0.1, 0, -0.24]),
      ...pair("earTip", [0, 0, -0.14]),
      tail3: [0, 0, 0.16],
    },
    listen: { ...pair("ear", [0.16, 0, 0.1]), ...pair("earTip", [0.06, 0, 0.05]), head: [0, 0.34, -0.1] },
    look: { head: [-0.3, 0, 0], neck: [-0.1, 0, 0], ...pair("ear", [0.1, 0, 0.04]) },
    float: {
      ...pair("arm", [-0.2, -0.3, 0.12]),
      ...pair("fore", [0, -0.3, 0.3]),
      ...pair("capeSide", [0, 0, 0.16]),
      ...pair("capeSideTip", [0, 0, 0.24]),
      ...pair("capeFront", [-0.2, 0, 0.1]),
      ...pair("capeFrontTip", [-0.2, 0, 0.1]),
      ...pair("capeBack", [0.42, 0, 0.24]),
      ...pair("capeBackTip", [0.3, 0, 0.2]),
      cape: [0.5, 0, 0],
      capeTip: [0.4, 0, 0],
      tail1: [0.4, 0, 0],
      tail2: [0.3, 0, 0],
      thighL: [0.2, 0, 0.05],
      thighR: [-0.12, 0, -0.05],
      ...pair("ear", [0.05, 0, 0.1]),
      ...pair("lock", [0, 0, 0.13]),
      ...pair("flick", [0, 0, 0.16]),
      head: [-0.12, 0, 0],
    },
  };
  const SEAT = -0.083; // how far she comes down to sit

  /** Mixes poses into one. `acts` lists [name, how much]. `extra` is added on top. */
  function mixed(acts, extra = {}) {
    const all = { ...REST };
    for (const [name, much] of acts) {
      if (much <= 0) continue;
      for (const [bone, to] of Object.entries(POSES[name])) {
        const from = all[bone] || [0, 0, 0];
        all[bone] = from.map((v, i) => mix(v, to[i], much));
      }
    }
    for (const [bone, more] of Object.entries(extra)) all[bone] = add(all[bone] || [0, 0, 0], more);
    return all;
  }

  /** What never stops while she is awake: breath, a tail that sways and ears that twitch. */
  function life(t, salt = 0, calm = 1) {
    const breath = Math.sin(t * 1.85 + salt);
    const sway = (delay, much) => Math.sin(t * 1.15 + salt * 2 - delay) * much * calm;
    const beat = (every, at) => {
      const k = ((((t + salt * 3.1) % every) + every) % every) - at;
      return k > 0 && k < 0.3 ? Math.sin((k / 0.3) * Math.PI * 2) * (1 - k / 0.3) : 0;
    };
    return {
      spine: [breath * 0.008, 0, 0],
      chest: [breath * 0.014, 0, 0],
      neck: [-breath * 0.01, 0, 0],
      head: [-breath * 0.008, 0, sway(0.6, 0.018)],
      armL: [0, 0, breath * 0.022],
      armR: [0, 0, -breath * 0.022],
      earL: [0, 0, beat(6.7, 2.2) * -0.2],
      earR: [0, 0, beat(8.3, 5.1) * 0.2],
      tail1: [0, sway(0, 0.12), 0],
      tail2: [0, sway(0.5, 0.14), sway(0.5, 0.05)],
      tail3: [0, sway(1, 0.16), sway(1, 0.08)],
      tail4: [0, sway(1.5, 0.14), sway(1.5, 0.12)],
      tail5: [0, sway(2, 0.1), sway(2, 0.16)],
    };
  }

  const PALM = 342 / TALL; // from the middle of her body to the middle of a hand
  const HANDS = ["handL", "handR"].map((name, i) => ({
    bone: placeOf.get(name),
    palm: [i ? -PALM : PALM, 469 / TALL, -1 / TALL],
  }));

  /**
   * One figure with its own springs. `pose` places every bone. The graphics card needs `rows`, three rows of four
   * numbers for each bone, and `hands`, where the middles of her hands are.
   */
  function figure() {
    const now = bones.map(({ rest }) => ({ at: rest, turn: STILL }));
    const weights = soft.map(() => null);
    const rows = new Float32Array(bones.length * 12);
    rows.per = 4;
    const hands = new Float32Array(6);
    hands.per = 3;
    const me = { rise: 0 }; // how far her boots are off the ground

    /* A soft bone follows its weight. The weight follows the pose. */
    function follow(i, bone, dt, wind) {
      const { arm, long } = soft[i];
      const target = add(add(bone.at, turned(bone.turn, arm)), wind, soft[i].reach * 0.8);
      if (!weights[i] || dt > 0.4) weights[i] = { at: target, speed: [0, 0, 0] };
      else swing(weights[i], target, soft[i], dt);
      const [from, to] = [turned(bone.turn, arm).map((v) => v / long), unit(sub(weights[i].at, bone.at))];
      return times(turnTo(from, to), bone.turn);
    }

    /** `angles` for the bones, `root` = { at, turn, squash } for all of her, `wind` pulls at everything soft. */
    function pose(angles, { at = [0, 0, 0], turn = [0, 0, 0], squash = 1 } = {}, dt = 1, wind = [0, 0, 0]) {
      const wide = 1 / Math.sqrt(squash);
      me.rise = at[1];
      bones.forEach(({ name, parent, rest }, i) => {
        const own = angles[name] ? turnOf(angles[name]) : STILL;
        const bone = now[i];
        if (parent < 0) Object.assign(bone, { at: add(rest, at), turn: turnOf(turn) });
        else {
          const [up, step] = [now[parent], sub(rest, bones[parent].rest)];
          Object.assign(bone, {
            at: add(up.at, turned(up.turn, [step[0] * wide, step[1] * squash, step[2] * wide])),
            turn: times(up.turn, own),
          });
          if (soft[i]) bone.turn = follow(i, bone, dt, wind);
        }
        write(i, bone, rest, wide, squash);
      });
      HANDS.forEach(({ bone, palm }, i) =>
        hands.set(add(now[bone].at, turned(now[bone].turn, sub(palm, bones[bone].rest))), i * 3),
      );
      return rows;
    }

    /* The bone's matrix, moved so that it turns around its own place. */
    function write(i, { at, turn }, rest, wide, squash) {
      const axes = [
        [wide, 0, 0],
        [0, squash, 0],
        [0, 0, wide],
      ].map((a) => turned(turn, a));
      for (let r = 0; r < 3; r++) {
        const row = axes.map((a) => a[r]);
        rows.set([...row, at[r] - dot(row, rest)], i * 12 + r * 4);
      }
    }

    return Object.assign(me, { pose, rows, hands, now });
  }

  return { bones, figure, mixed, life, POSES, REST, SEAT, clamp, smooth };
})();

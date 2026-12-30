/* What Recodeing-chan does, on the shelf beside the phone. She turns to whoever is looking, blinks, falls asleep
   when nobody comes by, and minds what happens to the agent. In the row of booths every worker has one of her.
   booth-chan-rig.js knows how she moves. */
(function () {
  "use strict";
  const { booth, boothMath, boothChanRig: rig } = window;
  if (!booth || !boothMath || !rig) return;

  const PLACE = { x: -0.17, z: -0.23, size: 0.3 };
  const PHONE = Math.atan2(0.387, 0.043); // which way it stands from her
  const HOP = { ms: 460, high: 0.15, crouch: 0.2, land: 0.8 }; // high: in her own heights
  const TURN = { most: 2.7, slack: 0.5, head: 0.62 }; // radians
  const BLINK = { shut: 70, opens: 190, least: 1800, spread: 4200 };
  const GLANCE = { least: 1400, spread: 3600, wide: 5 };
  const WAVE_MS = 1700;
  const SMILE_MS = 2100;
  const SULK_MS = 1500;
  const LISTEN_MS = 1500;
  const DUCK_MS = 620;
  const SLEEPS_AFTER = 24000;
  const LONG_AGO = -1e6;
  const FLOOR = 0.07; // the water stands on this
  const DRAFT = 0.07; // how deep she sits in it
  const QUICK = { wave: 9, cheer: 11, sulk: 7, sit: 5, sleep: 3, listen: 8, look: 4, float: 4 };

  const { state, shelf } = booth;
  const { clamp, mix, smooth } = boothMath;
  const near = (angle) => Math.atan2(Math.sin(angle), Math.cos(angle));

  // ---- One of her ----

  const person = (seat) => ({
    seat,
    figure: rig.figure(),
    acts: Object.fromEntries(Object.keys(QUICK).map((name) => [name, 0])),
    head: [0, 0],
    from: 0,
    to: 0,
    turnedAt: LONG_AGO,
    hopAt: LONG_AGO,
    hops: 1,
    wavedAt: LONG_AGO,
    cheeredAt: LONG_AGO,
    sulkedAt: LONG_AGO,
    heardAt: LONG_AGO,
    heeds: PHONE,
    duckedAt: LONG_AGO,
    blinksAt: 2600 + seat * 900,
    glance: { at: 0, x: 0, y: 0 },
    smile: 0,
    was: "waiting",
  });
  const people = [person(0)];
  const [she] = people;
  let seenAt = 0;

  const isAsleep = (now) => now - seenAt > SLEEPS_AFTER;
  const hop = (now, hops = 1, who = she) => Object.assign(who, { hopAt: now, hops });
  const since = (then, ms, now) => clamp((now - then) / ms);
  /* Rises fast, stays, and falls again. */
  const swell = (t) => (t >= 1 ? 0 : smooth(0, 0.14, t) * (1 - smooth(0.8, 1, t)));

  /** Somebody moved, scrolled or typed. */
  function wake(now) {
    if (isAsleep(now)) hop(now);
    seenAt = now;
  }
  function cheer(now, hops) {
    wake(now);
    hop(now, hops);
    she[hops > 1 ? "cheeredAt" : "wavedAt"] = now;
  }
  const sulk = (now) => Object.assign(she, { sulkedAt: now });
  const listen = (now) => Object.assign(she, { heardAt: now, heeds: PHONE });
  /** Something flies that way. Without an angle she looks at the visitor. */
  const watch = (now, angle) => Object.assign(she, { heardAt: now, heeds: angle });
  const duck = (now) => Object.assign(she, { duckedAt: now });

  /* One jump: she ducks, flies and lands. Gives how high she is and how flat. */
  function jump(t) {
    if (t <= 0 || t >= 1) return { up: 0, squash: 1 };
    if (t < HOP.crouch) return { up: 0, squash: 1 - 0.1 * Math.sin((t / HOP.crouch) * Math.PI * 0.5) };
    if (t > HOP.land) return { up: 0, squash: 1 - 0.09 * Math.sin(((t - HOP.land) / (1 - HOP.land)) * Math.PI) };
    const k = (t - HOP.crouch) / (HOP.land - HOP.crouch);
    return { up: 4 * k * (1 - k), squash: 1 + 0.07 * (1 - k) - 0.05 * smooth(0, 0.3, 0.3 - k) };
  }

  /* She turns in one hop, and only when the visitor has walked far enough around her. */
  function turned(who, now, want, isStill) {
    if (isStill) return { yaw: want, up: 0, squash: 1, isMoving: false };
    const t = since(who.turnedAt, HOP.ms, now);
    if (t < 1) return { yaw: mix(who.from, who.to, smooth(0.1, 0.85, t)), ...jump(t), isMoving: true };
    if (Math.abs(want - who.to) > TURN.slack) Object.assign(who, { from: who.to, to: want, turnedAt: now });
    return { yaw: who.to, up: 0, squash: 1, isMoving: false };
  }

  /* How far her eyes are open, from 0 to 1. */
  function lids(who, now) {
    const t = now - who.blinksAt;
    if (t > BLINK.opens) {
      const isDouble = Math.random() < 0.16;
      who.blinksAt = now + (isDouble ? 60 : BLINK.least + Math.random() * BLINK.spread);
    }
    if (t < 0) return 1;
    return t < BLINK.shut ? 1 - smooth(0, BLINK.shut, t) : smooth(BLINK.shut, BLINK.opens, t);
  }

  /* Now and then her eyes wander off a little. */
  function wander(who, now) {
    if (now < who.glance.at) return who.glance;
    const isAway = Math.random() < 0.45;
    who.glance = {
      at: now + GLANCE.least + Math.random() * GLANCE.spread,
      x: isAway ? (Math.random() - 0.5) * 2 * GLANCE.wide : 0,
      y: isAway ? (Math.random() - 0.5) * GLANCE.wide : 0,
    };
    return who.glance;
  }

  // ---- What each of them wants to do ----

  function wishes(who, now, scene) {
    const { spin, lift, isStill } = scene;
    if (isStill) return {};
    const sleep = who === she && isAsleep(now) ? 1 : 0;
    const wet = who.seat === 0 && state.water[0] && state.water[0][0] > shelf ? 0.35 : 0;
    return {
      sleep,
      sit: sleep || (who.was === "failed" ? 1 : 0),
      wave: swell(since(who.wavedAt, WAVE_MS, now)),
      cheer: swell(since(who.cheeredAt, WAVE_MS, now)),
      sulk: Math.max(
        swell(since(who.sulkedAt, SULK_MS, now)),
        0.6 * swell(since(who.duckedAt, DUCK_MS, now)),
        who.was === "failed" ? 0.85 : 0,
      ),
      listen: swell(since(who.heardAt, LISTEN_MS, now)),
      look: smooth(0.12, 0.4, lift) * 0.8,
      float: Math.max(spin, wet),
    };
  }

  /* The workers in the row: one of her in each booth, doing what her worker does. */
  function mind(now, crew) {
    if (!crew) {
      she.was = "waiting";
      return [she];
    }
    crew.forEach((is, seat) => {
      people[seat] = people[seat] || person(seat);
      const who = people[seat];
      if (is === who.was) return;
      if (is === "merged") Object.assign(who, { cheeredAt: now, hopAt: now, hops: 2 });
      if (is === "merging") hop(now, 1, who);
      who.was = is;
    });
    return people.slice(0, crew.length);
  }

  /* The small movements on top of a pose: her arms wave, and a worker taps at the keys. */
  function extras(who, now, t, head) {
    const { wave, cheer: joy, sleep, float: drift } = who.acts;
    const beat = Math.sin(now * 0.0115);
    const taps = who.was === "working" ? 1 : 0;
    const life = rig.life(t, who.seat * 1.7, 1 - sleep * 0.6);
    const tap = (delay) => -0.5 - 0.22 * Math.max(0, Math.sin(now * 0.013 + delay));
    return {
      ...life,
      neck: [life.neck[0] + head[1] * 0.3, head[0] * 0.3, 0],
      head: [life.head[0] + head[1] * 0.7 + sleep * 0.05 * Math.sin(now * 0.0013), head[0] * 0.7, life.head[2]],
      armL: [taps * tap(0), 0, life.armL[2] - joy * beat * 0.12],
      armR: [taps * tap(2.6), 0, life.armR[2] + joy * beat * 0.12],
      foreR: [0, 0, wave * beat * 0.3],
      foreL: [0, 0, 0],
      handR: [0, 0, wave * beat * 0.24],
      thighL: [drift * 0.12 * Math.sin(now * 0.0031), 0, 0],
      thighR: [-drift * 0.12 * Math.sin(now * 0.0031), 0, 0],
    };
  }

  /* Her eyes go first and her head follows. */
  function gaze(who, now, dt, yaw, { az, pointer, isStill }) {
    const isWorking = who.was === "working";
    const to = isWorking ? PHONE : who.heeds === null ? az : who.heeds;
    const there = clamp(near(to - yaw), -TURN.head, TURN.head);
    const toVisitor = clamp(near(az - yaw), -TURN.head, TURN.head) * 0.8 + pointer.x * 0.24;
    const heard = Math.max(who.acts.listen, isWorking ? 1 : 0);
    const want = [mix(toVisitor, there, heard) * (1 - who.acts.sleep), pointer.y * 0.13 * (1 - heard)];
    const part = isStill ? 1 : 1 - Math.exp(-dt * 6.5);
    who.head = who.head.map((v, i) => mix(v, want[i], part));
    const away = isStill || who.acts.sleep > 0.5 ? { x: 0, y: 0 } : wander(who, now);
    return [clamp((want[0] - who.head[0]) * 26 + pointer.x * 4 + away.x, -9, 9), clamp(pointer.y * 5 + away.y, -6, 7)];
  }

  function place(who, now, dt, scene) {
    const { isStill, spin, az } = scene;
    const wants = wishes(who, now, scene);
    for (const [name, speed] of Object.entries(QUICK))
      who.acts[name] = isStill ? wants[name] || 0 : mix(who.acts[name], wants[name] || 0, 1 - Math.exp(-dt * speed));
    const { acts } = who;
    const facing = who.was === "working" ? PHONE * 0.6 : clamp(near(az) * 0.94, -TURN.most, TURN.most);
    const turn = turned(who, now, facing, isStill);
    const hopping = isStill ? 1 : since(who.hopAt, HOP.ms * who.hops, now);
    const leap = hopping < 1 ? jump((hopping * who.hops) % 1) : { up: 0, squash: 1 };
    const [gazeX, gazeY] = gaze(who, now, dt, turn.yaw, scene);
    const low = isStill ? 0 : swell(since(who.duckedAt, DUCK_MS, now));
    const t = isStill ? 0 : now / 1000;
    const level = who.seat === 0 && state.water[0] ? state.water[0][0] : 0;
    const swim = Math.max(0, FLOOR + level - DRAFT - shelf);
    const bob = swim > 0 ? Math.sin(t * 1.7) * 0.012 : 0;
    const rise =
      Math.max(turn.up, leap.up) * HOP.high + acts.sit * rig.SEAT + spin * (0.13 + 0.02 * Math.sin(t * 2.3)) + bob;
    const roll = swim > 0 ? Math.sin(t * 1.3) * 0.05 : spin * Math.sin(t * 1.9) * 0.07;
    who.figure.pose(
      rig.mixed(Object.entries(acts), isStill ? {} : extras(who, now, t, who.head)),
      {
        at: [0, rise, 0],
        turn: [0, turn.yaw, roll],
        squash: Math.min(turn.squash, 1) * leap.squash * (1 - 0.13 * low),
      },
      isStill ? 1 : dt,
      [0, spin * 1.1 - scene.rate * 0.12, 0],
    );
    const happy = Math.max(acts.wave, acts.cheer) > 0.25 || who.was === "merged" ? 1 : 0;
    who.smile = isStill ? 0 : mix(who.smile, happy, 1 - Math.exp(-dt * 16));
    const open = isStill ? 1 : lids(who, now) * (1 - acts.sleep) * (1 - 0.36 * acts.sulk);
    return {
      isMoving:
        turn.isMoving ||
        hopping < 1 ||
        spin > 0 ||
        Object.entries(acts).some(([k, v]) => Math.abs(v - (wants[k] || 0)) > 0.02),
      chan: {
        seat: who.seat,
        at: [PLACE.x, shelf + swim, PLACE.z, PLACE.size],
        figure: who.figure,
        eyes: [gazeX, gazeY - acts.look * 7 + acts.sulk * 5, open, open],
        mood: [
          who.smile,
          acts.look * 6 + who.smile * 5 - acts.sulk * 6,
          Math.max(acts.look, spin) * 0.7,
          0.4 + who.smile * 0.35,
        ],
      },
    };
  }

  /**
   * Puts them where they belong in this frame. `scene` has the angle the camera looks from (`az`), the `pointer`,
   * how far the roof is up (`lift`), how much time runs back (`spin`), how fast the rain falls (`rate`), what the
   * workers do (`crew`), and `isStill`. Says whether somebody is still moving.
   */
  function move(now, dt, scene) {
    const placed = mind(now, scene.crew).map((who) => place(who, now, dt, scene));
    state.chans = placed.map(({ chan }) => chan);
    return placed.some(({ isMoving }) => isMoving) || now - she.wavedAt < SMILE_MS || now - she.cheeredAt < SMILE_MS;
  }

  window.boothChan = { move, wake, hop, sulk, cheer, listen, watch, duck, isAsleep };
})();

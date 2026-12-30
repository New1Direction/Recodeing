/* Walks the visitor around the booth. The scroll moves the camera and the rain: stop, and the drops hang in
   the air; scroll back up, and they rise. booth-acts.js acts out what the visitor does on the way. */
(function () {
  "use strict";
  const win = window;
  const doc = win.document;
  const root = doc.documentElement;
  const {
    booth,
    boothMath,
    boothShots: shots,
    boothMist: mist,
    boothChan: chan,
    boothPace: pace,
    boothActs: acts,
    boothKeys: keys,
    boothCards: cards,
  } = win;
  const { boothSound: sound } = win; // some browsers have none
  if (!booth || !boothMath || !shots || !mist || !chan || !pace || !acts || !cards) {
    root.classList.add("no-scene");
    return;
  }

  const { state, canvas } = booth;
  const { clamp, mix, smooth } = boothMath;
  const calm = win.matchMedia("(prefers-reduced-motion: reduce)");
  const coarse = win.matchMedia("(pointer: coarse)");
  const film = doc.getElementById("film");
  const part = (dt, speed) => (calm.matches ? 1 : 1 - Math.exp(-dt * speed));
  win.boothWalk = acts.api;

  // ---- One frame ----

  const OPENING_MS = 2300; // the rain falls by itself at first, and then it waits for you
  const FLUTTER = { from: 700, step: 70, light: [0.55, 1, 0.3, 0.85, 0.5, 1] };
  const REST = 0.006; // it never stands quite still
  const FASTEST = 2.2;
  const JUMP = 6; // screens: from here on the camera goes straight there
  const STEADY_AFTER = 1500;
  const REWIND = 1.7; // how fast the rain goes back up
  const STEADY = 0.4; // how fast it sounds where nothing moves

  const pointer = { x: 0, y: 0, wantX: 0, wantY: 0 };
  const rain = { rate: 1, time: 40 };
  const view = Object.fromEntries(shots.keys.map((key) => [key, 0]));
  let startedAt = 0;
  let last = 0;
  let scrolled = 0;
  let followed = 0;
  let skipped = 0;
  let isStopped = false;

  function letItRain(dt, now, moved, { spin, dark }) {
    if (calm.matches) {
      state.rate = 0;
      return;
    }
    const { height } = shots.size();
    const opening = 1 - smooth(OPENING_MS * 0.45, OPENING_MS, now - startedAt);
    const scroll = clamp((moved / height / Math.max(dt, 0.004)) * 0.95, -FASTEST, FASTEST);
    const want = (scroll + spin * REWIND + opening + REST) * (1 - dark);
    rain.rate = mix(rain.rate, want, part(dt, Math.abs(want) > Math.abs(rain.rate) ? 11 : 3.6));
    rain.time += rain.rate * dt;
    state.time = rain.time;
    state.rate = rain.rate;
  }

  /* The lamp flutters once, a moment after the page opens. */
  function lampLight(now) {
    const step = Math.floor((now - startedAt - FLUTTER.from) / FLUTTER.step);
    return calm.matches || step < 0 || step >= FLUTTER.light.length ? 1 : FLUTTER.light[step];
  }

  /* Moves the camera towards its view. Gives how far it still moved. */
  function walk(dt, want) {
    // The phone has to stay exactly under the video and the receipt, so there the camera doesn't trail behind.
    const follow = mix(part(dt, 8.5), 1, smooth(0.35, 0.97, want.pin));
    let change = 0;
    shots.keys.forEach((key) => {
      const next = mix(view[key], want[key], follow);
      change = Math.max(change, Math.abs(next - view[key]));
      view[key] = next;
    });
    pointer.x = mix(pointer.x, pointer.wantX, part(dt, 5));
    pointer.y = mix(pointer.y, pointer.wantY, part(dt, 5));
    const loose = calm.matches ? 0 : 1 - smooth(0.1, 0.8, view.pin);
    const { lean } = acts.leanOver(dt, view.probe);
    Object.assign(state.shot, {
      az: view.az + pointer.x * 0.05 * loose + lean,
      el: view.el + pointer.y * 0.02 * loose,
      dist: view.dist,
      at: [view.x, view.y, view.z],
      sx: view.sx,
      sy: view.sy,
    });
    booth.aim();
    return Math.max(change, Math.abs(pointer.x - pointer.wantX) * 0.05);
  }

  /* The rain sounds as fast as it falls, and duller from inside the booth. */
  function beHeard(now, dark) {
    if (!sound) return;
    const { az, el, dist, at } = state.shot;
    const flat = dist * Math.cos(el);
    const away = Math.hypot(at[0] + flat * Math.sin(az), at[2] + flat * Math.cos(az));
    sound.follow(now, { rate: calm.matches ? STEADY : rain.rate, away, dark });
  }

  /* What Recodeing-chan has to know about the scene. */
  const sceneFor = ({ spin, crew }) => ({
    az: state.shot.az,
    pointer,
    lift: view.lift,
    rate: calm.matches ? 0 : rain.rate,
    spin: Math.max(0, -spin) * view.undo,
    crew,
    isStill: calm.matches,
  });

  /* At rest a picture is drawn only now and then, and hardly ever while she sleeps. */
  function isDue(isBusy, now) {
    if (isBusy) skipped = 0;
    else skipped++;
    return isBusy || (!calm.matches && skipped % (chan.isAsleep(now) ? 6 : 3) === 0);
  }

  function follow(dt, now) {
    const { height } = shots.size();
    const y = win.scrollY;
    const moved = y - scrolled;
    scrolled = y;
    if (Math.abs(moved) > 1) chan.wake(now);
    const isJump = calm.matches || Math.abs(y - followed) > height * JUMP;
    followed = isJump ? y : mix(followed, y, part(dt, 12));
    return { moved, y: mix(followed, y, smooth(0.35, 0.97, view.pin)) };
  }

  function frame(now) {
    if (isStopped) return;
    win.requestAnimationFrame(frame);
    const gap = now - last;
    const dt = clamp(gap / 1000, 0.001, 0.05);
    last = now;
    state.isStill = calm.matches;
    const { moved, y } = follow(dt, now);
    const place = shots.at(y, calm.matches);
    const change = walk(dt, place.view);
    const act = acts.play(dt, now, { view, near: place.near, middle: place.middle });
    state.lamp = view.lamp * lampLight(now) * act.lamp;
    letItRain(dt, now, moved, act);
    beHeard(now, act.dark);
    if (chan.move(now, dt, sceneFor(act))) acts.stir(50);
    cards.fade();
    if (film) film.style.opacity = String(Math.max(0.001, smooth(0.988, 0.998, view.film))); // once it lies exactly on the screen
    const isMoving = Math.abs(rain.rate) > 0.03 && !calm.matches;
    const isBusy = acts.isBusy(now) || isMoving || change > 0.0004 || Math.abs(y - scrolled) > 0.5;
    const wasBusy = skipped === 0;
    if (!isDue(isBusy, now)) return;
    state.now = calm.matches ? 0 : now / 1000;
    booth.resize(pace.scale());
    booth.draw();
    if (isBusy && wasBusy && now - startedAt > STEADY_AFTER) pace.watch(gap);
  }

  // ---- What the pointer meets ----

  const PHONE = { x: 0.165, y: 1.08, z: -0.2, size: 0.34 };
  const REACH = 26; // px, for small things far away

  /* Whether a spot on the screen is on something in the booth. */
  function isOn([x, y, z], size, spot) {
    const at = booth.project([x, y, z]);
    if (!at) return false;
    const reach = Math.max(REACH, (size * 1.15 * shots.size().height) / at.w);
    return Math.hypot(at.x - spot.x, at.y - spot.y) < reach;
  }
  function under(spot) {
    const [she] = state.chans;
    if (she && isOn([she.at[0], she.at[1] + she.at[3] * 0.55, she.at[2]], she.at[3], spot)) return "chan";
    return isOn([PHONE.x, PHONE.y, PHONE.z], PHONE.size, spot) ? "phone" : "";
  }

  /* Tap her, and she waves. Answer the phone while it rings, and you have allowed it. Its keys can be pressed. */
  function tap(spot) {
    const key = keys.at(spot);
    const what = key < 0 ? under(spot) : "phone";
    if (what === "chan") return acts.api.cheer();
    if (what !== "phone") return undefined;
    const allow = doc.getElementById("ask-allow");
    const isRinging = view.ask > 0.8 && allow && !allow.disabled;
    if (key >= 0) acts.api.dial(key, !isRinging);
    if (isRinging) return allow.click();
    return key < 0 ? acts.api.jingle() : undefined;
  }

  /* What lies over the scene keeps its taps. The gaps between the words and the tools are open to the booth. */
  const CARDS =
    "header, footer, .hero-copy, .stay > *, .copy-block > :not(.stay), .copy-block:not(.parted), .slip, .away";
  const isCovered = (el) =>
    el && el.closest && el.closest(`a, button, input, label, summary, video, pre, code, ${CARDS}`);

  function onPointer(e) {
    const now = win.performance.now();
    const { width, height } = shots.size();
    chan.wake(now);
    if (!coarse.matches) {
      const spot = { x: e.clientX, y: e.clientY };
      const isFree = !isCovered(e.target);
      const key = isFree ? keys.at(spot) : -1;
      Object.assign(pointer, { wantX: (e.clientX / width) * 2 - 1, wantY: (e.clientY / height) * 2 - 1 });
      root.classList.toggle("can-tap", isFree && (key >= 0 || Boolean(under(spot))));
      if (keys.hover(key)) acts.stir(0);
    }
    if (mist.wipe(e.clientX, e.clientY, now)) acts.stir(mist.lasts);
  }

  // ---- Start and stop ----

  function giveUp() {
    if (isStopped) return;
    isStopped = true;
    root.classList.remove("scene-on");
    root.classList.add("no-scene");
    canvas.hidden = true;
    if (film) film.style.opacity = "";
    win.boothWalk = null;
    win.dispatchEvent(new win.Event("boothgone")); // landing-machines.js draws the towers then
  }

  function look() {
    shots.measure();
    cards.find();
    acts.stir(0);
  }

  function showHint() {
    const hint = doc.getElementById("hint");
    if (!hint || calm.matches) return;
    win.setTimeout(() => hint.classList.toggle("is-shown", win.scrollY < 40), OPENING_MS);
    win.addEventListener("scroll", () => hint.classList.remove("is-shown"), { once: true, passive: true });
  }

  function listen() {
    win.addEventListener("resize", look);
    new win.ResizeObserver(look).observe(doc.body);
    calm.addEventListener("change", look);
    win.addEventListener("pointermove", onPointer, { passive: true });
    win.addEventListener("keydown", () => chan.wake(win.performance.now()));
    // An iPhone reports a tap on plain ground only to a part of the page, not to the window.
    const ground = (coarse.matches && doc.querySelector("main")) || win;
    ground.addEventListener("click", (e) => {
      if (!isCovered(e.target) && win.boothWalk) tap({ x: e.clientX, y: e.clientY });
    });
    // Zoomed in, a finger moves the page every way instead of wiping the glass.
    const lens = win.visualViewport;
    if (lens) lens.addEventListener("resize", () => root.classList.toggle("is-zoomed", lens.scale > 1.01));
  }

  async function begin() {
    shots.measure();
    if (!shots.isReady() || !(await pace.trial())) giveUp();
    if (isStopped) return;
    scrolled = followed = win.scrollY;
    Object.assign(view, shots.at(scrolled, calm.matches).view);
    listen();
    win.requestAnimationFrame((now) => {
      startedAt = last = now;
      chan.wake(now);
      frame(now);
      root.classList.add("scene-on");
      if (sound) sound.offer();
      showHint();
    });
  }

  canvas.addEventListener("webglcontextlost", giveUp);
  booth.prepared.then(begin).catch((error) => {
    win.console.warn("The booth can't be drawn here:", error.message);
    giveUp();
  });
})();

/* The sound. It's off until the visitor turns it on. Time is the scroll here, so the rain is heard as it is seen: it
   slows down and gets deeper, it stands still, and when it goes back up it plays backwards. */
(function () {
  "use strict";
  const win = window;
  const doc = win.document;
  const { boothMath } = win;
  const button = doc.getElementById("sound");
  const Context = win.AudioContext || win.webkitAudioContext;
  if (!boothMath || !button || !Context || !win.Worker) return;

  const { mix, smooth } = boothMath;
  const LOUD = 0.8;
  const LIMIT = { threshold: -12, knee: 6, ratio: 8, attack: 0.003, release: 0.15 }; // so that a bell in the rain never hurts
  const FADE = { in: 0.5, out: 0.08 }; // seconds
  const FADED = 700; // ms: by then nothing is left to hear
  const EVERY = 40; // ms between two changes
  const HUSH = 0.16; // what is left of the rain when it hangs in the air
  const SLOWEST = 0.42;
  const PITCH = { still: 520, near: 1500, open: 11000 }; // Hz: above this the rain isn't heard
  const HUM = { loud: 0.05, near: 1.3 }; // meters
  const LOOPS = ["falls", "rises", "hum"];
  const KEYS = 12;

  let desk = null; // what plays, once there is something to play
  let isOn = false;
  let changedAt = 0;
  let stopping = 0;

  // ---- The desk ----

  function bufferOf(ctx, ears) {
    const buffer = ctx.createBuffer(ears.length, ears[0].length, ctx.sampleRate);
    ears.forEach((ear, i) => buffer.copyToChannel(ear, i));
    return buffer;
  }

  /* Something that plays round and round, with its own speed and volume. */
  function loop(ctx, buffer, to) {
    const source = ctx.createBufferSource();
    const gain = ctx.createGain();
    Object.assign(source, { buffer, loop: true });
    gain.gain.value = 0;
    source.connect(gain).connect(to);
    source.start();
    return { speed: source.playbackRate, loud: gain.gain };
  }

  /* The noises are made in a worker, and each can be heard as soon as it is there. */
  function build() {
    const ctx = new Context();
    const out = ctx.createGain();
    const wall = ctx.createBiquadFilter(); // the glass between you and the rain
    const maker = new win.Worker("booth-noises.js");
    out.gain.value = 0;
    wall.type = "lowpass";
    wall.frequency.value = PITCH.still;
    wall.connect(out);
    out.connect(new win.DynamicsCompressorNode(ctx, LIMIT)).connect(ctx.destination);
    const made = { ctx, out, wall, loops: {}, once: {} };
    maker.onmessage = ({ data: { name, ears } }) => {
      const buffer = bufferOf(ctx, ears);
      if (LOOPS.includes(name)) made.loops[name] = loop(ctx, buffer, name === "hum" ? out : wall);
      else made.once[name] = buffer;
    };
    maker.onerror = giveUp;
    maker.postMessage(ctx.sampleRate);
    return made;
  }

  const set = (param, value, soon = 0.07) => param.setTargetAtTime(value, desk.ctx.currentTime, soon);

  // ---- What the page tells it ----

  /** Follows the scene. `rate` is how fast the rain falls, `away` how far the booth is, and `dark` whether its lamp is out. */
  function follow(now, { rate, away, dark }) {
    if (!isOn || !desk || now - changedAt < EVERY) return;
    changedAt = now;
    const { falls, rises, hum } = desk.loops;
    const speed = Math.abs(rate);
    const flow = smooth(0, 0.85, speed);
    const loud = mix(HUSH, 1, flow) * (1 - dark);
    const pace = mix(SLOWEST, 1, flow) + 0.08 * Math.max(0, speed - 1);
    const isRising = rate < -0.02;
    if (falls) set(falls.loud, isRising ? 0 : loud);
    if (rises) set(rises.loud, isRising ? loud : 0);
    for (const rain of [falls, rises]) if (rain) set(rain.speed, pace);
    if (hum) set(hum.loud, (HUM.loud * (1 - dark)) / (1 + (away / HUM.near) ** 2));
    set(desk.wall.frequency, mix(PITCH.still, mix(PITCH.near, PITCH.open, smooth(0.8, 5, away)), flow));
  }

  /** Plays something once, after so many milliseconds. */
  function play(name, after = 0) {
    if (!isOn || !desk || !desk.once[name]) return;
    const source = desk.ctx.createBufferSource();
    source.buffer = desk.once[name];
    source.connect(desk.out);
    source.start(desk.ctx.currentTime + after / 1000);
  }

  // ---- On and off ----

  function giveUp(error) {
    win.console.warn("There is no sound here:", error.message);
    isOn = false;
    button.hidden = true;
  }

  function turn() {
    isOn = !isOn;
    button.setAttribute("aria-pressed", String(isOn));
    try {
      desk = desk || build();
      win.clearTimeout(stopping);
      if (isOn) desk.ctx.resume();
      else stopping = win.setTimeout(() => desk.ctx.suspend(), FADED);
      set(desk.out.gain, isOn ? LOUD : 0, isOn ? FADE.in : FADE.out);
    } catch (error) {
      giveUp(error);
    }
  }

  /* A page nobody looks at is silent. */
  function hush() {
    if (!desk) return;
    if (doc.hidden) desk.ctx.suspend();
    else if (isOn) desk.ctx.resume();
  }

  function listen() {
    button.addEventListener("click", turn);
    doc.addEventListener("visibilitychange", hush);
    doc.addEventListener("click", (e) => {
      if (e.target.closest && e.target.closest("button, summary")) play("key");
    });
    const typed = doc.getElementById("probe-input");
    if (typed) typed.addEventListener("input", (e) => e.data && play(`key ${e.data.charCodeAt(0) % KEYS}`));
    win.addEventListener("boothgone", () => {
      if (isOn) turn();
      button.hidden = true;
    });
  }

  listen();
  win.boothSound = {
    follow,
    play,
    /** Shows the button, once there is something to hear. */
    offer() {
      button.hidden = false;
    },
  };
})();

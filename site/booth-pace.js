/* How big the scene is drawn. A slower machine gets a smaller picture, chosen before the first frame and
   checked while the page is used. A machine that can't keep up at all keeps the still picture instead. */
(function () {
  "use strict";
  const win = window;
  const booth = win.booth;
  if (!booth) return;

  const LEVELS = [1, 0.8, 0.64, 0.5];
  const MOST = 1.5; // drawn pixels for each CSS pixel
  const WANTED_MS = 13; // for one picture
  const SLOW_MS = 21; // between two pictures
  const PAUSE_MS = 400; // longer than this is a pause, not a slow picture
  const SAMPLE = 24;
  const STRIKES = 2;
  const GAIN = 1.15;
  const TRIAL = { scale: 0.2, hopeless: 70, tries: 3 };

  const pace = { level: 0, gaps: [], seen: [], strikes: 0, isSettled: false, first: 0 };
  const scale = () => Math.min(win.devicePixelRatio || 1, MOST) * LEVELS[pace.level];
  const middle = (numbers) => [...numbers].sort((a, b) => a - b)[numbers.length >> 1];

  /** Takes the time since the last picture. Too slow for a while: draw smaller. If that changes nothing,
      something else holds the pictures back, such as a power saver, and the bigger size returns. */
  function watch(gap) {
    if (pace.isSettled || gap > PAUSE_MS) return;
    pace.gaps = [...pace.gaps, gap];
    if (pace.gaps.length < SAMPLE) return;
    const usual = middle(pace.gaps);
    const isSlow = usual > SLOW_MS;
    pace.gaps = [];
    pace.strikes = isSlow ? pace.strikes + 1 : 0;
    if (pace.strikes < STRIKES) return;
    pace.strikes = 0;
    pace.seen[pace.level] = usual;
    if (pace.level < LEVELS.length - 1) {
      pace.level++;
      return;
    }
    const best = Math.min(...pace.seen.filter(Boolean));
    pace.level = pace.seen.findIndex((ms) => ms && ms <= best * GAIN);
    pace.isSettled = true;
  }

  /* Draws a picture and waits for the graphics card to finish it. */
  function timed() {
    const gl = booth.canvas.getContext("webgl2");
    const start = win.performance.now();
    booth.draw();
    gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(4));
    return win.performance.now() - start;
  }

  /** Tries a few pictures, small ones first, and picks a size. Gives false when this machine can't draw the scene. */
  async function trial() {
    booth.resize(TRIAL.scale);
    timed(); // the first one also prepares everything
    await booth.rest();
    if (Math.min(timed(), timed()) > TRIAL.hopeless) return false;
    await booth.rest();
    booth.resize(scale());
    timed();
    pace.first = Infinity;
    // Another program can slow one picture down, so the fastest counts.
    for (let i = 0; i < TRIAL.tries && pace.first > WANTED_MS; i++) {
      await booth.rest();
      pace.first = Math.min(pace.first, timed());
    }
    const fits = LEVELS.findIndex((level) => pace.first * level * level <= WANTED_MS);
    pace.level = fits < 0 ? LEVELS.length - 1 : fits;
    return true;
  }

  win.boothPace = {
    scale,
    watch,
    trial,
    /** What was chosen here and why, for a look from the browser's console. */
    report: () => ({ level: pace.level, first: pace.first, seen: [...pace.seen], isSettled: pace.isSettled }),
  };
})();

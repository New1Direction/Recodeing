/* The recording: it plays while it is in view, the list under it jumps to each part, and its controls lie on the edge
   of the phone's screen, where they stay visible. Without scripts the browser's own controls are there. */
(function () {
  "use strict";
  const win = window;
  const doc = win.document;
  if (!doc || typeof doc.querySelectorAll !== "function") return;
  const byId = (id) => doc.getElementById(id);
  const film = byId("film");
  const chapters = [...doc.querySelectorAll("#chapters button")];
  if (!film || !chapters.length) return;

  const LENGTH = 39.92; // seconds, for as long as the browser hasn't read it yet
  const NEARLY = 0.05;
  const starts = chapters.map((button) => Number(button.dataset.at));
  const lasts = () => film.duration || LENGTH;
  const clock = (seconds) => `0:${String(Math.round(seconds)).padStart(2, "0")}`;
  const play = () => film.play().catch(() => {}); // a browser may refuse to start by itself; the button is right there

  function jump(seconds) {
    film.currentTime = seconds;
  }

  function markChapter() {
    const now = starts.filter((start) => start <= film.currentTime + NEARLY).length - 1;
    chapters.forEach((button, i) => {
      if (i === now && film.currentTime > 0) button.setAttribute("aria-current", "true");
      else button.removeAttribute("aria-current");
    });
  }

  // ---- The controls ----

  /* The whole screen brings the browser's controls back. An iPhone has only its own player for that. */
  const enter = film.requestFullscreen || film.webkitRequestFullscreen || film.webkitEnterFullscreen;
  const isFull = () => (doc.fullscreenElement || doc.webkitFullscreenElement) === film;

  /* A notch in the line for each part of the recording. */
  function notch(line) {
    starts.slice(1).forEach((start) => {
      const mark = doc.createElement("i");
      mark.style.left = `${(start / lasts()) * 100}%`;
      line.before(mark);
    });
  }

  function startControls() {
    const [bar, button, line, time, full] = ["film-bar", "film-play", "film-at", "film-now", "film-full"].map(byId);
    if (!bar || !button || !line || !time || !full) return;

    const show = () => {
      const now = film.currentTime;
      line.value = String(now);
      line.style.setProperty("--at", `${(now / lasts()) * 100}%`);
      line.setAttribute("aria-valuetext", `${clock(now)} of ${clock(lasts())}`);
      time.textContent = clock(now);
    };
    const run = () => {
      show();
      if (!film.paused && !film.ended) win.requestAnimationFrame(run);
    };
    const name = () => {
      const isOn = !film.paused && !film.ended;
      bar.classList.toggle("is-on", isOn);
      button.setAttribute("aria-label", isOn ? "Pause" : film.ended ? "Play again" : "Play");
    };
    const toggle = () => (film.paused || film.ended ? play() : film.pause());

    film.controls = false;
    notch(line);
    button.addEventListener("click", toggle);
    film.addEventListener("click", () => film.controls || toggle());
    line.addEventListener("input", () => jump(Number(line.value)));
    ["play", "pause", "ended"].forEach((type) => film.addEventListener(type, name));
    film.addEventListener("play", run);
    ["seeked", "timeupdate", "loadedmetadata"].forEach((type) => film.addEventListener(type, show));
    full.hidden = !enter;
    full.addEventListener("click", () => {
      const opening = enter.call(film);
      if (opening) opening.catch(() => {}); // whoever says no keeps the small one
    });
    ["fullscreenchange", "webkitfullscreenchange"].forEach((type) =>
      doc.addEventListener(type, () => {
        film.controls = isFull();
      }),
    );
  }

  // ---- By itself ----

  /* It has no sound, so it starts by itself when it comes into view and waits when it is out of it. Whoever stops
     it, or asked for less motion, is left alone. */
  function playInView() {
    if (!win.IntersectionObserver || !win.matchMedia) return;
    if (win.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    let isSeen = false,
      isStopped = false;
    film.muted = true;
    film.addEventListener("pause", () => {
      isStopped = isSeen && !film.ended;
    });
    film.addEventListener("play", () => {
      isStopped = false;
    });
    new win.IntersectionObserver(
      ([entry]) => {
        isSeen = entry.isIntersecting;
        if (!isSeen) film.pause();
        else if (!isStopped && !film.ended) play();
      },
      { threshold: 0.7 },
    ).observe(film);
    const near = new win.IntersectionObserver(
      ([entry]) => {
        if (!entry.isIntersecting) return;
        film.preload = "auto"; // the phone needs its first picture
        near.disconnect();
      },
      { rootMargin: "150% 0%" },
    );
    near.observe(film);
  }

  chapters.forEach((button, i) =>
    button.addEventListener("click", () => {
      jump(starts[i]);
      play();
    }),
  );
  ["timeupdate", "seeked"].forEach((type) => film.addEventListener(type, markChapter));
  startControls();
  playInView();
})();

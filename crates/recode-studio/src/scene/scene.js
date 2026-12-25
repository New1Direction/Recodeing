(() => {
  const root = document.documentElement;
  const asked = new URLSearchParams(location.search);
  const less = matchMedia("(prefers-reduced-motion: reduce)");
  const track = document.getElementById("track");
  const clamp = (value) => Math.min(1, Math.max(0, value));
  const smooth = (value) => value * value * (3 - 2 * value);
  const scenes = [...track.querySelectorAll(".scene")].map((element) => ({
    element,
    words: element.querySelector(".words"),
    clear: element.classList.contains("clear"),
    wipe: element.classList.contains("wipe"),
    start: Number(element.dataset.start),
    length: Number(element.dataset.length),
    layers: [...element.querySelectorAll(".layer:not(.still)")].map((layer) => ({
      layer,
      from: layer.dataset.from.split(" ").map(Number),
      to: layer.dataset.to.split(" ").map(Number),
      reach: reach(layer),
    })),
  }));
  const world = [...track.querySelectorAll(".world .layer")].map((layer) => ({
    layer,
    poses: layer.dataset.poses.split("|").map((pose) => pose.split(" ").map(Number)),
    reach: reach(layer),
  }));
  const bar = track.querySelector(".bar");
  function reach(layer) {
    return layer.classList.contains("front") ? 1 : layer.classList.contains("middle") ? 0.5 : 0.2;
  }
  const held = asked.has("p") ? clamp(Number(asked.get("p")) || 0) : null;
  const pointer = { x: 0, y: 0 };
  // How much of a scene is spent handing over to the next one, at its end.
  const HAND = 0.1;
  // And how much its words take to come and to go. They are gone before the next scene shows.
  // Short, because whoever stops scrolling in the middle of it cannot read them.
  const WORDS = 0.04;

  function place(layer, [x, y, scale, turn, opacity], reach) {
    layer.style.transform =
      `translate3d(${x + pointer.x * reach}%, ${y + pointer.y * reach}%, 0) rotate(${turn}deg) scale(${scale})`;
    layer.style.opacity = opacity;
  }
  const between = (from, to, q) => from.map((value, at) => value + (to[at] - value) * q);

  // The world is at a scene's own pose in the middle of that scene, and eases to the next. Behind
  // a scene that hides it, it waits and then moves on unseen.
  const keys = scenes.flatMap(({ start, length, clear }, index) => {
    if (clear) return [[start + length * (index === 0 ? 0.2 : index === scenes.length - 1 ? 0.6 : 0.45), index]];
    const after = scenes.findIndex((scene, at) => at > index && scene.clear);
    const before = scenes.findLastIndex((scene, at) => at < index && scene.clear);
    const [last, next] = [before < 0 ? after : before, after < 0 ? before : after];
    return last < 0 ? [] : [[start, last], [start + length * (1 - HAND), next]];
  });
  function drawWorld(p) {
    if (!keys.length) return;
    const at = keys.findIndex(([when]) => when > p);
    const [to, from] = [keys.at(at), keys[Math.max((at < 0 ? keys.length : at) - 1, 0)]];
    const q = to[0] > from[0] ? smooth(clamp((p - from[0]) / (to[0] - from[0]))) : 0;
    // Pictures change over while one scene hands over to the next. Were they to fade for as long as
    // the camera moves, two seasons would lie on each other for most of the way.
    const change = to[1] === from[1] + 1 ? smooth(arrived(to[1], p)) : q;
    for (const { layer, poses, reach } of world) {
      const [a, b] = [poses[from[1]], poses[to[1]]];
      const pose = between(a, b, q);
      pose[4] = a[4] + (b[4] - a[4]) * change;
      place(layer, pose, reach);
    }
  }

  // How far a scene has come in, 0 to 1. It is all there when its own stretch begins.
  function arrived(index, p) {
    if (index === 0) return 1;
    const hand = HAND * Math.min(scenes[index].length, scenes[index - 1].length);
    return clamp((p - scenes[index].start + hand) / hand);
  }

  // Everything on stage follows from `p` alone.
  function draw(p) {
    drawWorld(p);
    scenes.forEach((scene, index) => {
      const last = index === scenes.length - 1;
      const before = arrived(index, p);
      const over = last ? 0 : arrived(index + 1, p);
      const painted = before > 0 && over < 1;
      scene.element.classList.toggle("painted", painted);
      const on = before >= 0.5 && over < 0.5;
      scene.element.classList.toggle("on", on);
      if (on && bar) bar.style.setProperty("--bar", getComputedStyle(scene.element).getPropertyValue("--ink"));
      // Where the world shows, nothing covers the scene before, so it goes out itself: it fades,
      // or a wipe takes it away along the same edge that brings the next one.
      const next = scenes[index + 1];
      const out = next?.clear && !next.wipe ? 1 - smooth(over) : 1;
      scene.element.style.opacity = !painted ? 0 : scene.wipe ? out : smooth(before) * out;
      const top = scene.wipe ? (1 - smooth(before)) * 100 : 0;
      const bottom = next?.wipe ? smooth(over) * 100 : 0;
      scene.element.style.clipPath = top || bottom ? `inset(${top}% 0 ${bottom}% 0)` : "";
      if (!painted) return;
      const q = clamp((p - scene.start) / scene.length);
      for (const { layer, from, to, reach } of scene.layers) place(layer, between(from, to, q), reach);
      const enter = index === 0 ? 1 : smooth(clamp(q / WORDS));
      const leave = last ? 0 : smooth(clamp((q - (1 - HAND - WORDS)) / WORDS));
      scene.words.style.opacity = enter * (1 - leave);
      scene.words.style.transform = `translate3d(0, ${(1 - enter) * 28 - leave * 28}px, 0)`;
    });
  }

  const progress = () => {
    if (held !== null) return held;
    const box = track.getBoundingClientRect();
    const room = box.height - innerHeight;
    return room > 0 ? clamp(-box.top / room) : 0;
  };
  let waiting = false;
  function ask() {
    if (waiting || !root.classList.contains("moving")) return;
    waiting = true;
    requestAnimationFrame(() => {
      waiting = false;
      draw(progress());
    });
  }
  function jump(scene) {
    const box = track.getBoundingClientRect();
    const middle = scene.start + scene.length * (scene.start === 0 ? 0 : 0.4);
    scrollTo({ top: scrollY + box.top + middle * (box.height - innerHeight) });
  }
  const sceneOf = (node) => scenes.find((scene) => scene.element.contains(node));

  function choose() {
    const moving = !less.matches && asked.get("motion") !== "off";
    root.classList.toggle("moving", moving);
    if (moving) return draw(progress());
    for (const { element, words, layers } of scenes) {
      element.style.opacity = "";
      element.style.clipPath = "";
      words.removeAttribute("style");
      layers.forEach(({ layer }) => layer.style.removeProperty("transform"));
      layers.forEach(({ layer }) => layer.style.removeProperty("opacity"));
    }
  }

  less.addEventListener("change", choose);
  addEventListener("scroll", ask, { passive: true });
  addEventListener("resize", ask);
  document.addEventListener("focusin", (event) => {
    const scene = sceneOf(event.target);
    if (scene && root.classList.contains("moving") && !scene.element.classList.contains("on")) jump(scene);
  });
  document.addEventListener("click", (event) => {
    const link = event.target.closest('a[href^="#"]');
    const scene = link && scenes.find((one) => "#" + one.element.id === link.getAttribute("href"));
    if (!scene || !root.classList.contains("moving")) return;
    event.preventDefault();
    jump(scene);
  });
  if (document.body.hasAttribute("data-pointer") && held === null && matchMedia("(pointer: fine)").matches) {
    addEventListener("pointermove", (event) => {
      if (less.matches) return;
      pointer.x = (0.5 - event.clientX / innerWidth) * 1.6;
      pointer.y = (0.5 - event.clientY / innerHeight) * 1.6;
      ask();
    }, { passive: true });
  }
  choose();
  const start = scenes.find((scene) => "#" + scene.element.id === location.hash);
  if (start && root.classList.contains("moving")) jump(start);
  Promise.allSettled([...document.images].map((image) => image.decode())).then(() => {
    choose();
    requestAnimationFrame(() => (root.dataset.ready = "true"));
  });
})();

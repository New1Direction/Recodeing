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
    start: Number(element.dataset.start),
    length: Number(element.dataset.length),
    layers: [...element.querySelectorAll(".layer")].map((layer) => ({
      layer,
      from: layer.dataset.from.split(" ").map(Number),
      to: layer.dataset.to.split(" ").map(Number),
      reach: layer.classList.contains("front") ? 1 : layer.classList.contains("middle") ? 0.5 : 0.2,
    })),
  }));
  const held = asked.has("p") ? clamp(Number(asked.get("p")) || 0) : null;
  const pointer = { x: 0, y: 0 };
  // How much of a scene is spent handing over to the next one.
  const HAND = 0.16;

  // Everything on stage follows from `p` alone.
  function draw(p) {
    scenes.forEach((scene, index) => {
      const last = index === scenes.length - 1;
      const hand = HAND * scene.length;
      const before = index === 0 ? 1 : clamp((p - scene.start + hand) / hand);
      const over = last ? 0 : clamp((p - scene.start - scene.length) / (hand || 1));
      const painted = before > 0 && over < 1;
      scene.element.classList.toggle("painted", painted);
      scene.element.classList.toggle("on", p >= scene.start - hand / 2 && (last || p < scene.start + scene.length - hand / 2));
      scene.element.style.opacity = painted ? smooth(before) : 0;
      if (!painted) return;
      const q = clamp((p - scene.start) / scene.length);
      for (const { layer, from, to, reach } of scene.layers) {
        const [x, y, scale, turn, opacity] = from.map((value, at) => value + (to[at] - value) * q);
        layer.style.transform =
          `translate3d(${x + pointer.x * reach}%, ${y + pointer.y * reach}%, 0) rotate(${turn}deg) scale(${scale})`;
        layer.style.opacity = opacity;
      }
      const enter = index === 0 ? 1 : smooth(clamp((p - scene.start + hand * 0.4) / (hand * 0.9)));
      const leave = last ? 0 : smooth(clamp((q - (1 - HAND)) / (HAND * 0.75)));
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

(() => {
  const { width, height, marks } = JSON.parse(document.getElementById("chart-data").textContent);
  const plot = document.getElementById("plot");
  const tip = document.getElementById("tip");
  const live = document.getElementById("live");
  const svg = plot.querySelector("svg");
  const ring = document.createElementNS("http://www.w3.org/2000/svg", "circle");
  ring.setAttribute("r", "8");
  ring.setAttribute("fill", "none");
  ring.setAttribute("stroke", "currentColor");
  ring.setAttribute("stroke-width", "1.5");
  ring.setAttribute("visibility", "hidden");
  svg.append(ring);
  const off = new Set();
  let current = -1;

  function show(index, speak) {
    const mark = marks[index];
    if (!mark) return hide();
    current = index;
    ring.setAttribute("cx", mark.x);
    ring.setAttribute("cy", mark.y);
    ring.setAttribute("visibility", "visible");
    const name = mark.n ? mark.n + ", " : "";
    tip.textContent = name + mark.l + ": " + mark.v;
    tip.hidden = false;
    const box = svg.getBoundingClientRect();
    const scale = box.width / width;
    const x = mark.x * scale;
    const y = mark.y * scale;
    tip.style.left = Math.max(0, Math.min(x + 12, box.width - tip.offsetWidth)) + "px";
    tip.style.top = Math.max(0, y - tip.offsetHeight - 12) + "px";
    if (speak) live.textContent = tip.textContent;
  }
  function hide() {
    current = -1;
    tip.hidden = true;
    ring.setAttribute("visibility", "hidden");
  }
  plot.addEventListener("pointermove", (event) => {
    const box = svg.getBoundingClientRect();
    const x = ((event.clientX - box.left) / box.width) * width;
    const y = ((event.clientY - box.top) / box.height) * height;
    let best = -1;
    let near = 48 * 48;
    marks.forEach((mark, index) => {
      if (off.has(mark.s)) return;
      const far = (mark.x - x) ** 2 + (mark.y - y) ** 2;
      if (far < near) [near, best] = [far, index];
    });
    best < 0 ? hide() : show(best, false);
  });
  plot.addEventListener("pointerleave", hide);
  plot.addEventListener("blur", hide);
  plot.addEventListener("keydown", (event) => {
    const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[event.key];
    if (event.key === "Escape") return hide();
    if (!step) return;
    event.preventDefault();
    let index = current;
    for (let tries = 0; tries < marks.length; tries++) {
      index = (index + step + marks.length) % marks.length;
      if (!off.has(marks[index].s)) return show(index, true);
    }
  });
  document.querySelectorAll("button[data-series]").forEach((button) => {
    button.addEventListener("click", () => {
      const series = Number(button.dataset.series);
      const hidden = !off.has(series);
      hidden ? off.add(series) : off.delete(series);
      button.setAttribute("aria-pressed", String(!hidden));
      svg.querySelectorAll('[data-line="' + series + '"]').forEach((line) => line.classList.toggle("off", hidden));
      marks.forEach((mark, index) => {
        if (mark.s === series) {
          svg.querySelector('[data-mark="' + index + '"]')?.classList.toggle("off", hidden);
        }
      });
      hide();
    });
  });
})();

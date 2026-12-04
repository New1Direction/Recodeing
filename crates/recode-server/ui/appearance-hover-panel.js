"use strict";

// The Appearance panel's hover section.
//
// Pick a kind of element (sidebar, toolbar, tabs, cards and rows, window frames), then an
// effect. Each effect is offered as a sample button that shows the effect when the pointer is
// over it, so it can be seen before it is chosen; for window frames the samples are small
// frames. Intensity and speed apply to every kind. Until something is chosen here, every
// control keeps the theme's own hover.
//
// Limits: the samples show each effect at the chosen speed and full intensity, on the panel's
// own background rather than on the area the effect will be used in.

(() => {
  const studio = globalThis.RecodeMaterialStudio;
  if (!studio) return;

  studio.panels.hover = (ctx) => {
    const { appearance, clone } = ctx;
    const { element, button } = ctx.ui;
    const effectName = (id) => appearance.HOVER_EFFECTS.find((effect) => effect.id === id)?.name || id;
    let target = "nav";

    function changeHover(write) {
      const next = clone(ctx.state);
      write(next.hover);
      ctx.commit(ctx.schema.asEdited(next));
    }

    // ---- which kind of element ------------------------------------------------------------------

    const targets = element("div", "ap-hover-targets");
    targets.setAttribute("role", "group");
    targets.setAttribute("aria-label", "Kind of element");
    const targetButtons = appearance.HOVER_TARGETS.map((entry) => {
      const pill = element("button", "font-pill ap-hover-target");
      pill.type = "button";
      pill.dataset.target = entry.id;
      const current = element("small", "ap-hover-current");
      pill.append(element("span", "", entry.name), current);
      pill.addEventListener("click", () => {
        target = entry.id;
        ctx.refresh();
      });
      return pill;
    });
    targets.append(...targetButtons);

    // ---- the effects, as sample buttons ---------------------------------------------------------

    const samples = element("div", "ap-hover-samples");
    samples.setAttribute("role", "group");
    samples.setAttribute("aria-label", "Hover effect");
    const hint = element("p", "ap-hover-hint");

    const sampleButtons = appearance.HOVER_EFFECTS.map((effect) => {
      const sample = element("button", "hv-demo ap-hover-sample");
      sample.type = "button";
      sample.dataset.choice = effect.id;
      sample.dataset.effect = effect.id; // what the sample shows; Quiet in place of movement when calm
      sample.title = effect.hint;
      // Frame layers for the window-frame version of the sample; hidden on button samples.
      const glow = element("span", "hv-frame-glow");
      const rim = element("span", "hv-frame-rim");
      for (const layer of [glow, rim]) layer.setAttribute("aria-hidden", "true");
      sample.append(glow, rim, element("span", "ap-hover-sample-name", effect.name));
      sample.addEventListener("click", () =>
        changeHover((hover) => {
          hover[target] = effect.id;
          hover.enabled = true;
        }),
      );
      const show = () => (hint.textContent = `${effect.name}: ${effect.hint}`);
      sample.addEventListener("pointerenter", show);
      sample.addEventListener("focus", show);
      return sample;
    });
    samples.append(...sampleButtons);

    // ---- intensity, speed, low effects ----------------------------------------------------------

    function sliderRow(key, label, unit) {
      const [min, max, step] = appearance.HOVER_NUMBERS[key];
      const row = element("label", "ms-row");
      const input = element("input");
      input.type = "range";
      input.min = String(min);
      input.max = String(max);
      input.step = String(step);
      const value = element("span", "ms-value");
      let before = null;
      input.addEventListener("input", () => {
        if (!before) before = clone(ctx.state);
        value.textContent = `${input.value}${unit}`;
        const next = clone(ctx.state);
        next.hover[key] = Number(input.value);
        ctx.preview(ctx.schema.asEdited(next));
      });
      input.addEventListener("change", () => {
        if (before) ctx.pushUndo(before);
        before = null;
        ctx.refresh();
      });
      row.append(element("span", "", label), input, value);
      return {
        row,
        sync() {
          input.value = String(ctx.state.hover[key]);
          value.textContent = `${ctx.state.hover[key]}${unit}`;
        },
      };
    }

    const intensity = sliderRow("intensity", "Intensity", "%");
    const speed = sliderRow("speed", "Speed", "%");
    const lowRow = element("label", "ascii-toggle-row");
    const lowBox = element("input");
    lowBox.type = "checkbox";
    lowBox.addEventListener("change", () => changeHover((hover) => (hover.low = lowBox.checked)));
    lowRow.append(lowBox, element("span", "", "Low effects (no movement, no frame effects)"));
    const motionNote = element("p", "ap-hover-note");
    const status = element("div", "ap-hover-status");
    const statusText = element("span");
    const themeButton = button("Use the theme's hover", () => changeHover((hover) => (hover.enabled = false)), "button quiet btn-xs");
    status.append(statusText, themeButton);

    const section = element("details", "ap-section");
    const summary = element("summary");
    summary.append(element("span", "ap-section-title", "Hover"), element("span", "ap-section-hint", "how controls answer the pointer"));
    const body = element("div", "ap-section-body");
    body.append(status, targets, samples, hint, intensity.row, speed.row, lowRow, motionNote);
    section.append(summary, body);

    const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");

    function sync() {
      const hover = ctx.state.hover;
      for (const pill of targetButtons) {
        const id = pill.dataset.target;
        pill.classList.toggle("active", id === target);
        pill.setAttribute("aria-pressed", String(id === target));
        pill.querySelector(".ap-hover-current").textContent = hover.enabled ? effectName(hover[id]) : "Theme";
      }
      const frames = target === "frames";
      const calm = { reducedMotion: reducedMotion.matches };
      for (const sample of sampleButtons) {
        const choice = sample.dataset.choice;
        const chosen = hover.enabled && hover[target] === choice;
        // A sample previews what the choice would really do now, so under reduced motion or low
        // effects the moving ones show as Quiet, as they would on the page.
        sample.dataset.effect = appearance.effectiveHover({ ...hover, [target]: choice }, calm)[target];
        sample.classList.toggle("is-frame", frames);
        sample.classList.toggle("is-chosen", chosen);
        sample.setAttribute("aria-pressed", String(chosen));
      }
      statusText.textContent = hover.enabled ? "Your hover styles are on." : "Controls use the theme's own hover. Pick an effect to start.";
      themeButton.hidden = !hover.enabled;
      intensity.sync();
      speed.sync();
      lowBox.checked = hover.low;
      motionNote.textContent = reducedMotion.matches
        ? "Your system asks for reduced motion, so spotlight, lift and sheen show as Quiet."
        : "";
      if (!hint.textContent) hint.textContent = "Point at a sample to see its effect. Click it to use it.";
    }

    reducedMotion.addEventListener("change", sync);
    return { node: section, sync };
  };
})();

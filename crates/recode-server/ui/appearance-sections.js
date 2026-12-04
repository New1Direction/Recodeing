"use strict";

// The Appearance panel's areas and its Material, Shape, Color and Depth sections.
//
// "All areas" sets the material every area shows, and a change there reaches every area,
// including one that had its own look. Picking an area and changing anything gives that area its
// own look (an override); a dot marks it and Reset returns it to All areas.
// Messages, code blocks and menus are not areas: they always keep their own material so a
// see-through frame never makes them hard to read.
//
// Material fields follow the area being edited. Button styles, colours, spacing and layout are
// the same everywhere and say so.
//
// Limits: a slider shows its change at once and is saved as you go; it becomes one undo step
// when you let go of it.

(() => {
  const studio = globalThis.RecodeMaterialStudio;
  if (!studio) return;

  const ALL = "all";
  const CONTENT_SURFACES = ["userMessage", "code", "popover"];
  const THUMB_MAX_RADIUS = 9;
  const THUMB_MAX_BLUR = 6;
  const STRIP_ITEMS = 3;
  // Accent swatches: the looks' accents first, then two warmer ones.
  const ACCENTS = ["#a8f0cf", "#7fe3cc", "#34c88f", "#cdbcff", "#5cd6ff", "#9be7a8", "#f5c27a", "#ff8fa3"];

  studio.panels.sections = (ctx) => {
    const { schema, appearance, renderer, clone } = ctx;
    const { element, button } = ctx.ui;
    const frosted = () => clone(schema.findPreset("frosted").material);
    let editing = ALL;
    const syncers = [];
    const isArea = (key) => schema.AREAS.includes(key);
    const labelOf = (key) => (key === ALL ? "All areas" : schema.SURFACE_LABELS[key]);

    // ---- what is being edited ----------------------------------------------------------------

    /** The entry the edited area shows right now: its own, or All areas when it follows. */
    function shown(state = ctx.state) {
      if (editing === ALL) return state.global;
      const own = state.surfaces[editing];
      return isArea(editing) && !own.override ? state.global : own;
    }

    /** The entry a change should go to. An area that follows All areas gets its own copy first. */
    function editable(next) {
      if (editing === ALL) return next.global;
      const own = next.surfaces[editing];
      if (isArea(editing) && !own.override) {
        next.surfaces[editing] = { preset: next.global.preset, material: clone(next.global.material), override: true };
      }
      return next.surfaces[editing];
    }

    /** The state to change: editing All areas first brings every area back to following it. */
    const startEdit = () => (editing === ALL ? schema.followAll(ctx.state) : clone(ctx.state));

    function withMaterial(change) {
      const next = startEdit();
      const target = editable(next);
      // Shaping the theme's own look starts from frosted glass, the closest material to it.
      if (target.preset === schema.THEME_PRESET) target.material = frosted();
      change(target.material);
      target.preset = "custom";
      return schema.asEdited(next, materialPart());
    }

    /** Editing All areas replaces the window material a look brought; one area's does not. */
    const materialPart = () => (editing === ALL ? "material" : undefined);

    function setPreset(id, material) {
      const next = startEdit();
      const target = editable(next);
      target.preset = id;
      if (material) target.material = clone(material);
      ctx.commit(schema.asEdited(next, materialPart()));
      ctx.say("");
    }

    function resetArea(key) {
      const next = key === ALL ? schema.followAll(ctx.state) : clone(ctx.state);
      const theme = { preset: schema.THEME_PRESET, material: schema.defaultMaterial() };
      if (key === ALL) next.global = theme;
      else next.surfaces[key] = isArea(key) ? { ...theme, override: false } : theme;
      ctx.commit(schema.asEdited(next, key === ALL ? "material" : undefined));
      ctx.say(key === ALL ? "All areas are back to the theme's own look." : `${labelOf(key)} follows All areas again.`);
    }

    /** A change that applies everywhere. `inLook` is false for settings no look sets. */
    function changeGlobal(write, inLook = true) {
      const next = clone(ctx.state);
      write(next);
      ctx.commit(inLook ? schema.asEdited(next) : next);
    }

    // ---- small builders ----------------------------------------------------------------------

    function section(title, hint, open) {
      const details = element("details", "ap-section");
      details.open = open;
      const summary = element("summary");
      summary.append(element("span", "ap-section-title", title), element("span", "ap-section-hint", hint));
      const body = element("div", "ap-section-body");
      details.append(summary, body);
      return { node: details, body };
    }

    /** A line naming what the controls below change: the edited area, or everywhere. */
    function scope(everywhere) {
      const line = element("p", "ap-scope");
      if (everywhere) {
        line.textContent = "Everywhere";
        line.classList.add("is-global");
      } else {
        syncers.push(() => (line.textContent = `For ${labelOf(editing)}`));
      }
      return line;
    }

    function numberRow(key) {
      const [min, max, step, , label, unit] = schema.NUMBER_FIELDS[key];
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
        ctx.preview(withMaterial((material) => (material[key] = Number(input.value))));
        markPresets();
      });
      input.addEventListener("change", () => {
        if (before) ctx.pushUndo(before);
        before = null;
        ctx.refresh();
      });
      row.append(element("span", "", label), input, value);
      syncers.push(() => {
        const material = shown().material;
        input.value = String(material[key]);
        value.textContent = `${material[key]}${unit}`;
      });
      return row;
    }

    function colorRow(key) {
      const [, label] = schema.COLOR_FIELDS[key];
      const row = element("label", "ms-row");
      const input = element("input");
      input.type = "color";
      const value = element("span", "ms-value");
      let before = null;
      input.addEventListener("input", () => {
        if (!before) before = clone(ctx.state);
        value.textContent = input.value;
        ctx.preview(
          withMaterial((material) => {
            material[key] = input.value;
            // Choosing a tint with the amount at zero would do nothing, which reads as broken.
            if (key === "tint" && material.tintStrength === 0) material.tintStrength = 35;
          }),
        );
      });
      input.addEventListener("change", () => {
        if (before) ctx.pushUndo(before);
        before = null;
        ctx.refresh();
      });
      const holder = element("span");
      holder.append(input);
      row.append(element("span", "", label), holder, value);
      syncers.push(() => {
        input.value = shown().material[key];
        value.textContent = shown().material[key];
      });
      return row;
    }

    // A colour sits just above the slider that sets how much of it shows.
    const COLOUR_BEFORE = { tint: "tintStrength", borderColor: "borderOpacity" };

    function rowsFor(sectionId) {
      const keys = Object.entries(schema.NUMBER_FIELDS)
        .filter(([, spec]) => spec[6] === sectionId)
        .map(([key]) => key);
      for (const [key, spec] of Object.entries(schema.COLOR_FIELDS)) {
        if (spec[2] !== sectionId) continue;
        const partner = keys.indexOf(COLOUR_BEFORE[key]);
        keys.splice(partner < 0 ? keys.length : partner, 0, key);
      }
      const holder = element("div", "ms-controls");
      holder.append(...keys.map((key) => (key in schema.COLOR_FIELDS ? colorRow(key) : numberRow(key))));
      return holder;
    }

    function toggleRow(label, read, write) {
      const row = element("label", "ascii-toggle-row");
      const box = element("input");
      box.type = "checkbox";
      box.addEventListener("change", () => changeGlobal((next) => write(next, box.checked), false));
      row.append(box, element("span", "", label));
      syncers.push(() => (box.checked = read(ctx.state)));
      return row;
    }

    function selectRow(label, choices, read, write) {
      const row = element("label", "ms-row");
      const select = element("select");
      for (const [id, text] of choices) select.add(new Option(text, id));
      select.addEventListener("change", () => changeGlobal((next) => write(next, select.value), false));
      row.append(element("span", "", label), select);
      syncers.push(() => (select.value = read(ctx.state)));
      return row;
    }

    /** A row of mutually exclusive buttons. */
    function segmented(label, choices, read, write) {
      const row = element("div", "ms-row ap-segmented-row");
      const group = element("div", "ap-segmented");
      group.setAttribute("role", "group");
      group.setAttribute("aria-label", label);
      const buttons = choices.map(([id, text]) => {
        const choice = button(text, () => changeGlobal((next) => write(next, id)), "ap-segment");
        choice.dataset.value = id;
        return choice;
      });
      group.append(...buttons);
      row.append(element("span", "", label), group);
      syncers.push(() => {
        const current = read(ctx.state);
        for (const choice of buttons) choice.setAttribute("aria-pressed", String(choice.dataset.value === current));
      });
      return row;
    }

    function widthRow() {
      const [min, max] = schema.LAYOUT_WIDTH;
      const row = element("label", "ms-row");
      const input = element("input");
      input.type = "range";
      input.min = String(min);
      input.max = String(max);
      input.step = "4";
      const value = element("span", "ms-value");
      let before = null;
      input.addEventListener("input", () => {
        if (!before) before = clone(ctx.state);
        value.textContent = `${input.value}px`;
        const next = clone(ctx.state);
        next.layout.width = Number(input.value);
        ctx.preview(next);
      });
      input.addEventListener("change", () => {
        if (before) ctx.pushUndo(before);
        before = null;
        ctx.refresh();
      });
      row.append(element("span", "", "Reading width"), input, value);
      syncers.push(() => {
        input.value = String(ctx.state.layout.width);
        value.textContent = `${ctx.state.layout.width}px`;
      });
      return row;
    }

    // ---- areas -------------------------------------------------------------------------------

    const areaBar = element("div", "ap-areas");
    areaBar.setAttribute("role", "group");
    areaBar.setAttribute("aria-label", "Area to edit");
    const areaNote = element("div", "ap-area-note");
    const areaPills = [ALL, ...schema.AREAS, ...CONTENT_SURFACES].map((key) => {
      const pill = element("button", "font-pill ap-area");
      pill.type = "button";
      pill.dataset.area = key;
      if (key === CONTENT_SURFACES[0]) pill.classList.add("is-content-start");
      const dot = element("span", "ap-dot");
      dot.setAttribute("aria-hidden", "true");
      pill.append(element("span", "", labelOf(key)), dot);
      pill.addEventListener("click", () => {
        editing = key;
        ctx.refresh();
      });
      return pill;
    });
    areaBar.append(...areaPills);

    function syncAreas() {
      const state = ctx.state;
      const overridden = schema.overriddenAreas(state);
      for (const pill of areaPills) {
        const key = pill.dataset.area;
        const own = isArea(key) && overridden.includes(key);
        pill.classList.toggle("active", key === editing);
        pill.setAttribute("aria-pressed", String(key === editing));
        pill.classList.toggle("has-override", own);
        pill.title = own ? `${labelOf(key)} has its own look` : labelOf(key);
      }
      const parts = [];
      if (editing === ALL) {
        parts.push(
          element("span", "", overridden.length ? "Own look until you change All areas:" : "Every area follows All areas."),
        );
        for (const area of overridden) {
          const chip = button(`${labelOf(area)} ✕`, () => resetArea(area), "ap-chip");
          chip.dataset.area = area;
          chip.title = `Reset ${labelOf(area)} to All areas`;
          chip.setAttribute("aria-label", chip.title);
          parts.push(chip);
        }
        if (overridden.length > 1) parts.push(button("Reset all", resetAllAreas, "button quiet btn-xs"));
      } else if (CONTENT_SURFACES.includes(editing)) {
        parts.push(element("span", "", "Kept separate from All areas so it always stays readable."));
        parts.push(button("Reset", () => resetArea(editing), "button quiet btn-xs"));
      } else if (state.surfaces[editing].override) {
        parts.push(element("span", "", `${labelOf(editing)} has its own look.`));
        parts.push(button("Reset to All areas", () => resetArea(editing), "button quiet btn-xs"));
      } else {
        parts.push(element("span", "", `${labelOf(editing)} follows All areas. Changing anything here gives it its own look.`));
      }
      // Pressing a reset removes that button; focus then goes to the area being edited.
      ctx.ui.keepFocus(
        areaNote,
        () => areaNote.replaceChildren(...parts),
        () => areaPills.find((pill) => pill.dataset.area === editing),
      );
    }

    function resetAllAreas() {
      const next = clone(ctx.state);
      for (const area of schema.AREAS) next.surfaces[area].override = false;
      ctx.commit(schema.asEdited(next));
      ctx.say("Every area follows All areas again.");
    }

    // ---- material presets ----------------------------------------------------------------------

    const presetTiles = [];

    function presetTile(id, name, material, hint) {
      const tile = element("button", `ms-preset${hint ? " is-large" : ""}`);
      tile.type = "button";
      tile.dataset.preset = id;
      tile.title = hint ? `${name}: ${hint}` : name;
      const swatch = element("span", "ms-swatch");
      const chip = element("span", "ms-chip");
      swatch.append(chip);
      if (material) {
        // The same renderer as the real surfaces, with the heavy values scaled to thumbnail size.
        const small = { ...material, radius: Math.min(material.radius, THUMB_MAX_RADIUS), blur: Math.min(material.blur, THUMB_MAX_BLUR), refraction: 0 };
        renderer.paint(chip, small, { surface: `thumb-${id}` });
      } else {
        swatch.classList.add("is-theme");
      }
      tile.append(swatch, element("span", "ms-name", name));
      if (hint) tile.append(element("span", "ms-hint", hint));
      tile.addEventListener("click", () => setPreset(id, material ? clone(material) : null));
      presetTiles.push(tile);
      return tile;
    }

    function markPresets() {
      const active = shown().preset;
      for (const tile of presetTiles) {
        const on = tile.dataset.preset === active;
        tile.classList.toggle("active", on);
        tile.setAttribute("aria-pressed", String(on));
      }
    }

    const windowMaterials = element("div", "ms-presets ap-window-materials");
    windowMaterials.setAttribute("role", "group");
    windowMaterials.setAttribute("aria-label", "Window material");
    for (const id of schema.WINDOW_MATERIALS) {
      const preset = schema.findPreset(id);
      windowMaterials.append(presetTile(id, preset.name, preset.material, preset.hint));
    }

    const moreGrid = element("div", "ms-presets");
    moreGrid.setAttribute("role", "group");
    moreGrid.setAttribute("aria-label", "More materials");
    let moreSignature = "";

    function syncMore() {
      const state = ctx.state;
      const custom = shown().preset === "custom" ? shown().material : null;
      const signature = JSON.stringify([state.customPresets, custom]);
      if (signature !== moreSignature) {
        moreSignature = signature;
        for (const tile of [...moreGrid.children]) presetTiles.splice(presetTiles.indexOf(tile), 1);
        const tiles = [
          presetTile(schema.THEME_PRESET, "Theme", null),
          ...schema.PRESETS.filter((entry) => !schema.WINDOW_MATERIALS.includes(entry.id)).map((entry) => presetTile(entry.id, entry.name, entry.material)),
          ...state.customPresets.map((entry) => presetTile(entry.id, entry.name, entry.material)),
          // An unsaved material being shaped right now gets its own tile, so it is never unlabelled.
          ...(custom ? [presetTile("custom", "Custom", custom)] : []),
        ];
        ctx.ui.keepFocus(
          moreGrid,
          () => moreGrid.replaceChildren(...tiles),
          () => moreGrid.querySelector(`[data-preset="${shown().preset}"]`) || moreGrid.firstElementChild,
        );
      }
      markPresets();
    }

    function saveMaterial() {
      const entry = shown();
      if (entry.preset === schema.THEME_PRESET) {
        ctx.say("Pick or shape a material first; the theme look is not a material.", "error");
        return;
      }
      const name = window.prompt("Name this material", "My material");
      if (name === null) return;
      const id = ctx.addCustomPreset(name, entry.material);
      if (id) setPreset(id, entry.material);
    }

    function duplicateMaterial() {
      const entry = shown();
      if (entry.preset === schema.THEME_PRESET) {
        ctx.say("Pick a material to duplicate.", "error");
        return;
      }
      const source = schema.findPreset(entry.preset, ctx.state.customPresets);
      const id = ctx.addCustomPreset(`${source ? source.name : "Custom"} copy`, entry.material);
      if (id) setPreset(id, entry.material);
    }

    function deleteMaterial() {
      const id = shown().preset;
      const own = ctx.state.customPresets.find((entry) => entry.id === id);
      if (!own) {
        ctx.say("Only materials you saved can be deleted.", "error");
        return;
      }
      if (!window.confirm(`Delete "${own.name}"?`)) return;
      const next = clone(ctx.state);
      next.customPresets = next.customPresets.filter((entry) => entry.id !== id);
      // Areas that used it keep their look as an unsaved custom material.
      for (const entry of [next.global, ...Object.values(next.surfaces)]) if (entry.preset === id) entry.preset = "custom";
      ctx.commit(next);
      ctx.say(`Deleted "${own.name}".`);
    }

    // ---- button styles and accents -----------------------------------------------------------

    /** Swatches for a button style, each drawn as a strip of three small buttons in that style. */
    function styleRow(label, kind) {
      const row = element("div", "ap-style-row");
      const group = element("div", "ap-styles");
      group.setAttribute("role", "group");
      group.setAttribute("aria-label", label);
      const buttons = appearance.BUTTON_STYLES.map((style) => {
        const choice = element("button", "ap-style");
        choice.type = "button";
        choice.dataset.value = style.id;
        choice.title = style.hint;
        const strip = element("span", "ap-mini is-strip");
        strip.dataset[kind === "nav" ? "nav" : "toolbar"] = style.id;
        for (let index = 0; index < STRIP_ITEMS; index++) {
          const item = element("i", kind === "nav" ? "ap-mini-item" : "ap-mini-btn");
          if (index === 0) item.classList.add("is-active");
          strip.append(item);
        }
        choice.append(strip, element("span", "ap-style-name", style.name));
        choice.addEventListener("click", () =>
          changeGlobal((next) => {
            next.chrome[kind] = style.id;
            next.look = { ...next.look, id: null, buttons: null };
          }),
        );
        return choice;
      });
      group.append(...buttons);
      row.append(element("span", "ap-row-label", label), group);
      syncers.push(() => {
        for (const choice of buttons) choice.setAttribute("aria-pressed", String(choice.dataset.value === ctx.state.chrome[kind]));
      });
      return row;
    }

    function colourChoiceRow(label, key, swatches) {
      const row = element("div", "ap-style-row");
      const group = element("div", "ap-swatches");
      group.setAttribute("role", "group");
      group.setAttribute("aria-label", label);
      const set = (value) => changeGlobal((next) => (next.chrome[key] = value));
      const themeChoice = button("Theme", () => set(null), "ap-swatch is-theme");
      themeChoice.dataset.value = "";
      const choices = [themeChoice];
      for (const colour of swatches) {
        const swatch = button("", () => set(colour), "ap-swatch");
        swatch.dataset.value = colour;
        swatch.style.setProperty("--swatch", colour);
        swatch.setAttribute("aria-label", colour);
        choices.push(swatch);
      }
      const picker = element("input", "ap-swatch-picker");
      picker.type = "color";
      picker.setAttribute("aria-label", `Choose another ${label.toLowerCase()}`);
      picker.addEventListener("change", () => set(picker.value));
      group.append(...choices, picker);
      row.append(element("span", "ap-row-label", label), group);
      syncers.push(() => {
        const current = ctx.state.chrome[key] || "";
        for (const choice of choices) choice.setAttribute("aria-pressed", String(choice.dataset.value === current));
        picker.classList.toggle("is-chosen", Boolean(current) && !swatches.includes(current));
        if (current) picker.value = current;
      });
      return row;
    }

    // ---- sections --------------------------------------------------------------------------

    const material = section("Material", "what the window is made of", true);
    const more = element("details", "ms-details");
    more.append(element("summary", "", "More materials"));
    const moreActions = element("div", "ms-actions");
    moreActions.append(button("Save material…", saveMaterial), button("Duplicate", duplicateMaterial), button("Delete", deleteMaterial));
    more.append(moreGrid, moreActions);
    const light = element("details", "ms-details");
    light.append(element("summary", "", "Light effects"), rowsFor("light"));
    material.body.append(
      scope(false),
      windowMaterials,
      more,
      rowsFor("material"),
      light,
      scope(true),
      toggleRow(
        "Rich effects (texture, bending, motion)",
        (value) => value.effects,
        (next, on) => (next.effects = on),
      ),
      toggleRow(
        "Snow above the message box (the pile shows how full the context is)",
        (value) => value.snow,
        (next, on) => (next.snow = on),
      ),
      selectRow(
        "Protect text",
        [
          ["auto", "When the panel is see-through"],
          ["always", "Always"],
          ["off", "Never"],
        ],
        (value) => value.readability,
        (next, choice) => (next.readability = choice),
      ),
    );

    const shape = section("Shape", "corners, edges, spacing, buttons", false);
    shape.body.append(
      scope(false),
      rowsFor("shape"),
      scope(true),
      segmented(
        "Spacing",
        [
          ["comfortable", "Comfortable"],
          ["compact", "Compact"],
        ],
        (value) => (value.layout.compact ? "compact" : "comfortable"),
        (next, choice) => (next.layout.compact = choice === "compact"),
      ),
      styleRow("Sidebar buttons", "nav"),
      styleRow("Toolbar buttons", "toolbar"),
      selectRow(
        "Layout",
        [
          ["default", "Standard"],
          ["island", "Floating island"],
          ["full", "Full width"],
        ],
        (value) => value.layout.mode,
        (next, choice) => (next.layout.mode = choice),
      ),
      widthRow(),
      toggleRow(
        "Join the sidebar and toolbar into one pane",
        (value) => value.layout.joined,
        (next, on) => (next.layout.joined = on),
      ),
    );

    const color = section("Color", "tint, edges, accent", false);
    color.body.append(
      scope(false),
      rowsFor("color"),
      scope(true),
      colourChoiceRow("Accent", "accent", ACCENTS),
      colourChoiceRow("Text tint", "ink", ["#c9d6ca", "#d8dde6", "#e6dcc8"]),
      segmented(
        "Input surface",
        appearance.INPUT_STYLES.map((style) => [style.id, style.name]),
        (value) => value.chrome.input,
        (next, choice) => (next.chrome.input = choice),
      ),
    );

    const depth = section("Depth", "shadow and inner light", false);
    depth.body.append(scope(false), rowsFor("depth"));

    const node = element("div", "ap-sections");
    const areaHead = element("div", "theme-pop-label");
    areaHead.append(element("span", "", "Areas"), element("span", "theme-pop-hint", "one look everywhere, or per area"));
    node.append(areaHead, areaBar, areaNote, material.node, shape.node, color.node, depth.node);

    function sync() {
      syncAreas();
      syncMore();
      for (const update of syncers) update();
    }

    return { node, sync };
  };
})();

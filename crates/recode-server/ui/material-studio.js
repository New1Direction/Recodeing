"use strict";

// Material Studio: the panel in the appearance menu where a person chooses and shapes surface
// materials. It owns the material state (load, edit, undo, save) and hands every change to the
// renderer straight away, so the workspace is the preview.
//
// The first view is small on purpose: preset thumbnails, opacity, blur, tint, corners, reset.
// Everything else sits under "More" and uses plain names.
//
// Limits: undo covers this visit only. "Only for this project" needs the local app; the
// browser-only build keeps one set of materials in this browser. A workspace theme carries
// built-in scenes only, because a wallpaper file lives on one machine.

(() => {
  const schema = globalThis.RecodeMaterialSchema;
  const renderer = globalThis.RecodeMaterial;
  if (!schema || !renderer) return;

  const STORAGE_KEY = "recode-materials";
  const WALLPAPER_KEY = "recode-wallpaper";
  const SAVE_DEBOUNCE_MS = 400;
  const MAX_UNDO = 30;
  const THUMB_MAX_RADIUS = 9;
  const THUMB_MAX_BLUR = 6;
  const GROUPS = [
    ["backdrop", "What shows through"],
    ["edge", "Edge"],
    ["depth", "Depth"],
    ["texture", "Texture"],
    ["optics", "Light"],
  ];

  const clone = (value) => JSON.parse(JSON.stringify(value));

  function element(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function button(label, onClick, className = "button quiet btn-xs") {
    const node = element("button", className, label);
    node.type = "button";
    node.addEventListener("click", onClick);
    return node;
  }

  function init(options) {
    const mount = document.getElementById("material-studio");
    if (!mount) return null;
    const apiHeaders = options.apiHeaders;
    let state = schema.defaultState();
    let editing = "conversation";
    let online = false;
    let projectScope = false;
    let saveTimer = 0;
    const undoStack = [];

    // ---- persistence --------------------------------------------------------------------------

    function readLocal() {
      try {
        const checked = schema.validateState(JSON.parse(localStorage.getItem(STORAGE_KEY) || "null"));
        return checked.ok ? checked.state : null;
      } catch {
        return null;
      }
    }

    function persist() {
      try {
        localStorage.setItem(STORAGE_KEY, JSON.stringify(state));
      } catch {
        // Storage can be unavailable; the materials then last for this visit only.
      }
      if (!online) return;
      window.clearTimeout(saveTimer);
      saveTimer = window.setTimeout(async () => {
        try {
          const response = await fetch("/api/appearance/materials", {
            method: "POST",
            headers: apiHeaders(true),
            body: JSON.stringify({ scope: projectScope ? "project" : "global", state }),
          });
          if (!response.ok) say("Could not save your materials.", "error");
        } catch {
          say("Could not save your materials.", "error");
        }
      }, SAVE_DEBOUNCE_MS);
    }

    /** Replace the state. `remember` puts the previous state on the undo stack. */
    function commit(next, remember = true) {
      const checked = schema.validateState(next);
      if (!checked.ok) {
        say(checked.error, "error");
        return;
      }
      if (remember) {
        undoStack.push(clone(state));
        if (undoStack.length > MAX_UNDO) undoStack.shift();
      }
      state = checked.state;
      renderer.render(state);
      persist();
      sync();
    }

    /** A live change while a slider moves: shown at once, saved, but not an undo step. */
    function preview(next) {
      state = next;
      renderer.render(state);
      persist();
    }

    // ---- DOM ----------------------------------------------------------------------------------

    const head = element("div", "theme-pop-label");
    head.append(element("span", "", "Material Studio"), element("span", "theme-pop-hint", "how surfaces meet the scene"));
    const tabs = element("div", "font-pills ms-tabs");
    tabs.setAttribute("role", "group");
    tabs.setAttribute("aria-label", "Surface to edit");
    const presets = element("div", "ms-presets");
    presets.setAttribute("role", "group");
    presets.setAttribute("aria-label", "Materials");
    const basics = element("div", "ms-controls");
    const more = element("details", "ms-details");
    more.append(element("summary", "", "More"));
    const moreBody = element("div", "ms-controls");
    more.append(moreBody);
    const actions = element("div", "ms-actions");
    const status = element("p", "ms-status");
    status.setAttribute("aria-live", "polite");
    const importer = element("input");
    importer.type = "file";
    importer.accept = ".json,application/json";
    importer.hidden = true;
    mount.replaceChildren(head, tabs, presets, basics, more, actions, status, importer);

    function say(message, tone) {
      status.textContent = message;
      status.dataset.tone = tone || "";
    }

    const controls = []; // { sync() } for every input, so one call refreshes the whole panel

    function current() {
      return state.surfaces[editing];
    }

    function withMaterial(change) {
      const next = clone(state);
      const entry = next.surfaces[editing];
      // Editing a material that follows the theme starts from the frosted look the theme uses.
      if (entry.preset === schema.THEME_PRESET) entry.material = clone(schema.findPreset("frosted").material);
      change(entry.material);
      entry.preset = "custom";
      return next;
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
        if (!before) before = clone(state);
        value.textContent = `${input.value}${unit}`;
        preview(
          withMaterial((material) => {
            material[key] = Number(input.value);
          }),
        );
        markPreset();
      });
      input.addEventListener("change", () => {
        if (before) {
          undoStack.push(before);
          if (undoStack.length > MAX_UNDO) undoStack.shift();
          before = null;
        }
        sync();
      });
      row.append(element("span", "", label), input, value);
      controls.push({
        sync() {
          const material = current().material;
          input.value = String(material[key]);
          value.textContent = `${material[key]}${unit}`;
        },
      });
      return row;
    }

    function colorRow(key) {
      const [, label] = schema.COLOR_FIELDS[key];
      const row = element("label", "ms-row");
      const input = element("input");
      input.type = "color";
      const value = element("span", "ms-value");
      input.addEventListener("input", () => {
        value.textContent = input.value;
        preview(
          withMaterial((material) => {
            material[key] = input.value;
            // Choosing a tint with the amount at zero would do nothing, which reads as broken.
            if (key === "tint" && material.tintStrength === 0) material.tintStrength = 35;
          }),
        );
        markPreset();
      });
      input.addEventListener("change", () => commit(state, false));
      const holder = element("span");
      holder.append(input);
      row.append(element("span", "", label), holder, value);
      controls.push({
        sync() {
          input.value = current().material[key];
          value.textContent = current().material[key];
        },
      });
      return row;
    }

    function selectRow(label, choices, read, write) {
      const row = element("label", "ms-row");
      const select = element("select");
      for (const [id, text] of choices) select.add(new Option(text, id));
      select.addEventListener("change", () => {
        const next = clone(state);
        write(next, select.value);
        commit(next);
      });
      row.append(element("span", "", label), select);
      controls.push({ sync: () => (select.value = read(state)) });
      return row;
    }

    function toggleRow(label, read, write) {
      const row = element("label", "ascii-toggle-row");
      const box = element("input");
      box.type = "checkbox";
      box.addEventListener("change", () => {
        const next = clone(state);
        write(next, box.checked);
        commit(next);
      });
      row.append(box, element("span", "", label));
      controls.push({ sync: () => (box.checked = read(state)) });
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
      input.addEventListener("input", () => {
        value.textContent = `${input.value}px`;
        const next = clone(state);
        next.layout.width = Number(input.value);
        preview(next);
      });
      input.addEventListener("change", () => commit(state, false));
      row.append(element("span", "", "Reading width"), input, value);
      controls.push({
        sync() {
          input.value = String(state.layout.width);
          value.textContent = `${state.layout.width}px`;
        },
      });
      return row;
    }

    // Basic view: the four controls most people want.
    basics.append(numberRow("opacity"), numberRow("blur"), colorRow("tint"), numberRow("tintStrength"), numberRow("radius"));

    // Everything else, in plain-language groups.
    for (const [group, title] of GROUPS) {
      moreBody.append(element("p", "ms-group-title", title));
      for (const [key, spec] of Object.entries(schema.NUMBER_FIELDS)) if (spec[6] === group) moreBody.append(numberRow(key));
      for (const [key, spec] of Object.entries(schema.COLOR_FIELDS)) if (spec[2] === group) moreBody.append(colorRow(key));
    }
    moreBody.append(
      element("p", "ms-group-title", "Reading"),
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
      element("p", "ms-group-title", "Space"),
      widthRow(),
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
      toggleRow(
        "Compact spacing",
        (value) => value.layout.compact,
        (next, on) => (next.layout.compact = on),
      ),
      toggleRow(
        "Join the sidebar and top bar into one pane",
        (value) => value.layout.joined,
        (next, on) => (next.layout.joined = on),
      ),
      element("p", "ms-group-title", "Surfaces"),
      toggleRow(
        "Link composer, sidebar and top bar to the conversation",
        (value) => value.linked,
        (next, on) => (next.linked = on),
      ),
      toggleRow(
        "Rich effects (texture, bending, motion)",
        (value) => value.effects,
        (next, on) => (next.effects = on),
      ),
    );
    const scopeRow = element("label", "ascii-toggle-row");
    const scopeBox = element("input");
    scopeBox.type = "checkbox";
    scopeRow.append(scopeBox, element("span", "", "Only for this project"));
    scopeBox.addEventListener("change", () => void setProjectScope(scopeBox.checked));
    moreBody.append(scopeRow);

    // ---- presets ------------------------------------------------------------------------------

    function presetTile(id, name, material) {
      const tile = element("button", "ms-preset");
      tile.type = "button";
      tile.dataset.preset = id;
      tile.title = name;
      const swatch = element("span", "ms-swatch");
      const chip = element("span", "ms-chip");
      swatch.append(chip);
      if (material) {
        // The same renderer as the real surfaces, with the heavy values scaled to thumbnail size.
        renderer.paint(
          chip,
          { ...material, radius: Math.min(material.radius, THUMB_MAX_RADIUS), blur: Math.min(material.blur, THUMB_MAX_BLUR), refraction: 0 },
          { surface: `thumb-${id}` },
        );
      } else {
        swatch.classList.add("is-theme");
      }
      tile.append(swatch, element("span", "ms-name", name));
      tile.addEventListener("click", () => {
        const next = clone(state);
        next.surfaces[editing] = { preset: id, material: material ? clone(material) : next.surfaces[editing].material };
        commit(next);
        say("");
      });
      return tile;
    }

    function renderPresets() {
      presets.replaceChildren(
        presetTile(schema.THEME_PRESET, "Theme", null),
        ...schema.PRESETS.map((entry) => presetTile(entry.id, entry.name, entry.material)),
        ...state.customPresets.map((entry) => presetTile(entry.id, entry.name, entry.material)),
        // An unsaved material being shaped right now gets its own tile, so it is never unlabelled.
        ...(current().preset === "custom" ? [presetTile("custom", "Custom", current().material)] : []),
      );
      markPreset();
    }

    function markPreset() {
      const active = current().preset;
      for (const tile of presets.children) {
        const on = tile.dataset.preset === active;
        tile.classList.toggle("active", on);
        tile.setAttribute("aria-pressed", on ? "true" : "false");
      }
    }

    function renderTabs() {
      const editable = schema.SURFACES.filter((surface) => !(state.linked && schema.LINKED_SURFACES.includes(surface)));
      if (!editable.includes(editing)) editing = "conversation";
      tabs.replaceChildren(
        ...editable.map((surface) => {
          const label = surface === "conversation" && state.linked ? "All surfaces" : schema.SURFACE_LABELS[surface];
          const pill = element("button", `font-pill${surface === editing ? " active" : ""}`, label);
          pill.type = "button";
          pill.addEventListener("click", () => {
            editing = surface;
            sync();
          });
          return pill;
        }),
      );
    }

    // ---- actions ------------------------------------------------------------------------------

    function uniquePresetId(name) {
      const base = name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 28) || "material";
      const taken = new Set([schema.THEME_PRESET, "custom", ...schema.PRESETS.map((entry) => entry.id), ...state.customPresets.map((entry) => entry.id)]);
      let id = base;
      for (let suffix = 2; taken.has(id); suffix++) id = `${base}-${suffix}`;
      return id;
    }

    function addPreset(name, material) {
      if (state.customPresets.length >= schema.MAX_CUSTOM_PRESETS) {
        say(`You can keep ${schema.MAX_CUSTOM_PRESETS} of your own materials; delete one first.`, "error");
        return;
      }
      const cleaned = schema.cleanName(name, "My material");
      const id = uniquePresetId(cleaned);
      const next = clone(state);
      next.customPresets.push({ id, name: cleaned, material: clone(material) });
      next.surfaces[editing] = { preset: id, material: clone(material) };
      commit(next);
      renderPresets();
      say(`Saved "${cleaned}".`);
    }

    function saveAsPreset() {
      const entry = current();
      if (entry.preset === schema.THEME_PRESET) {
        say("Pick or shape a material first; the theme look is not a material.", "error");
        return;
      }
      const name = window.prompt("Name this material", "My material");
      if (name !== null) addPreset(name, entry.material);
    }

    function duplicatePreset() {
      const entry = current();
      const source = schema.findPreset(entry.preset, state.customPresets);
      if (entry.preset === schema.THEME_PRESET) {
        say("Pick a material to duplicate.", "error");
        return;
      }
      addPreset(`${source ? source.name : "Custom"} copy`, entry.material);
    }

    function deletePreset() {
      const id = current().preset;
      const own = state.customPresets.find((entry) => entry.id === id);
      if (!own) {
        say("Only materials you saved can be deleted.", "error");
        return;
      }
      if (!window.confirm(`Delete "${own.name}"?`)) return;
      const next = clone(state);
      next.customPresets = next.customPresets.filter((entry) => entry.id !== id);
      // Surfaces that used it keep their look as an unsaved custom material.
      for (const surface of schema.SURFACES) if (next.surfaces[surface].preset === id) next.surfaces[surface].preset = "custom";
      commit(next);
      renderPresets();
      say(`Deleted "${own.name}".`);
    }

    function undo() {
      const previous = undoStack.pop();
      if (!previous) {
        say("Nothing to undo.");
        return;
      }
      state = previous;
      renderer.render(state);
      persist();
      renderPresets();
      sync();
      say("Undone.");
    }

    function resetSurface() {
      const next = clone(state);
      next.surfaces[editing] = { preset: schema.THEME_PRESET, material: schema.defaultMaterial() };
      commit(next);
      say("Back to the theme's own look.");
    }

    function restoreDefaults() {
      if (!window.confirm("Restore every surface and the layout to the defaults? Your saved materials are kept.")) return;
      commit({ ...schema.defaultState(), customPresets: clone(state.customPresets) });
      say("Defaults restored.");
    }

    function download(name, data) {
      const link = element("a");
      link.href = URL.createObjectURL(new Blob([JSON.stringify(data, null, 2)], { type: "application/json" }));
      link.download = name;
      document.body.append(link);
      link.click();
      link.remove();
      window.setTimeout(() => URL.revokeObjectURL(link.href), 2000);
    }

    function readWallpaper() {
      try {
        return JSON.parse(localStorage.getItem(WALLPAPER_KEY) || "null") || {};
      } catch {
        return {};
      }
    }

    function exportTheme() {
      // The active colour theme and font are named, not copied: they are looked up by id.
      const themeId = typeof activeThemeId === "string" ? activeThemeId : null; // eslint-disable-line no-undef
      const font = typeof activeFontOverride === "string" ? activeFontOverride : null; // eslint-disable-line no-undef
      download("recodeing-workspace-theme.json", schema.buildWorkspaceTheme({ name: "My workspace", theme: themeId, font, wallpaper: readWallpaper(), materials: state }));
      say("Workspace theme exported.");
    }

    function applyWorkspaceTheme(theme) {
      commit(theme.materials);
      renderPresets();
      try {
        localStorage.setItem(WALLPAPER_KEY, JSON.stringify(theme.wallpaper));
      } catch {
        // The wallpaper part is skipped when storage is unavailable.
      }
      const applied = globalThis.RecodeWallpaper?.applySelection?.(theme.wallpaper);
      say(applied ? "Workspace theme applied." : "Materials applied. The wallpaper in this theme applies when the page reloads.");
    }

    function importText(text) {
      const themed = schema.parseWorkspaceTheme(text);
      if (themed.ok) {
        applyWorkspaceTheme(themed.theme);
        return;
      }
      const result = schema.parseImport(text);
      if (!result.ok) {
        say(result.error, "error");
        return;
      }
      if (result.preset) {
        addPreset(result.preset.name, result.preset.material);
        return;
      }
      commit(result.state);
      renderPresets();
      say("Materials imported.");
    }

    importer.addEventListener("change", async () => {
      const [file] = importer.files || [];
      importer.value = "";
      if (!file) return;
      if (file.size > 256 * 1024) {
        say("That file is too large to be material settings.", "error");
        return;
      }
      importText(await file.text());
    });

    actions.append(
      button("Undo", undo),
      button("Reset surface", resetSurface),
      button("Save as…", saveAsPreset),
      button("Duplicate", duplicatePreset),
      button("Delete", deletePreset),
      button("Export", () => {
        download("recodeing-materials.json", state);
        say("Materials exported.");
      }),
      button("Export theme", exportTheme),
      button("Import", () => importer.click()),
      button("Restore defaults", restoreDefaults),
    );

    // ---- project scope --------------------------------------------------------------------------

    async function setProjectScope(on) {
      if (!online) {
        scopeBox.checked = false;
        say("Per-project materials need the local app.", "error");
        return;
      }
      projectScope = on;
      if (!on) {
        try {
          await fetch("/api/appearance/materials?scope=project", { method: "DELETE", headers: apiHeaders(false) });
        } catch {
          say("Could not remove this project's materials.", "error");
        }
      }
      persist();
      say(on ? "These materials now apply to this project only." : "This project follows your global materials again.");
    }

    // ---- refresh ------------------------------------------------------------------------------

    function sync() {
      renderTabs();
      const hasCustomTile = Boolean(presets.querySelector('[data-preset="custom"]'));
      if (hasCustomTile !== (current().preset === "custom") || hasCustomTile) renderPresets();
      for (const control of controls) control.sync();
      scopeBox.checked = projectScope;
      markPreset();
    }

    async function load() {
      const local = readLocal();
      if (local) state = local;
      renderer.render(state); // paint at once from this browser's copy, before the server answers
      renderPresets();
      sync();
      try {
        const response = await fetch("/api/appearance/materials", { headers: apiHeaders(false) });
        const type = response.headers.get("content-type") || "";
        if (!response.ok || !type.includes("application/json")) return;
        const data = await response.json();
        online = true;
        const chosen = data.project || data.global;
        projectScope = Boolean(data.project);
        const checked = chosen ? schema.validateState(chosen) : null;
        if (checked?.ok) {
          state = checked.state;
          renderer.render(state);
          renderPresets();
        }
        sync();
      } catch {
        online = false; // the browser-only build keeps materials in this browser
      }
    }
    void load();

    const controller = {
      /** For tests and for other parts of the app that want to read or set materials. */
      getState: () => clone(state),
      setState: (next) => commit(next),
      importText,
    };
    globalThis.RecodeMaterialStudio.current = controller;
    return controller;
  }

  globalThis.RecodeMaterialStudio = { init, current: null };
})();

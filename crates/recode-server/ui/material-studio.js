"use strict";

// The Appearance panel's core: it owns the appearance state (load, edit, undo, cancel, save)
// and hands every change to the renderer straight away, so the workspace is the preview.
//
// The sections of the panel live in their own files and register here before `init` runs:
//   appearance-gallery.js        looks (complete presets), mixing, custom looks
//   appearance-sections.js       areas and the Material, Shape, Color and Depth sections
//   appearance-hover-panel.js    hover styles with sample buttons
// Each gets a small context (`ctx`) to read the state and commit changes through, so there is
// one path from a control to the screen and to disk.
//
// Limits: undo covers this visit only. Cancel returns to how things looked when the
// Appearance menu was opened, not to an earlier visit. "Only for this project" needs the local
// app; the browser-only build keeps one appearance in this browser. A workspace theme carries
// the wallpaper's dim and blur but no wallpaper, because a wallpaper file lives on one machine.

(() => {
  const schema = globalThis.RecodeMaterialSchema;
  const renderer = globalThis.RecodeMaterial;
  const appearance = globalThis.RecodeAppearanceSchema;
  if (!schema || !renderer || !appearance) return;

  const STORAGE_KEY = "recode-materials";
  const WALLPAPER_KEY = "recode-wallpaper";
  // Set while this browser holds a change the app has not stored yet, so a reload straight after
  // a change keeps the change instead of the app's older copy.
  const UNSAVED_KEY = "recode-materials-unsaved";
  const SAVE_DEBOUNCE_MS = 400;
  const MAX_UNDO = 30;
  const MAX_IMPORT_BYTES = 256 * 1024;

  const clone = (value) => JSON.parse(JSON.stringify(value));
  const same = (left, right) => JSON.stringify(left) === JSON.stringify(right);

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

  /** An id made from a name that is not in `taken`: "night-shift", "night-shift-2", ... */
  function uniqueId(name, taken, fallback) {
    const base = name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 28) || fallback;
    let id = base;
    for (let suffix = 2; taken.has(id); suffix++) id = `${base}-${suffix}`;
    return id;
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

  /** What makes a control the same control after its list is rebuilt. */
  function focusKey(node) {
    const owner = node.closest("[data-look], [data-preset], [data-area]");
    const id = owner ? owner.dataset.look || owner.dataset.preset || owner.dataset.area : "";
    return `${id}|${node.tagName}|${node.textContent.trim()}`;
  }

  /**
   * Rebuild the children of `container` without dropping keyboard focus: the same control gets
   * focus back, or `fallback()` does when that control is gone.
   */
  function keepFocus(container, rebuild, fallback) {
    const active = document.activeElement;
    const inside = active instanceof HTMLElement && container.contains(active);
    const key = inside ? focusKey(active) : null;
    rebuild();
    if (!inside || container.contains(active)) return;
    const match = [...container.querySelectorAll("button, input, select")].find((node) => focusKey(node) === key);
    (match || fallback?.())?.focus({ preventScroll: true });
  }

  const ui = { element, button, uniqueId, download, keepFocus };

  function init(options) {
    const mount = document.getElementById("material-studio");
    if (!mount) return null;
    const apiHeaders = options.apiHeaders;
    let state = schema.defaultState();
    let online = false;
    let projectScope = false;
    let saveTimer = 0;
    let openSnapshot = null; // the appearance when the menu was last opened, for Cancel
    const undoStack = [];
    const panels = [];

    // ---- persistence --------------------------------------------------------------------------

    function readLocal() {
      try {
        const checked = schema.validateState(JSON.parse(localStorage.getItem(STORAGE_KEY) || "null"));
        return checked.ok ? checked.state : null;
      } catch {
        return null;
      }
    }

    function markUnsaved(on) {
      try {
        if (on) localStorage.setItem(UNSAVED_KEY, "1");
        else localStorage.removeItem(UNSAVED_KEY);
      } catch {
        // Without storage there is no local copy to prefer.
      }
    }

    function hasUnsaved() {
      try {
        return localStorage.getItem(UNSAVED_KEY) === "1";
      } catch {
        return false;
      }
    }

    async function sendToServer(keepalive = false) {
      saveTimer = 0;
      const sent = state;
      try {
        const response = await fetch("/api/appearance/materials", {
          method: "POST",
          headers: apiHeaders(true),
          body: JSON.stringify({ scope: projectScope ? "project" : "global", state: sent }),
          keepalive,
        });
        if (!response.ok) {
          const data = await response.json().catch(() => ({}));
          say(data.message || "Could not save your appearance.", "error");
          return;
        }
        if (sent === state) markUnsaved(false);
      } catch {
        say("Could not save your appearance.", "error");
      }
    }

    function writeLocal() {
      try {
        localStorage.setItem(STORAGE_KEY, JSON.stringify(state));
      } catch {
        // Storage can be unavailable; the appearance then lasts for this visit only.
      }
    }

    function persist() {
      writeLocal();
      if (!online) return;
      markUnsaved(true);
      window.clearTimeout(saveTimer);
      saveTimer = window.setTimeout(() => void sendToServer(), SAVE_DEBOUNCE_MS);
    }

    // A change made just before the page closes is sent at once rather than dropped.
    window.addEventListener("pagehide", () => {
      if (!saveTimer) return;
      window.clearTimeout(saveTimer);
      void sendToServer(true);
    });

    function pushUndo(previous) {
      undoStack.push(previous);
      if (undoStack.length > MAX_UNDO) undoStack.shift();
    }

    /** Replace the state with a validated copy of `next`. Returns false when it was refused. */
    function commit(next, { remember = true } = {}) {
      const checked = schema.validateState(next);
      if (!checked.ok) {
        say(checked.error, "error");
        return false;
      }
      if (remember && !same(checked.state, state)) pushUndo(clone(state));
      state = checked.state;
      renderer.render(state);
      persist();
      refresh();
      return true;
    }

    /** A live change while a slider moves: shown and saved at once, but not an undo step. */
    function preview(next) {
      state = next;
      renderer.render(state);
      persist();
    }

    // ---- DOM ----------------------------------------------------------------------------------

    const status = element("p", "ms-status");
    status.setAttribute("aria-live", "polite");

    function say(message, tone) {
      status.textContent = message;
      status.dataset.tone = tone || "";
    }

    function refresh() {
      for (const panel of panels) panel.sync();
      syncActions();
    }

    /** Tell the sections the whole state is being replaced (undo, cancel, import, load). */
    function replaced() {
      for (const panel of panels) panel.onReplace?.();
    }

    const ctx = {
      schema,
      appearance,
      renderer,
      ui,
      clone,
      get state() {
        return state;
      },
      commit,
      preview,
      pushUndo,
      say,
      refresh,
    };

    for (const name of ["gallery", "sections", "hover"]) {
      const build = globalThis.RecodeMaterialStudio.panels[name];
      if (typeof build === "function") panels.push(build(ctx));
    }

    // ---- actions ------------------------------------------------------------------------------

    const importer = element("input");
    importer.type = "file";
    importer.accept = ".json,application/json";
    importer.hidden = true;

    function undo() {
      const previous = undoStack.pop();
      if (!previous) {
        say("Nothing to undo.");
        return;
      }
      replaced();
      state = previous;
      renderer.render(state);
      persist();
      refresh();
      say("Undone.");
    }

    /** How things looked when the menu opened, keeping what was saved since. */
    const cancelTarget = () => (openSnapshot ? schema.withSavedFrom(openSnapshot, state) : null);

    function cancelChanges() {
      const target = cancelTarget();
      if (!target || same(target, state)) {
        say("Nothing has changed since you opened Appearance.");
        return;
      }
      replaced();
      commit(clone(target));
      say("Back to how it looked when you opened Appearance. Looks and materials you saved are kept.");
    }

    function restoreDefaults() {
      if (!window.confirm("Restore every area, button style, colour and hover to the defaults? Your saved materials, looks and styles are kept.")) return;
      replaced();
      commit({ ...schema.defaultState(), customPresets: clone(state.customPresets), customLooks: clone(state.customLooks), styleOverrides: clone(state.styleOverrides) });
      say("Defaults restored.");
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
      replaced();
      commit(schema.withOwnStyles(theme.materials, state));
      try {
        localStorage.setItem(WALLPAPER_KEY, JSON.stringify(theme.wallpaper));
      } catch {
        // The wallpaper part is skipped when storage is unavailable.
      }
      const applied = globalThis.RecodeWallpaper?.applySelection?.(theme.wallpaper);
      say(applied ? "Workspace theme applied." : "Appearance applied. The wallpaper in this theme applies when the page reloads.");
    }

    function addCustomPreset(name, material) {
      if (state.customPresets.length >= schema.MAX_CUSTOM_PRESETS) {
        say(`You can keep ${schema.MAX_CUSTOM_PRESETS} of your own materials; delete one first.`, "error");
        return null;
      }
      const cleaned = schema.cleanName(name, "My material");
      const taken = new Set([schema.THEME_PRESET, "custom", ...schema.PRESETS.map((entry) => entry.id), ...state.customPresets.map((entry) => entry.id)]);
      const id = uniqueId(cleaned, taken, "material");
      const next = clone(state);
      next.customPresets.push({ id, name: cleaned, material: clone(material) });
      return commit(next) ? id : null;
    }

    function addCustomLook(look) {
      if (state.customLooks.length >= appearance.MAX_CUSTOM_LOOKS) {
        say(`You can keep ${appearance.MAX_CUSTOM_LOOKS} of your own looks; delete one first.`, "error");
        return null;
      }
      const name = schema.cleanName(look.name, "My look");
      const taken = new Set([...appearance.BUILT_IN_LOOK_IDS, ...state.customLooks.map((entry) => entry.id)]);
      const id = uniqueId(name, taken, "look");
      const checked = schema.validateLook({ ...look, id, name });
      if (!checked) return null;
      const next = clone(state);
      next.customLooks.push(checked);
      return commit(next) ? id : null;
    }

    ctx.addCustomPreset = addCustomPreset;
    ctx.addCustomLook = addCustomLook;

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
      if (result.look) {
        if (addCustomLook(result.look)) say(`Added the look "${result.look.name}".`);
        return;
      }
      if (result.preset) {
        if (addCustomPreset(result.preset.name, result.preset.material)) say(`Added the material "${result.preset.name}".`);
        return;
      }
      replaced();
      if (commit(schema.withOwnStyles(result.state, state))) say("Appearance imported.");
    }

    importer.addEventListener("change", async () => {
      const [file] = importer.files || [];
      importer.value = "";
      if (!file) return;
      if (file.size > MAX_IMPORT_BYTES) {
        say("That file is too large to be appearance settings.", "error");
        return;
      }
      try {
        importText(await file.text());
      } catch {
        say("Could not read that file.", "error");
      }
    });

    const cancelButton = button("Cancel changes", cancelChanges);
    cancelButton.title = "Go back to how everything looked when you opened Appearance";
    const actions = element("div", "ms-actions ap-footer");
    actions.append(
      button("Undo", undo),
      cancelButton,
      button("Export", () => {
        download("recodeing-appearance.json", state);
        say("Appearance exported.");
      }),
      button("Export theme", exportTheme),
      button("Import", () => importer.click()),
      button("Restore defaults", restoreDefaults),
    );

    function syncActions() {
      const target = cancelTarget();
      cancelButton.disabled = !target || same(target, state);
    }

    // ---- project scope --------------------------------------------------------------------------

    const scopeRow = element("label", "ascii-toggle-row");
    const scopeBox = element("input");
    scopeBox.type = "checkbox";
    scopeRow.append(scopeBox, element("span", "", "Only for this project"));
    scopeBox.addEventListener("change", () => void setProjectScope(scopeBox.checked));

    async function setProjectScope(on) {
      if (!online) {
        scopeBox.checked = false;
        say("A per-project appearance needs the local app.", "error");
        return;
      }
      projectScope = on;
      if (on) {
        persist();
        say("This appearance now applies to this project only.");
        return;
      }
      window.clearTimeout(saveTimer); // a pending save belongs to the project copy being removed
      saveTimer = 0;
      try {
        const removed = await fetch("/api/appearance/materials?scope=project", { method: "DELETE", headers: apiHeaders(false) });
        if (!removed.ok) throw new Error(`HTTP ${removed.status}`);
        const response = await fetch("/api/appearance/materials", { headers: apiHeaders(false) });
        if (!response.ok) throw new Error(`HTTP ${response.status}`);
        const data = await response.json();
        // Show the global appearance, not the project's, and keep what was saved in the project.
        const left = schema.leaveProject(data.global, state);
        replaced();
        state = left.state;
        renderer.render(state);
        if (left.send) persist();
        else writeLocal();
        markUnsaved(left.send);
        refresh();
        say("This project follows your global appearance again.");
      } catch {
        say("Could not switch this project back to your global appearance.", "error");
      }
    }

    panels.push({ sync: () => (scopeBox.checked = projectScope) });
    mount.replaceChildren(...panels.map((panel) => panel.node).filter(Boolean), actions, scopeRow, status, importer);

    // ---- the menu opening and closing ----------------------------------------------------------

    const popover = mount.closest(".theme-popover");
    function watchMenu() {
      if (!popover) return;
      const onToggle = () => {
        const open = !popover.hidden;
        globalThis.RecodeAppearance?.setPreviewing(open);
        if (open) openSnapshot = clone(state);
        syncActions();
      };
      new MutationObserver(onToggle).observe(popover, { attributes: true, attributeFilter: ["hidden"] });
      onToggle();
    }

    // ---- load ---------------------------------------------------------------------------------

    async function load() {
      const local = readLocal();
      if (local) state = local;
      renderer.render(state); // paint at once from this browser's copy, before the server answers
      refresh();
      const shownFirst = state;
      try {
        const response = await fetch("/api/appearance/materials", { headers: apiHeaders(false) });
        const type = response.headers.get("content-type") || "";
        if (!type.includes("application/json")) return;
        const data = await response.json();
        if (!response.ok) {
          say(data.message || "Your saved appearance could not be loaded.", "error");
          return;
        }
        online = true;
        projectScope = Boolean(data.project);
        const chosen = schema.chooseLoaded({
          current: state,
          // This browser's copy is newer than the app's when it holds a change the app never
          // stored, or when something was changed while this request was out.
          keepCurrent: (local !== null && hasUnsaved()) || state !== shownFirst,
          stored: data.project || data.global,
        });
        if (chosen.state !== state) {
          replaced();
          state = chosen.state;
          renderer.render(state);
          if (popover && !popover.hidden) openSnapshot = clone(state);
        }
        if (chosen.send) persist();
        refresh();
      } catch {
        online = false; // the browser-only build keeps the appearance in this browser
      }
    }
    watchMenu();
    void load();

    const controller = {
      /** For tests and for other parts of the app that want to read or set the appearance. */
      getState: () => clone(state),
      setState: (next) => commit(next),
      importText,
    };
    globalThis.RecodeMaterialStudio.current = controller;
    return controller;
  }

  globalThis.RecodeMaterialStudio = { init, current: null, panels: {}, ui };
})();

"use strict";

// The Appearance panel's looks: complete presets shown as miniature windows.
//
// Clicking a look's window tries the whole look: material, button styles, colours, hover and
// spacing. A banner then offers Keep or Restore previous, and Restore goes back to how things
// were before the first look of this try. "Material" and "Buttons" take just that part of a
// look, so one look's window material can be mixed with another's buttons. Your own looks can
// be saved from the current appearance, duplicated, renamed, deleted and shared as a file.
//
// Limits: a miniature shows the look's frame material, sidebar and toolbar styles, accent and
// input surface; hover effects are not animated in it.

(() => {
  const studio = globalThis.RecodeMaterialStudio;
  if (!studio) return;

  const MINI_RADIUS_SCALE = 0.5;
  const MINI_MAX_BLUR = 8;
  const MINI_ITEMS = 3;
  const MINI_BUTTONS = 3;
  const MINI_LINES = 2;

  studio.panels.gallery = (ctx) => {
    const { schema, appearance, renderer, clone } = ctx;
    const { element, button, download } = ctx.ui;
    const optionOn = new Map(); // look id -> whether its optional extra is ticked
    let trial = null; // { before, name } while a look is being tried
    let signature = "";

    const small = (material) => ({
      ...material,
      radius: Math.round(material.radius * MINI_RADIUS_SCALE),
      blur: Math.min(material.blur, MINI_MAX_BLUR),
      refraction: 0,
    });

    // ---- a miniature window --------------------------------------------------------------------

    function miniature(look) {
      const mini = element("span", "ap-mini");
      mini.dataset.nav = look.chrome.nav;
      mini.dataset.toolbar = look.chrome.toolbar;
      mini.dataset.input = look.chrome.input;
      if (look.chrome.accent) mini.style.setProperty("--ap-mini-accent", look.chrome.accent);
      const frame = look.materials.all;
      const content = look.materials.conversation || frame;
      const windowPane = element("span", "ap-mini-window");
      const side = element("span", "ap-mini-side");
      for (let index = 0; index < MINI_ITEMS; index++) {
        side.append(element("i", `ap-mini-item${index === 0 ? " is-active" : ""}`));
      }
      const main = element("span", "ap-mini-main");
      const bar = element("span", "ap-mini-bar");
      for (let index = 0; index < MINI_BUTTONS; index++) bar.append(element("i", "ap-mini-btn"));
      const body = element("span", "ap-mini-content");
      for (let index = 0; index < MINI_LINES; index++) body.append(element("i", "ap-mini-line"));
      main.append(bar, body, element("span", "ap-mini-input"));
      windowPane.append(side, main);
      mini.append(windowPane);
      if (frame) {
        renderer.paint(side, small(frame), { surface: `look-${look.id}-frame` });
        renderer.paint(bar, small(frame), { surface: `look-${look.id}-bar` });
      }
      if (content) renderer.paint(body, small(content), { surface: `look-${look.id}-content` });
      if (look.chrome.ink) body.style.setProperty("--ap-mini-ink", look.chrome.ink);
      return mini;
    }

    // ---- applying ------------------------------------------------------------------------------

    function apply(look, parts) {
      const whole = parts.length === appearance.ALL_PARTS.length;
      if (whole && !trial) trial = { before: clone(ctx.state) };
      if (trial) trial.name = look.name;
      const next = appearance.applyLook(ctx.state, look, parts, { option: optionOn.get(look.id) === true });
      if (!ctx.commit(next)) return;
      const what = whole ? `the whole ${look.name} look` : parts.includes("material") ? `${look.name}'s material` : `${look.name}'s buttons`;
      ctx.say(`Using ${what}.`);
    }

    function keep() {
      trial = null;
      ctx.refresh();
      ctx.say("Kept.");
    }

    function restore() {
      if (!trial) return;
      const before = trial.before;
      trial = null;
      // Back in appearance only: looks and materials saved while trying stay saved.
      ctx.commit(schema.withSavedFrom(before, ctx.state));
      ctx.say("Back to your previous appearance.");
    }

    // ---- your own looks ------------------------------------------------------------------------

    function saveCurrent() {
      const name = window.prompt("Name this look", "My look");
      if (name === null) return;
      const id = ctx.addCustomLook(appearance.captureLook(ctx.state, name, "draft"));
      if (id) ctx.say(`Saved the look "${schema.cleanName(name, "My look")}".`);
    }

    function duplicate(look) {
      const { option, ...copy } = clone(look);
      const id = ctx.addCustomLook({ ...copy, name: `${look.name} copy` });
      if (id) ctx.say(`Made "${look.name} copy". Rename it to make it yours.`);
    }

    function rename(look) {
      const name = window.prompt("Rename this look", look.name);
      if (name === null) return;
      const next = clone(ctx.state);
      const target = next.customLooks.find((entry) => entry.id === look.id);
      if (!target) return;
      target.name = schema.cleanName(name, look.name);
      ctx.commit(next);
    }

    function remove(look) {
      if (!window.confirm(`Delete the look "${look.name}"?`)) return;
      const next = clone(ctx.state);
      next.customLooks = next.customLooks.filter((entry) => entry.id !== look.id);
      ctx.commit(next);
      ctx.say(`Deleted "${look.name}". Your current appearance is unchanged.`);
    }

    function share(look) {
      download(`${look.id}.recodeing-look.json`, appearance.lookFile(look));
      ctx.say(`Exported "${look.name}".`);
    }

    // ---- cards ---------------------------------------------------------------------------------

    function card(look, own) {
      const item = element("div", "ap-look");
      item.dataset.look = look.id;
      item.setAttribute("role", "group");
      item.setAttribute("aria-label", look.name);
      const tryButton = element("button", "ap-look-try");
      tryButton.type = "button";
      tryButton.title = `Try the whole ${look.name} look`;
      tryButton.append(miniature(look));
      tryButton.addEventListener("click", () => apply(look, appearance.ALL_PARTS));
      const title = element("div", "ap-look-title");
      title.append(element("span", "ap-look-name", look.name), element("span", "ap-look-badge"));
      item.append(tryButton, title);
      if (look.hint) item.append(element("span", "ap-look-hint", look.hint));
      if (look.option) {
        const row = element("label", "ap-look-option");
        const box = element("input");
        box.type = "checkbox";
        box.checked = optionOn.get(look.id) === true;
        box.addEventListener("change", () => optionOn.set(look.id, box.checked));
        row.append(box, element("span", "", look.option.name));
        item.append(row);
      }
      const actions = element("div", "ap-look-actions");
      const material = button("Material", () => apply(look, ["material"]), "ap-chip");
      material.title = `Use only ${look.name}'s window material`;
      const buttons = button("Buttons", () => apply(look, ["buttons"]), "ap-chip");
      buttons.title = `Use only ${look.name}'s sidebar and toolbar buttons`;
      actions.append(material, buttons, button("Duplicate", () => duplicate(look), "ap-chip"));
      if (own) actions.append(button("Rename", () => rename(look), "ap-chip"), button("Delete", () => remove(look), "ap-chip"));
      actions.append(button("Export", () => share(look), "ap-chip"));
      item.append(actions);
      return item;
    }

    // ---- layout --------------------------------------------------------------------------------

    const head = element("div", "theme-pop-label");
    head.append(element("span", "", "Looks"), element("span", "theme-pop-hint", "complete presets you can try and mix"));
    const banner = element("div", "ap-trial");
    banner.setAttribute("role", "status");
    const bannerText = element("span");
    banner.append(bannerText, button("Keep", keep, "button btn-xs primary"), button("Restore previous", restore, "button quiet btn-xs"));
    const grid = element("div", "ap-looks");
    const footer = element("div", "ms-actions");
    footer.append(button("Save current as a look…", saveCurrent));
    const node = element("section", "ap-gallery");
    node.setAttribute("aria-label", "Looks");
    node.append(head, banner, grid, footer);

    function sync() {
      const state = ctx.state;
      const next = JSON.stringify(state.customLooks);
      if (next !== signature) {
        signature = next;
        const cards = [...schema.LOOKS.map((look) => card(look, false)), ...state.customLooks.map((look) => card(look, true))];
        ctx.ui.keepFocus(
          grid,
          () => grid.replaceChildren(...cards),
          () => grid.querySelector(".ap-look-try"),
        );
      }
      for (const item of grid.children) {
        const id = item.dataset.look;
        const badge = item.querySelector(".ap-look-badge");
        const whole = state.look.id === id;
        const parts = [state.look.material === id ? "material" : "", state.look.buttons === id ? "buttons" : ""].filter(Boolean);
        badge.textContent = whole ? "In use" : parts.length ? `${parts.join(" + ")}` : "";
        item.classList.toggle("is-current", whole);
        item.classList.toggle("is-partial", !whole && parts.length > 0);
      }
      banner.hidden = !trial;
      if (trial) bannerText.textContent = `Trying ${trial.name}.`;
    }

    /** Undo, Cancel, an import or another whole-state change ends a try: there is no "previous" any more. */
    function onReplace() {
      trial = null;
    }

    return { node, sync, onReplace };
  };
})();

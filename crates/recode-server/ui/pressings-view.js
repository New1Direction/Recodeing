// The Pressings view: frames the Pressings gallery that `recode press serve` runs on its own
// origin, sends it the dashboard's colours, and answers its "Ask an agent" button by putting a
// starting line in the message box. It never sends a message.
//
// The frame is not sandboxed: the gallery is Recodeing's own page on its own origin, and it
// needs its own storage for the token. Messages from it count only when they come from that
// frame and that origin.
(function () {
  "use strict";

  const ASK_TEXT = "Make a page and publish it with publish_pressing: ";
  /** Gallery name → the dashboard variable it takes its value from. */
  const THEME_VARS = {
    bg: "--bg",
    panel: "--panel",
    card: "--card",
    text: "--text",
    muted: "--muted",
    dim: "--dim",
    border: "--border",
    accent: "--mint",
    "accent-soft": "--mint-soft",
    "accent-border": "--mint-border",
    "accent-ink": "--mint-ink",
    danger: "--coral",
    "danger-soft": "--coral-soft",
    radius: "--radius",
    "display-tracking": "--display-tracking",
    "font-ui": "--font-ui",
    "font-display": "--font-display",
  };
  /** The dashboard surface whose material the gallery's panels copy: the side panel. */
  const PANEL_SURFACE = "inspector";

  /**
   * What the gallery is sent: the theme's values, each on one line, and the panel material as
   * drawn without blur (`flat`, from RecodeMaterial.flat), or nothing when the theme draws panels.
   */
  function themeVars(style, flat) {
    const vars = {};
    for (const [name, variable] of Object.entries(THEME_VARS)) {
      const value = String(style.getPropertyValue(variable) || "").replace(/\s+/g, " ").trim();
      if (value) vars[name] = value;
    }
    if (!flat) return vars;
    return {
      ...vars,
      "mat-tint": flat.tint,
      "mat-tint-pct": `${flat.tintPct}%`,
      "mat-opacity-pct": `${flat.opacityPct}%`,
      "mat-edge": flat.borderColor,
      "mat-edge-pct": `${flat.borderPct}%`,
      "mat-radius": `${flat.radius}px`,
    };
  }

  function create(deps) {
    const { document, window, fetch, getComputedStyle, MutationObserver } = deps;
    const state = { origin: null, frame: null, panel: null, observing: false };

    function postTheme() {
      if (!state.frame || !state.origin) return;
      const flat = deps.flatSurface ? deps.flatSurface(PANEL_SURFACE) : null;
      const vars = themeVars(getComputedStyle(document.documentElement), flat);
      state.frame.contentWindow?.postMessage({ type: "recode:pressings:theme", vars }, state.origin);
    }

    function ask() {
      const composer = deps.composer;
      if (!composer) return;
      deps.showChat();
      const draft = String(composer.value || "");
      if (!draft.startsWith(ASK_TEXT)) composer.value = ASK_TEXT + draft;
      composer.focus();
      composer.dispatchEvent(new Event("input", { bubbles: true }));
    }

    function onMessage(event) {
      if (!state.frame || !state.origin) return;
      if (event.source !== state.frame.contentWindow || event.origin !== state.origin) return;
      if (event.data?.type === "recode:pressings:ask") ask();
    }

    /** The screen while there is no gallery: what it is for, and what is in the way. */
    function say(panel, title, text = "") {
      panel.classList.toggle("has-gallery", false);
      const again = document.createElement("button");
      again.type = "button";
      again.className = "button";
      again.textContent = "Look again";
      again.addEventListener("click", () => void open(panel));
      const nothing = deps.emptyScreen(title, text, ...(text ? [again] : []));
      panel.replaceChildren(deps.screenHead("Pressings", "Pages that your agents published on this computer. Open one, or ask for a new one."), nothing);
    }

    async function session() {
      const response = await fetch("/api/pressings/session", {
        method: "POST",
        headers: deps.apiHeaders(),
      });
      if (!response.ok) throw new Error(`the dashboard answered ${response.status}`);
      return response.json();
    }

    async function open(panel) {
      if (state.frame && state.panel === panel) {
        postTheme();
        return;
      }
      state.panel = panel;
      say(panel, "Opening the pages…");
      let body;
      try {
        body = await session();
      } catch (error) {
        say(panel, "Pressings did not open", `${error.message}.`);
        return;
      }
      if (typeof body?.origin !== "string" || typeof body.token !== "string") {
        if (typeof body?.message === "string") say(panel, "Pressings did not open", body.message);
        else say(panel, "Pressings is not running", "It did not start together with Recodeing. Close Recodeing and open it again.");
        return;
      }
      state.origin = body.origin;
      const frame = document.createElement("iframe");
      frame.className = "pressings-frame";
      frame.title = "Pressings";
      frame.src = `${body.origin}/#token=${body.token}`;
      frame.addEventListener("load", postTheme);
      state.frame = frame;
      panel.classList.toggle("has-gallery", true);
      panel.replaceChildren(frame);
      if (!state.observing) {
        state.observing = true;
        window.addEventListener("message", onMessage);
        new MutationObserver(postTheme).observe(document.documentElement, {
          attributes: true,
          attributeFilter: ["style", "class", "data-theme", "data-theme-mode", "data-font"],
        });
      }
    }

    return { open };
  }

  const api = { ASK_TEXT, themeVars, create };
  if (typeof module === "object" && module.exports) {
    module.exports = api;
    return;
  }
  let view = null;
  globalThis.RecodePressings = {
    /** `deps`: `{apiHeaders, showChat, composer}` from the dashboard. */
    open(panel, deps) {
      view ||= create({
        document,
        window,
        fetch: (...args) => globalThis.fetch(...args),
        getComputedStyle: (node) => globalThis.getComputedStyle(node),
        MutationObserver: globalThis.MutationObserver,
        flatSurface: (surface) => globalThis.RecodeMaterial?.flat?.(surface) || null,
        screenHead,
        emptyScreen,
        ...deps,
      });
      return view.open(panel);
    },
  };
})();

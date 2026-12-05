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
  /** Gallery name → the dashboard variable it takes its colour from. */
  const THEME_VARS = {
    bg: "--bg",
    panel: "--panel",
    card: "--card",
    text: "--text",
    muted: "--muted",
    border: "--border",
    accent: "--mint",
  };
  const NOT_RUNNING =
    "Pressings isn't running on this Mac. Run `recode press serve` in a terminal, then open this view again.";

  function themeVars(style) {
    const vars = {};
    for (const [name, variable] of Object.entries(THEME_VARS)) {
      const value = String(style.getPropertyValue(variable) || "").trim();
      if (value) vars[name] = value;
    }
    return vars;
  }

  function create(deps) {
    const { document, window, fetch, getComputedStyle, MutationObserver } = deps;
    const state = { origin: null, frame: null, panel: null, observing: false };

    function postTheme() {
      if (!state.frame || !state.origin) return;
      const vars = themeVars(getComputedStyle(document.documentElement));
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

    function say(panel, text) {
      const note = document.createElement("p");
      note.className = "pressings-note";
      note.textContent = text;
      panel.replaceChildren(note);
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
      say(panel, "Opening Pressings…");
      let body;
      try {
        body = await session();
      } catch (error) {
        say(panel, `Pressings did not open: ${error.message}`);
        return;
      }
      if (typeof body?.origin !== "string" || typeof body.token !== "string") {
        say(panel, typeof body?.message === "string" ? body.message : NOT_RUNNING);
        return;
      }
      state.origin = body.origin;
      const frame = document.createElement("iframe");
      frame.className = "pressings-frame";
      frame.title = "Pressings";
      frame.src = `${body.origin}/#token=${body.token}`;
      frame.addEventListener("load", postTheme);
      state.frame = frame;
      panel.replaceChildren(frame);
      if (!state.observing) {
        state.observing = true;
        window.addEventListener("message", onMessage);
        new MutationObserver(postTheme).observe(document.documentElement, {
          attributes: true,
          attributeFilter: ["style", "class", "data-theme"],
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
        ...deps,
      });
      return view.open(panel);
    },
  };
})();

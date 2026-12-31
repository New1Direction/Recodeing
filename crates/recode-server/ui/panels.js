"use strict";
// Home panels: pages an agent published that the person put on Home, with live data they allowed.
// `RecodePanels.mount(slot, deps)` fills a slot that stays on the page while Home is drawn anew around it,
// because a frame that is moved or replaced starts again.
//
// The page in a frame is an agent's. It gets messages and sends two kinds back, and counts only when it is
// the frame this file made. What it may read is decided by the server (panels_api.rs), and so is where its
// frame may go. Its title is written as text, outside the frame.
(() => {
  const EVERY_MS = 5000;
  const MIN_HEIGHT = 80;
  const MAX_HEIGHT = 900;
  const NEW_TEXT = "Make a live panel for my Recodeing Home that shows ";
  const changeText = (panel) =>
    `Change my Home panel “${panel.title}” (pressing ${panel.id}, live version ${panel.version}): `;

  /** `{ name: what }` pairs as one sentence. */
  const inWords = (reads) => reads.map((read) => read.what).join("; ");
  const clampHeight = (px) =>
    Number.isFinite(px) ? Math.round(Math.min(MAX_HEIGHT, Math.max(MIN_HEIGHT, px))) : null;

  function create(slot, deps) {
    const { document, api, compose, isOpen, setInterval } = deps;
    /** Pinned panels by id: `{ card, frame, url, panel, … }`. */
    const cards = new Map();
    let latest = {};
    let asked = 0;

    function make(tag, className, text) {
      const node = document.createElement(tag);
      if (className) node.className = className;
      if (text !== undefined) node.textContent = text;
      return node;
    }

    function button(label, onClick, className = "pill-btn") {
      const node = make("button", className, label);
      node.type = "button";
      node.addEventListener("click", () => void onClick(node));
      return node;
    }

    const head = make("div", "home-sec-head");
    head.append(make("h2", "", "Panels"), button("New panel…", () => compose(NEW_TEXT)));
    const note = make("p", "home-panels-note");
    note.setAttribute("role", "status");
    note.hidden = true;
    const offers = make("div", "home-panels-offers");
    const grid = make("div", "home-panels-grid");
    slot.append(head, note, offers, grid);

    function say(text) {
      note.textContent = text || "";
      note.hidden = !text;
    }

    /** One change the person asked for. The answer is the list as it is then. */
    async function change(what, body, node) {
      if (node) node.disabled = true;
      asked += 1;
      try {
        show(await api("POST", `/api/panels/${what}`, body));
        say("");
        await sendData();
      } catch (error) {
        say(error.message);
      } finally {
        if (node) node.disabled = false;
      }
    }

    const theme = () => (document.documentElement.dataset.themeMode === "light" ? "light" : "dark");

    /** The panel's own window, inside the page that holds its frame. */
    function innerWindow(held) {
      try {
        return held.frame.contentWindow?.frames?.[0] || null;
      } catch {
        return null;
      }
    }

    function send(held) {
      const data = latest[held.panel.id];
      // The panel has an origin of its own that no address names, hence "*". Its frame can show nothing else.
      if (data) innerWindow(held)?.postMessage({ type: "recode:panel:data", ...data }, "*");
    }

    function hear(held, event) {
      if (event.source !== innerWindow(held)) return;
      if (event.data?.type === "recode:panel:ready") send(held);
      if (event.data?.type === "recode:panel:height") {
        const px = clampHeight(event.data.px);
        if (px) held.frame.style.height = `${px}px`;
      }
    }

    function build(panel) {
      const held = { panel, url: "" };
      const card = make("article", "home-panel");
      const bar = make("div", "home-panel-bar");
      held.title = make("h3", "home-panel-title");
      const acts = make("div", "home-panel-acts");
      held.undo = button("Undo last change", (node) =>
        change("undo", { id: held.panel.id, version: held.panel.version }, node));
      acts.append(
        button("Change…", () => compose(changeText(held.panel))),
        held.undo,
        button("Remove", (node) => change("unpin", { id: held.panel.id }, node)),
      );
      bar.append(held.title, acts);
      held.ask = make("div", "home-panel-ask");
      held.frame = make("iframe", "home-panel-frame");
      held.frame.addEventListener("load", () => {
        // The page around the panel is ours and has our origin, so its messages can be heard here.
        held.frame.contentWindow?.addEventListener("message", (event) => hear(held, event));
        send(held);
      });
      card.append(bar, held.ask, held.frame);
      held.card = card;
      return held;
    }

    const missing = (names) =>
      `It also asks for ${names.join(", ")}, which this version of Recodeing does not have.`;

    function update(held, panel) {
      held.panel = panel;
      held.title.textContent = panel.title;
      held.frame.title = `Panel: ${panel.title}`;
      held.undo.hidden = !panel.can_undo;
      const parts = [];
      if (panel.waiting.length) {
        const allow = panel.waiting.map((read) => read.name);
        parts.push(
          make("span", "", `This panel also asks to read ${inWords(panel.waiting)}.`),
          button("Allow", (node) => change("pin", { id: panel.id, allow }, node), "button quiet btn-xs"),
        );
      }
      if (panel.unknown.length) parts.push(make("span", "", missing(panel.unknown)));
      held.ask.replaceChildren(...parts);
      held.ask.hidden = parts.length === 0;
      const url = `${panel.url}?theme=${theme()}`;
      if (held.url !== url) {
        held.url = url;
        held.frame.src = url;
      }
    }

    function offerCard(offer) {
      const card = make("article", "home-panel-offer");
      const text = make("div");
      text.append(make("strong", "", offer.title), make("p", "", offer.reads.length
        ? `An agent made this panel. On Home it could read ${inWords(offer.reads)}. It cannot send them anywhere.`
        : "An agent made this panel. It asks to read nothing."));
      if (offer.unknown.length) text.append(make("p", "", missing(offer.unknown)));
      const allow = offer.reads.map((read) => read.name);
      const acts = make("div", "home-panel-acts");
      acts.append(
        button("Add to Home", (node) => change("pin", { id: offer.id, allow }, node), "button primary btn-xs"),
        button("Not now", (node) => change("hide", { id: offer.id }, node), "button quiet btn-xs"),
      );
      card.append(text, acts);
      return card;
    }

    function show(list) {
      const panels = list.panels || [];
      const wanted = new Set(panels.map((panel) => panel.id));
      for (const [id, held] of cards) {
        if (wanted.has(id)) continue;
        held.card.remove();
        cards.delete(id);
      }
      for (const panel of panels) {
        let held = cards.get(panel.id);
        if (!held) {
          held = build(panel);
          cards.set(panel.id, held);
          // At the end, so that no other frame is moved.
          grid.append(held.card);
        }
        update(held, panel);
      }
      slot.classList.toggle("is-wide", panels.length > 1);
      offers.replaceChildren(...(list.offers || []).map(offerCard));
    }

    async function sendData() {
      if (cards.size === 0) return;
      const answer = await api("GET", "/api/panels/data");
      latest = answer.panels || {};
      for (const held of cards.values()) send(held);
    }

    async function refresh() {
      const turn = (asked += 1);
      try {
        const list = await api("GET", "/api/panels");
        // An older answer than the person's last click would undo it on the screen.
        if (turn !== asked) return;
        show(list);
        await sendData();
        say("");
      } catch (error) {
        say(`The panels show older data. ${error.message}`);
      }
    }

    setInterval(() => {
      if (isOpen() && !document.hidden) void refresh();
    }, EVERY_MS);
    return { refresh };
  }

  const exported = { create, clampHeight, changeText, NEW_TEXT };
  if (typeof module === "object" && module.exports) {
    module.exports = exported;
    return;
  }
  let view = null;
  globalThis.RecodePanels = {
    /** Puts the beginning of a request for a panel into the message box. */
    begin: (compose) => compose(NEW_TEXT),
    mount(slot, deps) {
      view ||= create(slot, { document, setInterval: (...args) => globalThis.setInterval(...args), ...deps });
      return view.refresh();
    },
  };
})();

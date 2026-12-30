/* On a narrow screen the words rest on cards under the booth. When a card moves on it fades, so that it doesn't cover
   what the booth does next. landing-cards.css says which of them rest. */
window.boothCards = (() => {
  "use strict";
  const win = window;
  const { smooth } = win.boothMath;
  const FADE = { from: 0.05, to: 0.36 }; // how far it is above its place, in screens
  const PAST = 0.35; // from here on it lets taps through to the booth

  let cards = [];

  function show(card, much) {
    card.style.opacity = much < 1 ? much.toFixed(2) : "";
    card.classList.toggle("is-past", much < PAST);
  }

  /** Finds the cards that rest at this window size, and where. */
  function find() {
    const all = [...win.document.querySelectorAll(".stay > *")].map((el) => ({ el, style: win.getComputedStyle(el) }));
    cards = all
      .filter(({ style }) => style.position === "sticky")
      .map(({ el, style }) => ({ el, gap: parseFloat(style.bottom) || 0 }));
    all.filter(({ style }) => style.position !== "sticky").forEach(({ el }) => show(el, 1));
  }

  /** Lets go of the ones that have moved on. */
  function fade() {
    const { innerHeight } = win;
    cards.forEach(({ el, gap }) => {
      const { top, bottom, height } = el.getBoundingClientRect();
      if (bottom < 0 || top > innerHeight) return;
      const up = (innerHeight - gap - height - top) / innerHeight;
      show(el, 1 - smooth(FADE.from, FADE.to, up));
    });
  }

  return { find, fade };
})();

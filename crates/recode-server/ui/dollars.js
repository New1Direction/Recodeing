"use strict";
// How the page writes an amount of dollars. Amounts are whole micro-dollars, and one that is not zero
// never reads as zero. crates/recode-core/src/dollars.rs has the same rule and says what each way of
// writing is for; both are checked against crates/recode-tape/tests/recode-dollars-v1.json.

(function (root, factory) {
  const api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.RecodeDollars = api;
})(typeof globalThis !== "undefined" ? globalThis : this, () => {
  const DOLLAR = 1_000_000;
  const CENT = 10_000;
  const step = (decimals) => 10 ** (6 - decimals);
  const fits = (micro, decimals) => micro % step(decimals) === 0;
  const DECIMALS = {
    cents: (micro) => (micro === 0 || micro >= CENT ? 2 : 4),
    four: () => 4,
    four_or_six: (micro) => (fits(micro, 4) ? 4 : 6),
    exact: (micro) => [2, 3, 4, 5, 6].find((decimals) => fits(micro, decimals)),
  };

  /** `micro` micro-dollars for people, or the word `unknown` for what is no known amount. A ceiling is
      written with `exact`: it must not look larger or smaller than it is. */
  function text(micro, digits = "cents", unknown = "unknown") {
    if (!Object.hasOwn(DECIMALS, digits)) throw new Error(`dollars cannot be written as ${digits}`);
    if (!Number.isSafeInteger(micro) || micro < 0) return unknown;
    const decimals = DECIMALS[digits](micro);
    const size = step(decimals);
    const isTooSmall = micro > 0 && micro < size;
    const rest = micro % size;
    const steps = isTooSmall ? 1 : (micro - rest) / size + (rest * 2 >= size ? 1 : 0);
    const part = steps % (DOLLAR / size);
    const whole = String((steps - part) / (DOLLAR / size)).replace(/\B(?=(\d{3})+$)/g, ",");
    return `${isTooSmall ? "<" : ""}$${whole}.${String(part).padStart(decimals, "0")}`;
  }

  /** A difference between two amounts, with its sign. */
  function change(micro, digits = "cents", unknown = "unknown") {
    if (!Number.isSafeInteger(micro)) return unknown;
    return `${micro < 0 ? "-" : "+"}${text(Math.abs(micro), digits)}`;
  }

  /** The micro-dollars in an amount given in dollars, or null when it is none. */
  function micro(usd) {
    if (typeof usd !== "number" || !Number.isFinite(usd) || usd < 0) return null;
    return usd > 0 ? Math.max(1, Math.round(usd * DOLLAR)) : 0;
  }

  return { text, change, micro };
});

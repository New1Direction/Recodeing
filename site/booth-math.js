// A few sums that every part of the booth needs.
window.boothMath = (() => {
  "use strict";
  const clamp = (v, low = 0, high = 1) => Math.min(high, Math.max(low, v));
  const mix = (a, b, t) => a + (b - a) * t;
  /* From 0 to 1 while `v` goes from `a` to `b`, slow at both ends. */
  const smooth = (a, b, v) => {
    const t = clamp((v - a) / (b - a));
    return t * t * (3 - 2 * t);
  };
  return { clamp, mix, smooth };
})();

"use strict";

// The colours each built-in theme gives the live wallpaper (background, accent, secondary), read
// from crates/recode-core/src/theme.rs. Used to draw the appearance presets' stills in the
// presets' own colours, and by the tests to notice a still drawn from colours since changed.
// Run directly, it prints them as JSON.

const fs = require("node:fs");
const path = require("node:path");

const THEME_SOURCE = path.join(__dirname, "..", "crates", "recode-core", "src", "theme.rs");

function themeColors(source = fs.readFileSync(THEME_SOURCE, "utf8")) {
  const themes = {};
  // Each built-in theme starts at `id: "...".into()`; its colours follow before the next one.
  const starts = [...source.matchAll(/\bid: "([a-z0-9-]+)"\.into\(\)/g)];
  starts.forEach((match, index) => {
    const block = source.slice(match.index, index + 1 < starts.length ? starts[index + 1].index : undefined);
    const color = (name) => (new RegExp(`\\b${name}: "(#[0-9a-fA-F]{6})"`).exec(block) || [])[1];
    const [bg, accent, secondary] = ["bg", "accent", "secondary"].map(color);
    if (bg && accent && secondary) themes[match[1]] = { bg: bg.toLowerCase(), accent: accent.toLowerCase(), secondary: secondary.toLowerCase() };
  });
  return themes;
}

module.exports = { themeColors };

if (require.main === module) process.stdout.write(`${JSON.stringify(themeColors())}\n`);

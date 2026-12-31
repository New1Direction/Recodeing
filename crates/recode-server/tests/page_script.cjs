"use strict";
// The page's main script as the page gets it: the files of ui/dashboard, joined in the order of their names
// (src/page_script.rs does the same).

const fs = require("node:fs");
const path = require("node:path");

const FOLDER = path.join(__dirname, "../ui/dashboard");

/** The parts by their path under ui/, in order. */
exports.PARTS = fs.readdirSync(FOLDER).sort().map((name) => `dashboard/${name}`);

exports.dashboardScript = () => exports.PARTS.map((part) => fs.readFileSync(path.join(__dirname, "../ui", part), "utf8")).join("");

/** The source of some of the page's functions, for a test that runs a script without the page. */
exports.functionsOf = (...names) => {
  const script = exports.dashboardScript();
  return names.map((name) => {
    const start = script.search(new RegExp(`\\n(async )?function ${name}\\(`));
    if (start < 0) throw new Error(`the page has no function ${name}`);
    return script.slice(start, script.indexOf("\n}\n", start) + 2);
  }).join("\n");
};

/** What every screen is built of. */
exports.SCREEN_PARTS = exports.functionsOf("screenHead", "emptyScreen", "textIn", "actionRow");

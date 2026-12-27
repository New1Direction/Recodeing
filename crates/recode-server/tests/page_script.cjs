"use strict";
// The page's main script as the page gets it: the files of ui/dashboard, joined in the order of their names
// (src/page_script.rs does the same).

const fs = require("node:fs");
const path = require("node:path");

const FOLDER = path.join(__dirname, "../ui/dashboard");

/** The parts by their path under ui/, in order. */
exports.PARTS = fs.readdirSync(FOLDER).sort().map((name) => `dashboard/${name}`);

exports.dashboardScript = () => exports.PARTS.map((part) => fs.readFileSync(path.join(__dirname, "../ui", part), "utf8")).join("");

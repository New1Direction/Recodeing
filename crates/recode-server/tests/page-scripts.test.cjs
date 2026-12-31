// The page's scripts are plain scripts, so they share one scope. When two of them give the same name to something at
// their top level, the browser refuses the second one whole: the page opens, and nothing on it works.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const UI = path.join(__dirname, "..", "ui");

/** The text the server sends for a script. The dashboard is written in parts and sent as one. */
function sent(name) {
  if (name !== "dashboard.js") return fs.readFileSync(path.join(UI, name), "utf8");
  const parts = fs.readdirSync(path.join(UI, "dashboard")).filter((file) => file.endsWith(".js")).sort();
  return parts.map((file) => fs.readFileSync(path.join(UI, "dashboard", file), "utf8")).join("\n");
}

const html = fs.readFileSync(path.join(UI, "index.html"), "utf8");
const names = [...html.matchAll(/<script src="\/([\w.-]+\.js)" defer><\/script>/g)].map((found) => found[1]);

test("the scripts of the page can be loaded together", () => {
  assert.ok(names.length > 40 && names.includes("dashboard.js"), `only ${names.length} scripts found`);
  assert.doesNotThrow(() => new vm.Script(names.map(sent).join("\n;\n"), { filename: "every script of the page" }));
});

// What the agent may do has the same few names everywhere: in the panel, on the button in the message box, and in what
// the server says. The three that `recode access` has in the terminal come first; the rest is one step away.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const crate = path.join(__dirname, "..");
const html = fs.readFileSync(path.join(crate, "ui/index.html"), "utf8");
const code = fs.readFileSync(path.join(crate, "ui/dashboard/13-permissions-and-memory.js"), "utf8");
const server = fs.readFileSync(path.join(crate, "src/permissions_api.rs"), "utf8");

const from = html.indexOf('id="perm-popover"');
const panel = html.slice(from, html.indexOf("</aside>", from));
const more = panel.slice(panel.indexOf('id="perm-more"'));
const levels = (text) =>
  [...text.matchAll(/data-gate="(\w+)"[\s\S]*?<strong>([^<]+)<\/strong>/g)].map(([, gate, name]) => [gate, name]);

const context = vm.createContext({});
vm.runInContext(code.slice(code.indexOf("function permissionModeLabel"), code.indexOf("function renderPermissionUi")), context);

test("the panel starts with the three levels that the terminal has", () => {
  const first = levels(panel.slice(0, panel.indexOf('id="perm-more"')));
  assert.deepEqual(first, [["ask", "Ask first"], ["workspace", "This project"], ["free", "Full access"]]);
  assert.deepEqual(levels(more).map(([gate]) => gate), ["dev", "full_auto"], "the others are still there");
});

test("a level has one name, in the panel, in the message box and in what the server says", () => {
  for (const [gate, name] of levels(panel)) {
    assert.equal(context.permissionModeLabel(gate), name, gate);
    const label = new RegExp(`"id": "${gate}",\\s*"label": "([^"]+)"`).exec(server);
    assert.equal(label?.[1], name, `the server's name for ${gate}`);
  }
  assert.match(server, /"dev" => \(\s*"Safe commands"/);
  assert.match(html, /<span id="perm-label">This project<\/span>/);
});

test("the internet is a switch of its own, for this folder", () => {
  assert.match(panel, /<label class="perm-flag-row" for="perm-network"/);
  assert.match(panel, /Commands may use the internet/);
});

test("who sees the simple page can still change what the agent may do", () => {
  const simple = fs.readFileSync(path.join(crate, "ui/builder-launch.css"), "utf8");
  assert.ok(!simple.includes("#perm-trigger"));
});

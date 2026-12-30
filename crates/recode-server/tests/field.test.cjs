"use strict";

// Field, the dashboard's agent browser (ui/src/field.ts, ui/dashboard.js, ui/index.html). It was
// called Aside; these tests check the new name reaches every label and tool, and that what the
// page saved under the old name (a split layout, styles from Pick and Set) still applies.

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const pick = require("../ui/pick-css.js");
const { dashboardScript } = require("./page_script.cjs");

const read = (file) => fs.readFileSync(path.join(__dirname, "../ui", file), "utf8");
const dashboard = dashboardScript();

/** The top-level declaration in dashboard.js that starts with `head`, through its closing brace. */
function declaration(head) {
  const start = dashboard.indexOf(head);
  assert.ok(start >= 0, `dashboard.js has ${head}`);
  const end = dashboard.slice(start).search(/\n\};?\n/);
  return dashboard.slice(start, start + end + 3);
}

function loadLayoutStateWith(saved) {
  const window = {
    localStorage: { getItem: (key) => (key === "recode.layout.v1" && saved ? JSON.stringify(saved) : null) },
  };
  const code = [
    'const LAYOUT_STORAGE_KEY = "recode.layout.v1";',
    declaration("const LAYOUT_DEFAULTS = {"),
    declaration("function clampNumber("),
    declaration("function loadLayoutState("),
    "return loadLayoutState();",
  ].join("\n");
  return new Function("window", code)(window);
}

/** Runs a built page script in a fresh global and returns that global. */
function runScript(file, extra = {}) {
  const sandbox = { navigator: {}, ...extra };
  vm.runInNewContext(read(file), sandbox, { filename: file });
  return sandbox;
}

const plain = (value) => JSON.parse(JSON.stringify(value));

test("a layout saved while Field was called Aside opens Field and keeps its width", () => {
  const old = loadLayoutStateWith({ splitView: "aside", asideRatio: 44 });
  assert.equal(old.splitView, "field");
  assert.equal(old.fieldRatio, 44);
  assert.equal("asideRatio" in old, false, "the old key is not saved again");

  const current = loadLayoutStateWith({ splitView: "field", fieldRatio: 50, asideRatio: 44 });
  assert.equal(current.splitView, "field");
  assert.equal(current.fieldRatio, 50, "a width saved under the new name wins");

  assert.equal(loadLayoutStateWith(null).fieldRatio, 60);
  assert.equal(loadLayoutStateWith({ splitView: "nowhere" }).splitView, null);
});

test("styles saved from Pick and Set on the browser's old class names follow the rename", () => {
  const saved = (file, selector) => ({ file, selector, nth: 0, property: "color", value: "red" });
  const kept = pick.validateOverrides([
    saved("dashboard.css", "#aside-view .secondary-head"),
    saved("dashboard.css", ".workspace-views.is-split .splitter-aside"),
    saved("hover.css", ':root[data-hv-off~="tabs"] :is(.font-pill, .orch-subtab, .bots-tab, .bots-chip, .aside-tab-pill, .editor-tab)'),
    saved("dashboard.css", ".rail-item#nav-aside"),
    saved("dashboard.css", "aside.rail, .inspector > aside"),
  ]);
  assert.deepEqual(
    kept.map((entry) => entry.selector),
    [
      "#field-view .secondary-head",
      ".workspace-views.is-split .splitter-field",
      ':root[data-hv-off~="tabs"] :is(.font-pill, .orch-subtab, .bots-tab, .bots-chip, .field-tab-pill, .editor-tab)',
      ".rail-item#nav-field",
      "aside.rail, .inspector > aside",
    ],
  );
  // The renamed selectors are rules the page's stylesheets really have.
  assert.ok(read("dashboard.css").includes("#field-view .secondary-head"));
  assert.ok(read("dashboard.css").includes(".workspace-views.is-split .splitter-field"));
  assert.ok(read("hover.css").includes(kept[2].selector));
});

test("the tools the page offers other agents are named for Field", async () => {
  const visited = [];
  const noop = () => undefined;
  const { RecodeWebMCP } = runScript("webmcp.js");
  const tools = plain(
    RecodeWebMCP.registerDashboardTools({
      sendTask: noop,
      setPermissionMode: noop,
      openCli: noop,
      fieldNavigate: (url) => visited.push(url),
      fieldAction: noop,
      fieldExtract: noop,
      switchTheme: noop,
      reviewChanges: noop,
    }),
  );
  const names = tools.map((tool) => tool.name);
  for (const name of ["recode.field_navigate", "recode.field_action", "recode.field_extract"]) {
    assert.ok(names.includes(name), `${name} is offered`);
  }
  for (const tool of tools) assert.doesNotMatch(`${tool.name} ${tool.description}`, /aside/i);
  await RecodeWebMCP.invokeDashboardTool("recode.field_navigate", { url: "https://example.com/" });
  assert.deepEqual(visited, ["https://example.com/"]);
});

test("the slash commands open Field and split it beside the chat", () => {
  const { RecodeCommands } = runScript("commands.js");
  assert.equal(RecodeCommands.parseInput("/field").name, "browser");
  assert.equal(RecodeCommands.parseInput("/browser example.com").args, "example.com");
  const split = plain(RecodeCommands.commands).find((command) => command.name === "split");
  assert.match(split.usage, /\bfield\b/);
  for (const command of plain(RecodeCommands.commands)) assert.doesNotMatch(JSON.stringify(command), /aside/i);
});

test("a memory that cannot be read is not shown as an empty one", async () => {
  const load = async (answer) => {
    const said = [];
    const box = { value: "as it was" };
    const page = {
      ui: { "field-memory-text": box, "field-feedback": "the banner" },
      fetch: async () => answer,
      apiHeaders: () => ({}),
      safe: String,
      setBanner: (...words) => said.push(words),
    };
    const code = `${declaration("async function loadFieldMemory(")}\nreturn loadFieldMemory();`;
    await new Function(...Object.keys(page), code)(...Object.values(page));
    return { said, shown: box.value };
  };
  const error = "memory.md cannot be read: it is a link";

  const refused = await load({ ok: false, json: async () => ({ error }) });
  const read = await load({ ok: true, json: async () => ({ content: "mine" }) });

  assert.deepEqual(refused, { said: [["the banner", error, "error"]], shown: "as it was" });
  assert.deepEqual(read, { said: [], shown: "mine" });
});

test("field.js gives the page its URL and routine checks", () => {
  const { RecodeField } = runScript("field.js", { URL });
  assert.equal(RecodeField.normalizeUrl("example.com"), "https://example.com/");
  assert.equal(RecodeField.normalizeUrl("javascript:alert(1)"), null);
  assert.equal(RecodeField.formatControlBadge("agent").label, "Agent Active");
  assert.equal(RecodeField.validateRoutine({ name: "x", steps: [{ action: "fly", target: "" }] }), null);
});

test("the page, its styles and its requests name the browser Field", () => {
  const html = read("index.html");
  assert.match(html, /id="nav-field"[^>]*aria-label="Browser"/);
  assert.match(html, /<script src="\/field\.js" defer><\/script>/);
  assert.match(html, /data-split-target="field"/);
  assert.doesNotMatch(html, /Aside/);
  assert.doesNotMatch(html, /(?:id|class|for|aria-controls|aria-labelledby)="[^"]*aside/);
  assert.doesNotMatch(read("dashboard.css"), /[.#-]aside-|-aside\b|#aside\b/);
  // Outside the code that reads layouts saved under the old name.
  const rest = dashboard.replace(declaration("function loadLayoutState("), "");
  assert.doesNotMatch(rest, /\/api\/aside\/|Aside|"aside"/);
  assert.match(dashboard, /fetch\("\/api\/field\/status"/);
  assert.ok(read("sw.js").includes('"./field.js"'));
});

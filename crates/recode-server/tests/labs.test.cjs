"use strict";
// The labs switch on the page (ui/labs.js): labs features start only once the server says the
// switch is on, their buttons carry `data-labs`, and the page hides those until then.

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const UI = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(UI, file), "utf8");

const FEATURES = [{ key: "shared_rooms", name: "Shared rooms", limit: "Anyone who has a room's link can read that thread and post to it." }];

/** A page with the switch's elements, and a server that holds the choice. */
function makePage({ enabled = false, setForThisRun = false, serverDown = false, notBuilt = null } = {}) {
  const server = { enabled, calls: [] };
  const listeners = {};
  const element = (extra = {}) => ({
    hidden: false,
    textContent: "",
    childElementCount: 0,
    children: [],
    append(...nodes) {
      this.children.push(...nodes);
      this.childElementCount += nodes.length;
    },
    addEventListener(type, handler) {
      listeners[type] = handler;
    },
    ...extra,
  });
  const elements = {
    "labs-switch": element({ checked: false, disabled: false }),
    "labs-switch-state": element(),
    "labs-switch-list": element(),
    "labs-switch-note": element({ hidden: true }),
  };
  const root = { dataset: {} };
  const sandbox = {
    sessionStorage: { getItem: () => "token-1" },
    document: {
      readyState: "complete",
      documentElement: root,
      getElementById: (id) => elements[id] || null,
      createElement: () => element(),
      addEventListener() {},
    },
    fetch: async (url, options) => {
      server.calls.push({ url, method: options.method, authorization: options.headers.Authorization });
      if (serverDown) return { ok: false, json: async () => ({}) };
      if (options.method === "POST") {
        if (setForThisRun) return { ok: false, json: async () => ({ message: "RECODE_LABS is set for this run." }) };
        server.enabled = JSON.parse(options.body).enabled;
      }
      return {
        ok: true,
        json: async () => ({ enabled: server.enabled, not_built: notBuilt, set_for_this_run: setForThisRun, features: FEATURES }),
      };
    },
  };
  sandbox.globalThis = sandbox;
  vm.runInNewContext(read("labs.js"), sandbox);
  const settle = () => new Promise((resolve) => setImmediate(resolve));
  const flip = async (checked) => {
    listeners.change({ target: { checked } });
    await settle();
  };
  return { labs: sandbox.RecodeLabs, root, elements, server, settle, flip };
}

test("a build without labs features says so beside a switch that cannot be turned", async () => {
  const page = makePage({ notBuilt: "This build of recode has no labs features." });
  await page.settle();

  assert.equal(page.elements["labs-switch"].disabled, true);
  assert.equal(page.elements["labs-switch-note"].textContent, "This build of recode has no labs features.");
  assert.equal(page.elements["labs-switch-note"].hidden, false);
  assert.equal(page.root.dataset.labs, "off");
});

test("a labs feature does not start while the switch is off", async () => {
  const page = makePage({ enabled: false });
  let started = 0;

  page.labs.whenOn(() => { started += 1; });
  await page.settle();

  assert.equal(started, 0);
  assert.equal(page.root.dataset.labs, "off");
  assert.equal(page.labs.isOn(), false);
  assert.equal(page.elements["labs-switch"].checked, false);
});

test("turning the switch on asks the server, then starts what was waiting, once", async () => {
  const page = makePage({ enabled: false });
  let started = 0;
  page.labs.whenOn(() => { started += 1; });
  await page.settle();

  await page.flip(true);

  assert.deepEqual(page.server.calls.map((call) => call.method), ["GET", "POST"]);
  assert.equal(page.server.calls[1].authorization, "Bearer token-1");
  assert.equal(started, 1);
  assert.equal(page.root.dataset.labs, "on");
  assert.equal(page.elements["labs-switch-state"].textContent, "On");

  await page.flip(false);
  await page.flip(true);
  assert.equal(started, 1, "a feature starts once, however often the switch moves");
});

test("with the switch already on, a labs feature starts when it asks", async () => {
  const page = makePage({ enabled: true });
  await page.settle();
  let started = 0;

  page.labs.whenOn(() => { started += 1; });

  assert.equal(started, 1);
  assert.equal(page.root.dataset.labs, "on");
});

test("the page lists each feature with its limit", async () => {
  const page = makePage();
  await page.settle();

  const [item] = page.elements["labs-switch-list"].children;
  assert.equal(item.children[0].textContent, "Shared rooms");
  assert.equal(item.children[1], " Anyone who has a room's link can read that thread and post to it.");
});

test("a choice set for the run locks the switch and says why", async () => {
  const page = makePage({ enabled: false, setForThisRun: true });
  await page.settle();

  assert.equal(page.elements["labs-switch"].disabled, true);
  assert.match(page.elements["labs-switch-note"].textContent, /RECODE_LABS/);
  assert.equal(page.elements["labs-switch-note"].hidden, false);
});

test("when the server does not answer, labs stays off and the page says why", async () => {
  const page = makePage({ serverDown: true });
  let started = 0;
  page.labs.whenOn(() => { started += 1; });
  await page.settle();

  await page.flip(true);

  assert.equal(started, 0);
  assert.equal(page.root.dataset.labs, "off");
  assert.equal(page.elements["labs-switch"].checked, false);
  assert.match(page.elements["labs-switch-note"].textContent, /did not answer/);
});

test("each labs feature's script starts through the switch", () => {
  for (const file of ["multiplayer.js", "phone-pair.js"]) {
    assert.match(read(file), /RecodeLabs\.whenOn\((boot|init)\)/, file);
  }
});

test("the page loads the switch before the labs features and hides what is marked", () => {
  const page = read("index.html");
  const at = (name) => page.indexOf(`<script src="/${name}"`);

  for (const file of ["multiplayer.js", "phone-pair.js"]) {
    assert.ok(at("labs.js") > 0 && at("labs.js") < at(file), file);
  }
  assert.match(read("dashboard.css"), /html:not\(\[data-labs="on"\]\) \[data-labs\] \{\s*display: none !important;/);
});

test("the buttons, tiles and panels of labs features are marked", () => {
  const marked = {
    "multiplayer.js": /b\.id = "mp-share-trigger";\s+b\.dataset\.labs = "";/,
    "phone-pair.js": /badgeEl\.id = "rc-phone-pair-badge";\s+badgeEl\.dataset\.labs = "";/,
    "bots-cloud.js": /labsOnly\(renderPortalsSection\(/,
    "rebot-home.js": /labsOnly\(portals\.sec\)/,
    "studio-hub.js": /labsOnly\(buildMenuItem\(\s+"phone"/,
  };
  for (const [file, pattern] of Object.entries(marked)) assert.match(read(file), pattern, file);
});

test("remote agents and Walk Away keep their limits, so nothing of them waits for the switch", () => {
  for (const file of ["walkaway.js", "orb-fleet.js", "mobile.js"]) {
    assert.doesNotMatch(read(file), /RecodeLabs|dataset\.labs/, file);
  }
  assert.doesNotMatch(read("index.html"), /id="(nav-walkaway|wa-topbar-hud)"\s+data-labs/);
  assert.doesNotMatch(read("rebot-home.js"), /labsOnly\([^\n]*(walkaway|orb)/);
});

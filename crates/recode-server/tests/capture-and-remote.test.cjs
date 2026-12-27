"use strict";

// The phone's status line, and the picture that "Snap App Preview" puts on the canvas.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { PARTS } = require("./page_script.cjs");

const ui = (name) => fs.readFileSync(path.join(__dirname, "../ui", name), "utf8");

/** Load a page script against a server that answers with `answers[path]`. */
function load(name, answers) {
  const asked = [];
  const fetch = async (url, options) => {
    asked.push({ url, method: options.method, body: options.body && JSON.parse(options.body) });
    const [status, data] = answers[url] || [404, { error: "not_found" }];
    return { ok: status < 300, status, json: async () => data };
  };
  const document = { readyState: "complete", getElementById: () => null, addEventListener() {} };
  const page = vm.createContext({ fetch, document, sessionStorage: { getItem: () => "" }, location: { hash: "" }, setInterval() {} });
  page.window = page;
  vm.runInContext(ui(name), page, { filename: name });
  return { page, asked };
}

test("a capture in the project is shown through a media ticket", async () => {
  const shot = ".recode/captures/shot.png";
  const { page, asked } = load("visual-intake.js", {
    "/api/media/ticket": [200, { ok: true, url: "/api/media/stream/t1" }],
  });
  assert.equal(await page.RecodeVisualIntake.projectImageUrl(shot), "/api/media/stream/t1");
  assert.deepEqual(asked, [{ url: "/api/media/ticket", method: "POST", body: { path: shot } }]);
});

test("a capture that cannot be shown is an error with the server's reason", async () => {
  const { page } = load("visual-intake.js", {
    "/api/media/ticket": [404, { error: "media_missing", message: "The file is gone." }],
  });
  await assert.rejects(page.RecodeVisualIntake.projectImageUrl("a.png"), /The file is gone/);
});

test("the phone says what it could not read, and does not call it zero", () => {
  const { page } = load("phone-remote.js", {});
  const line = page.RecodePhoneRemote.pulseLine({
    project_name: "app", branch: null, changed_files: null, orbs_count: 0, pins_count: 2, runtime_errors: null,
  });
  assert.equal(line, "app · branch unknown · changed files unknown · 0 remote agents · 2 pins · runtime errors unknown");
});

test("a snapshot of the screen is shown through a media ticket too", async () => {
  // The page's policy allows no blob: picture, and that is how the snapshot used to be loaded.
  const { page, asked } = load("visual-intake.js", {
    "/api/visual/snap-screen": [200, { ok: true, relative_path: ".recode/attachments/snap-1.png" }],
    "/api/media/ticket": [200, { ok: true, url: "/api/media/stream/t2" }],
  });
  assert.equal(await page.RecodeVisualIntake.snapScreen(), "/api/media/stream/t2");
  assert.deepEqual(asked[1].body, { path: ".recode/attachments/snap-1.png" });
});

test("a snapshot that was cancelled or not permitted says so", async () => {
  const message = "Screen capture was cancelled or Screen Recording permission is needed.";
  const { page } = load("visual-intake.js", {
    "/api/visual/snap-screen": [200, { ok: false, cancelled: true, message }],
  });
  await assert.rejects(page.RecodeVisualIntake.snapScreen(), /Screen Recording permission/);
});

test("no picture or frame of the page is loaded from a blob: address, which its policy forbids", () => {
  for (const name of [...PARTS, ...fs.readdirSync(path.join(__dirname, "../ui"))].filter((file) => file.endsWith(".js") && !file.startsWith("browser_"))) {
    assert.doesNotMatch(ui(name), /\.src\s*=\s*URL\.createObjectURL/, name);
  }
});

test("pins that all pass are not shown as a failure", () => {
  const { page } = load("phone-remote.js", {});
  const { pinsLine } = page.RecodePhoneRemote;
  // What `verify_pins` in pins_api.rs answers.
  const said = (total, passed) => ({ ...pinsLine({ ok: passed === total, total, passed, failed: total - passed }) });
  assert.deepEqual(said(3, 3), { good: true, text: "Pins verified: 3/3 passed." });
  assert.deepEqual(said(3, 2), { good: false, text: "Pins verified: 2/3 passed." });
  assert.deepEqual(said(0, 0), { good: true, text: "No Behavioral Pins configured yet." });
});

"use strict";

// The phone's status line, and the sheet in which the person draws on a picture.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { PARTS } = require("./page_script.cjs");
const { openWith, refused, words } = require("./at_the_page.cjs");
const { Event } = require("./small_dom.cjs");
const { oddWords } = require("./writing.cjs");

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
  assert.equal(line, "app, branch unknown, changed files unknown, 0 remote agents, 2 standing checks, errors in the app unknown");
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

test("checks that all hold are not shown as a failure", () => {
  const { page } = load("phone-remote.js", {});
  const { pinsLine } = page.RecodePhoneRemote;
  // What `verify_pins` in pins_api.rs answers.
  const said = (total, passed) => ({ ...pinsLine({ ok: passed === total, total, passed, failed: total - passed }) });
  assert.deepEqual(said(3, 3), { good: true, text: "3 of 3 standing checks hold." });
  assert.deepEqual(said(3, 2), { good: false, text: "2 of 3 standing checks hold." });
  assert.deepEqual(said(0, 0), { good: true, text: "There are no standing checks yet. Add them on your computer." });
});

// ---- the sheet to draw on -------------------------------------------------------------------------

/** The sheet, with a picture that is there as soon as its address is known. */
async function drawing(answers = {}) {
  const page = await openWith(["visual-intake.js"], answers);
  page.page.Image = class { set src(url) { this.at = url; this.onload(); } };
  page.document.createElement("canvas").constructor.prototype.toDataURL = () => "data:image/png;base64,AA==";
  page.page.RecodeVisualIntake.openAnnotator("");
  return { ...page, canvas: page.sheet().querySelector("canvas"), read: () => words(page.sheet()) };
}
const APP = { "POST /api/visual/audit": () => ({ screenshot_path: "a.png" }), "POST /api/media/ticket": () => ({ url: "/api/media/stream/t1" }) };

test("a picture with what is drawn on it goes into the message, after what is there", async () => {
  const { press, field, sent, sheet, $, type } = await drawing({ ...APP, "POST /api/attachments": () => ({ relative_path: ".recode/attachments/1.png" }) });
  type("Two things.");
  await press("The app");
  field("What should change").value = "Move the button";
  await press("Add to the message");
  assert.equal(sheet(), null);
  assert.equal(sent("POST /api/attachments")[0].data_base64, "data:image/png;base64,AA==");
  assert.equal($("prompt").value, "Two things.\n\nMove the button\n@.recode/attachments/1.png (annotated screenshot 920x520)");
});

test("without a picture nothing is sent, and a picture that was not saved says why", async () => {
  const { press, sent, wrong, sheet } = await drawing({ ...APP, "POST /api/attachments": refused("The disk is full.", 507) });
  await press("Add to the message");
  assert.equal(wrong(), "There is no picture yet. Take one or choose one first.");
  assert.equal(sent("POST /api/attachments").length, 0);
  await press("The app");
  await press("Add to the message");
  assert.equal(wrong(), "The disk is full.");
  assert.ok(sheet(), "what was drawn is still there");
});

test("a text is written in the sheet and stands where the person clicks", async () => {
  const { press, field, canvas, read, sheet } = await drawing();
  await press("Text");
  assert.deepEqual(oddWords(sheet()), []);
  field("Text").value = "Here";
  canvas.dispatchEvent(new Event("pointerdown", { clientX: 1, clientY: 1 }));
  assert.equal(field("Text").value, "#2", "the next one has the next number");
  assert.match(read(), /Click the picture where it belongs\./);
  assert.deepEqual(sheet().querySelectorAll("[aria-pressed=true]").map((one) => one.getAttribute("aria-label") ?? words(one)), ["Text", "Red"]);
});

test("a picture of the screen that is taken from the Mac's menu opens in one sheet, or says why there is none", async () => {
  const page = await openWith(["visual-intake.js"], { "POST /api/visual/snap-screen": () => ({ ok: false, message: "Screen capture was cancelled." }) });
  await page.page.RecodeVisualIntake.snapScreenAndAnnotate();
  assert.equal(page.document.querySelectorAll(".sheet").length, 1);
  assert.match(words(page.sheet()), /No picture: Screen capture was cancelled\./);
});

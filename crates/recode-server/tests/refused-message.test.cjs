"use strict";

// A message the server refuses comes back into the message box. Why it refuses one is tested in
// crates/recode-server/src/changes_api/checkpoints/gate.rs.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { dashboardScript } = require("./page_script.cjs");

const ui = (name) => fs.readFileSync(path.join(__dirname, "../ui", name), "utf8");

/** The source of one of the page's functions. */
function sourceOf(name) {
  const source = dashboardScript();
  const start = source.search(new RegExp(`\\n(async )?function ${name}\\(`));
  return source.slice(start, source.indexOf("\n}\n", start) + 2);
}

/** The page's own code for sending a message and for what the server says, around a fake connection. */
function openPage() {
  const nothing = () => {};
  const page = vm.createContext({
    sent: [],
    said: [],
    document: { readyState: "loading", addEventListener: nothing },
    ui: { prompt: { value: "" }, delivery: { value: "line_up" } },
    receiptTracker: { observe: nothing },
    uploadAttachments: async (images) => ({ ok: true, notes: images.map((image) => `[image: ${image.name}]`) }),
  });
  page.window = page;
  const quiet = [
    "recordPromptHistory", "hideAtPalette", "syncBangShellState", "renderComposerAttachments", "controls",
    "renderReceipt", "observeOrchestrationEvent", "entry",
  ];
  vm.runInContext(
    `let pendingAttachments = [], active = false, firstSent = false, timelineFollowing, finishing = false;
     const sessionMode = "live", standaloneBrowserOs = false, providersState = null, activeOrchestrator = "";
     ${quiet.map((name) => `function ${name}() {}`).join("\n")}
     function setStatus(label) { said.push(label); }
     function send(value) { sent.push(value.message.content); return true; }
     ${sourceOf("submitPromptText")}
     ${sourceOf("onEvent")}
     const pageState = () => ({ active, firstSent, images: pendingAttachments.map((image) => image.name) });
     const attach = (name) => { pendingAttachments = [...pendingAttachments, { name }]; };`,
    page,
  );
  vm.runInContext(ui("composer-context.js"), page, { filename: "composer-context.js" });
  const refuse = (refused) =>
    page.onEvent({ type: "dashboard", subtype: "input_rejected", message: "Not sent.", refused });
  const state = () => JSON.parse(vm.runInContext("JSON.stringify(pageState())", page));
  const attach = (name) => vm.runInContext(`attach(${JSON.stringify(name)})`, page);
  return { page, refuse, state, attach };
}

test("a refused message is back in the box with its images", async () => {
  const { page, refuse, state, attach } = openPage();
  attach("shot.png");
  page.ui.prompt.value = "look at this";
  assert.equal(await page.submitPromptText(page.ui.prompt.value), true);
  assert.equal(page.ui.prompt.value, "");
  assert.deepEqual(state(), { active: true, firstSent: true, images: [] });

  refuse(page.sent[0]);
  assert.equal(page.ui.prompt.value, "look at this");
  assert.deepEqual(state(), { active: false, firstSent: false, images: ["shot.png"] }, "no turn runs");
  assert.equal(page.said.at(-1), "Ready");

  await page.submitPromptText(page.ui.prompt.value);
  assert.equal(page.sent[1], page.sent[0], "sent again as it was");
});

test("what was typed since stays, after the message that comes back", async () => {
  const { page, refuse, attach, state } = openPage();
  await page.submitPromptText("first");
  page.ui.prompt.value = "and then";
  attach("later.png");
  refuse("first");
  assert.equal(page.ui.prompt.value, "first\n\nand then");
  assert.deepEqual(state().images, ["later.png"]);
});

test("a refused message to a running turn does not end that turn", async () => {
  const { page, refuse, state } = openPage();
  await page.submitPromptText("start");
  await page.submitPromptText("also do this");
  refuse("also do this");
  assert.equal(page.ui.prompt.value, "also do this");
  assert.equal(state().active, true);
});

test("a message that this page does not remember comes back as it was sent", () => {
  const { page, refuse } = openPage();
  refuse("typed before the page was loaded again");
  assert.equal(page.ui.prompt.value, "typed before the page was loaded again");
  refuse(undefined);
  assert.equal(page.ui.prompt.value, "typed before the page was loaded again", "not a message");
});

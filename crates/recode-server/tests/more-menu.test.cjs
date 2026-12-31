"use strict";

// The More menu: its words, the connected tools, and what it says about a newer release.
const test = require("node:test");
const assert = require("node:assert/strict");
const { openWith, refused, words } = require("./at_the_page.cjs");
const { oddWords } = require("./writing.cjs");

const TOOL = { id: "github", title: "GitHub", icon: "code", category: "Source & PRs", description: "Reads repositories.", secret_env: "GITHUB_TOKEN", secret_hint: "ghp_...", secret_configured: true, installed: true, disabled: false };
const NEWER = { current_version: "v1.0.0", latest_version: "v1.1.0", update_available: true };

async function menu(answers = {}, files = ["studio-hub.js"]) {
  const page = await openWith(files, { "GET /api/update/status": () => NEWER, ...answers });
  await page.pass(2000);
  const toast = () => words(page.document.querySelector(".rc-update-toast") ?? page.document.createElement("p"));
  return { ...page, toast, bar: page.$("rc-update-pill-wrap") };
}

test("the More menu speaks as the rest of the page", async () => {
  const { page, $, bar } = await menu({}, ["experience-mode.js", "studio-hub.js"]);
  page.RecodeStudioHub.openPopover();
  assert.deepEqual(oddWords($("rc-studio-hub-wrap")), []);
  assert.deepEqual(oddWords(bar), []);
});

test("the changes are gone through step by step from the More menu", async () => {
  const { page, $ } = await menu();
  const opened = [];
  page.openChangesModal = (where, { range }) => opened.push([where, range]);
  page.RecodeStudioHub.openPopover();
  $("rc-studio-hub-wrap").querySelectorAll("button").find((one) => /^Step by step/.test(words(one))).click();
  assert.deepEqual(opened, [["steps", "working"]]);
});

test("a tool that cannot be changed says why at its own card", async () => {
  const { page, press, wrong, field, sent } = await menu({
    "GET /api/mcp/catalog": () => ({ presets: [TOOL] }),
    "POST /api/mcp/install": refused("The file with the keys cannot be written.", 500),
    "POST /api/mcp/toggle": refused("The settings are not valid."),
    "POST /api/mcp/remove": refused("It is not there."),
  });
  await page.RecodeStudioHub.openMcpModal();
  await press("Save key");
  assert.equal(wrong(), "Write the key first.");
  field("Key (GITHUB_TOKEN)").value = "a-key";
  for (const [name, message] of [["Save key", "The file with the keys cannot be written."], ["Pause", "The settings are not valid."], ["Remove", "It is not there."]]) {
    await press(name);
    assert.equal(wrong(), message);
  }
  assert.deepEqual(sent("POST /api/mcp/install"), [{ preset: "github", secret: "a-key" }]);
});

test("an update that fails says why, and can be tried again", async () => {
  const { press, bar, toast, sent, document } = await menu({ "POST /api/update/apply": refused("The checksum does not match.", 500) });
  await press("Update to v1.1.0", bar);
  assert.equal(toast(), "The update was not installed. The checksum does not match.Try again");
  assert.deepEqual(oddWords(document.querySelector(".rc-update-toast")), []);
  await press("Try again", document.querySelector(".rc-update-toast"));
  assert.equal(sent("POST /api/update/apply").length, 2);
});

test("a notice that could not be put away says so", async () => {
  const { press, bar, toast } = await menu({ "POST /api/update/dismiss": refused("The disk is full.", 500) });
  await press("Close", bar);
  assert.match(toast(), /the notice comes back\. The disk is full\./);
});

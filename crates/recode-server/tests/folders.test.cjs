"use strict";

// Opening another folder: from the panel at the top of the side bar, from Home and from History.
const test = require("node:test");
const assert = require("node:assert/strict");
const { atWork, dashboard, openPage } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");
const { oddWords } = require("./writing.cjs");

const RECENT = [
  { name: "shop", path: "/work/shop", current: true, exists: true },
  { name: "notes", path: "/work/notes", exists: true },
  { name: "old", path: "/work/old", exists: false },
];
const HELD = { current: "/work/shop", current_name: "shop", recent: RECENT };
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();

function folders(more = {}) {
  const opened = [];
  const answers = {
    "GET /api/workspaces": () => HELD,
    "POST /api/workspaces/switch": ({ body }) => { opened.push(body.path); return { ...HELD, current: body.path, current_name: "notes" }; },
    ...more,
  };
  return { answers, opened };
}
const toasts = (page) => words(page.$("magic-toast-stack"));
const rows = (page) => page.$("workspace-recent-list").querySelectorAll("button");

async function atRest(answers) {
  const page = openPage({ answers });
  await page.settle();
  page.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  return page;
}

test("the panel says which folder is open and which is gone, in the words of the page", async () => {
  const page = await atRest(folders().answers);
  page.$("workspace-trigger").click();
  await page.settle();
  const said = rows(page).map((row) => [...row.children].map(words));
  assert.deepEqual(said, [["shop", "Open now, /work/shop"], ["notes", "/work/notes"], ["old", "Not there any more, /work/old"]]);
  assert.deepEqual(rows(page).map((row) => row.disabled), [false, false, true]);
  assert.deepEqual(oddWords(page.$("workspace-popover")), []);
  assert.equal(page.$("export-zip-section").hidden, true, "the files on this computer need no download");
});

test("another folder opens at once when no agent is at work", async () => {
  const { answers, opened } = folders();
  const page = await atRest(answers);
  page.page.confirm = () => assert.fail("nothing is lost, so there is nothing to ask");
  page.$("workspace-trigger").click();
  await page.settle();
  rows(page)[1].click();
  await page.settle();
  assert.deepEqual(opened, ["/work/notes"]);
});

test("an agent at work is not stopped without a question", async () => {
  const { answers, opened } = folders();
  const { page } = await atWork("Fix the limiter", { answers });
  const asked = [];
  page.page.confirm = (text) => { asked.push(text); return false; };
  await page.page.loadWorkspaces();
  assert.equal(await page.page.recodeSwitchWorkspace("/work/notes"), false);
  assert.deepEqual(opened, []);
  assert.match(asked[0], /An agent is still working in shop/);
  assert.match(page.thread(), /Fix the limiter/, "the chat is still there");
  page.page.confirm = () => true;
  assert.equal(await page.page.recodeSwitchWorkspace("/work/notes"), true);
  assert.deepEqual(opened, ["/work/notes"]);
});

test("why a folder did not open is said where the person is", async () => {
  const { answers } = folders({ "POST /api/workspaces/switch": () => ({ code: 400, message: "There is no such folder." }) });
  const page = await atRest(answers);
  assert.equal(await page.page.recodeSwitchWorkspace("/nowhere"), false);
  assert.match(toasts(page), /The folder did not open ?There is no such folder\./);
  page.$("workspace-trigger").click();
  await page.settle();
  page.$("workspace-path-input").value = "/nowhere";
  page.$("workspace-path-form").dispatchEvent(new Event("submit", { cancelable: true }));
  await page.settle();
  assert.equal(words(page.$("workspace-feedback")), "There is no such folder.");
});

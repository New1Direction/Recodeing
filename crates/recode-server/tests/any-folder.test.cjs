"use strict";

// Any folder can be open. Home and the start of a chat say what the person should know of it: that it is their home
// folder, or that nothing can be written in it.
const test = require("node:test");
const assert = require("node:assert/strict");
const { dashboard, openPage } = require("./whole_page.cjs");

const SAID = "This is your home folder: agents can reach everything in it. A project folder is safer.";

/** The page with the folder of which the server says `notices`, and what Home and the chat say of it. */
async function opened(notices) {
  const page = openPage({ answers: {
    "GET /api/takes": () => ({ takes: [] }),
    "GET /api/workspaces": () => ({ current: "/home/ada", current_name: "ada", recent: [], notices }),
    "GET /api/walkaway/runs?current_project=true": () => ({ runs: [] }),
    "GET /api/swarms?current_project=true": () => ({ swarms: [] }),
    "GET /api/orbs?current_project=true": () => ({ orbs: [] }),
    "GET /api/providers": () => ({ providers: [{ connected: true }] }),
    "GET /api/bots/inbox": () => ({ code: 404, error: "Bots are off." }),
  } });
  await page.settle();
  page.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  // The page asks for this when it has nothing else to do, which does not come here.
  await page.page.loadWorkspaces();
  page.load("project-tools.js");
  page.load("rebot-home.js");
  page.$("nav-home").click();
  await page.settle();
  const shown = (node) => (node && !node.hidden ? node.textContent : "");
  return { home: shown(page.$("home-view").querySelector(".home-note")), chat: shown(page.$("folder-notice")), all: page.$("home-view").textContent };
}

test("Home and the start of a chat say that the open folder is the home folder", async () => {
  const { home, chat } = await opened([SAID]);
  assert.deepEqual([home, chat], [SAID, SAID]);
});

test("an ordinary folder gets no such line", async () => {
  for (const notices of [[], undefined]) {
    const { home, chat, all } = await opened(notices);
    assert.deepEqual([home, chat], ["", ""]);
    assert.doesNotMatch(all, /undefined/);
  }
});

"use strict";

// Home, where work starts, says what the person should know of the open folder: that it is their home folder, or that
// nothing can be written in it. Above the message box the same line stands (ui/dashboard/12-workspaces.js).
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { smallDocument } = require("./small_dom.cjs");

const source = fs.readFileSync(path.join(__dirname, "../ui/rebot-home.js"), "utf8");

/** All that Home shows for a folder of which the server says `notices`. */
async function home(notices) {
  const body = '<button id="nav-home"></button><main id="workspace-views"><section id="home-view"></section></main>';
  const document = smallDocument(`<html><head></head><body>${body}</body></html>`);
  const folder = { current: "/home/ada", current_name: "ada", notices };
  const page = vm.createContext({
    document,
    location: { hostname: "127.0.0.1", protocol: "http:", search: "" },
    fetch: async (url) => ({ ok: url === "/api/workspaces", status: 404, json: async () => folder, text: async () => JSON.stringify(folder) }),
    setInterval() {}, clearInterval() {}, setTimeout, clearTimeout, URL, sessionStorage: { getItem: () => null },
  });
  page.window = page;
  vm.runInContext(source, page, { filename: "rebot-home.js" });
  page.RecodeRebotHome.open();
  await page.RecodeRebotHome.refresh();
  return document.getElementById("home-view").textContent;
}

test("Home says that the open folder is the home folder", async () => {
  const said = "This is your home folder: agents can reach everything in it. A project folder is safer.";
  assert.ok((await home([said])).includes(said));
});

test("an ordinary folder gets no such line", async () => {
  for (const notices of [[], undefined]) {
    const shown = await home(notices);
    assert.match(shown, /What should we build\?/);
    assert.doesNotMatch(shown, /undefined|home folder/);
  }
});

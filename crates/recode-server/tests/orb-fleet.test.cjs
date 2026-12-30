"use strict";
// The sheet of the remote agents: it says where the work of one is when that is not, or not only, the branch on its card,
// and what the server refused.
const assert = require("node:assert/strict");
const test = require("node:test");
const { openPage } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");

const AGENT = { id: "orb_1", title: "Fix the limiter", driver: "local_orb", status: "COMPLETED", branch: "orb/1", spend_cap_usd: 5 };

async function open(answers, page = "orbs") {
  const shown = openPage({ answers: {
    "GET /api/orbs/status": () => ({ drivers: { fly: { ready: true }, local_orb: { ready: true } }, config: {} }),
    "GET /api/orbs": () => ({ orbs: [AGENT], triggers: [] }),
    ...answers,
  } });
  await shown.settle();
  shown.load("orb-fleet.js");
  const tours = [];
  shown.page.openChangesModal = (page, { range }) => tours.push([page, range]);
  await shown.page.RecodeOrbFleet.open("", page);
  await shown.settle();
  const sheet = shown.document.querySelector(".sheet");
  const press = async (name) => {
    const button = sheet.querySelectorAll("button").find((one) => one.textContent === name);
    assert.ok(button, `there is no "${name}" in "${sheet.textContent}"`);
    button.click();
    await shown.settle();
  };
  return { ...shown, sheet, press, tours };
}
const pulled = async (answer) => {
  const shown = await open({ "POST /api/orbs/orb_1/sync": () => answer });
  await shown.press("Get its work");
  return shown;
};

test("work that is on the branch of the card is shown at once", async () => {
  const { tours, document } = await pulled({ branch: "orb/1", other_branches: [], tour_range: "HEAD..orb/1", message: "m" });
  assert.deepEqual(tours, [["steps", "HEAD..orb/1"]]);
  assert.equal(document.querySelector(".sheet"), null);
});

test("the person reads where the work is before looking at it when it is elsewhere", async () => {
  const message = "Its commits are on the local branch `orb/1-2`.";
  for (const elsewhere of [{ branch: "orb/1-2", other_branches: [] }, { branch: "orb/1", other_branches: ["orb/1-2"] }]) {
    const { sheet, press, tours } = await pulled({ ...elsewhere, tour_range: "HEAD..x", message });
    assert.deepEqual(tours, []);
    const said = sheet.querySelectorAll("pre").find((one) => one.textContent === message);
    assert.equal(said?.hidden, false);
    await press("See the changes");
    assert.deepEqual(tours, [["steps", "HEAD..x"]]);
  }
});

test("a place that is not set up says so before a task is sent there", async () => {
  const { sheet } = await open({});
  const places = sheet.querySelectorAll("select")[0].options.map((one) => one.textContent);
  assert.deepEqual(places, ["Wherever is ready", "Fly.io", "Another computer, in Docker, not set up", "An agent service, not set up", "This computer, in a copy"]);
});

test("what the server refuses is said in the sheet, on every page of it", async () => {
  const refused = () => ({ code: 400, message: "This is not possible." });
  const answers = { "POST /api/orbs/launch": refused, "POST /api/orbs/triggers": refused, "POST /api/orbs/config": refused };
  for (const page of ["orbs", "triggers", "connect"]) {
    const { sheet, settle } = await open(answers, page);
    sheet.querySelector("form").dispatchEvent(new Event("submit", { cancelable: true }));
    await settle();
    const wrong = sheet.querySelector(".sheet-wrong");
    assert.equal(wrong.hidden, false, page);
    assert.equal(wrong.textContent, "This is not possible.", page);
  }
});

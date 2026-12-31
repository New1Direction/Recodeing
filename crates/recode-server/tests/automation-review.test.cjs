"use strict";

// The click must refer to the displayed command, even if the list has changed.
const test = require("node:test");
const assert = require("node:assert/strict");
const { dashboard, openPage } = require("./whole_page.cjs");

test("Run now sends the displayed revision and refreshes a changed row without running again", async () => {
  const displayed = { id: "job", name: "Check", command: "echo first", interval_minutes: 0, run_revision: "first" };
  const next = { ...displayed, command: "echo next", run_revision: "next" };
  let listed = displayed;
  const page = openPage({
    answers: {
      "GET /api/automations": () => ({ automations: [listed], runs: [], presets: [] }),
      "POST /api/automations/job/run": () => ({ code: 409, error: "automation_changed", message: "Review the updated command." }),
    },
  });
  await page.settle();
  page.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  page.page.switchView("labs");
  page.$("orch-tab-automations").click();
  await page.settle();
  const shown = () => page.$("automations-list").querySelector("code").textContent;
  const asked = () => page.asked.filter(({ what }) => what.includes("/api/automations"));
  assert.equal(shown(), "echo first");
  const before = asked().length;
  listed = next;
  displayed.run_revision = "replaced";
  page.$("automations-list").querySelectorAll("button").find((one) => one.textContent === "Run now").click();
  await page.settle();
  await page.settle();
  assert.deepEqual(asked().slice(before).map(({ what, body }) => [what, body?.run_revision]), [
    ["POST /api/automations/job/run", "first"],
    ["GET /api/automations", undefined],
  ]);
  assert.equal(shown(), "echo next");
  assert.equal(page.$("automations-feedback").textContent, "Review the updated command.");
});

"use strict";

// The page of a task that works on its own, in a copy of the project. What the server answers is tested in
// crates/recode-server/src/worktree_api/.
const test = require("node:test");
const assert = require("node:assert/strict");
const { dashboard, openPage } = require("./whole_page.cjs");

const TASK = { id: "thr-1", title: "Change a file", prompt: "Change a file", branch: "recode/a", status: "done", isolated_worktree: true };

const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const said = (page) => words(page.$("thread-feedback"));

/** The page with one task open on the Board. */
async function openTask(task, answers = {}) {
  const page = openPage({
    answers: {
      "GET /api/threads": () => ({ threads: [{ ...TASK, ...task }] }),
      "GET /api/coordinator/board": () => ({ cards: [], inbox: [] }),
      "GET /api/changes?worktree_id=thr-1": () => ({ files: [] }),
      "GET /api/changes/comments?target_id=thr-1": () => ({ comments: [] }),
      ...answers,
    },
  });
  await page.settle();
  page.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  page.load("coordinator.js");
  await page.pass(50);
  page.of("globalThis.RecodeCoordinator").openTask("thr-1");
  await page.settle();
  return page;
}

async function press(page, name) {
  const button = page.$("threads-list").querySelectorAll("button").find((one) => words(one) === name);
  assert.ok(button, `the task has a button "${name}"`);
  button.click();
  await page.settle();
}
const changes = (page) => page.asked.map((one) => one.what).filter((what) => /^(POST|DELETE) \/api\/threads/.test(what));

test("a task that no model reviewed does not have a review that found nothing", async () => {
  const reviewed = await openTask({ review_status: "clean" });
  assert.match(words(reviewed.$("threads-list")), /The review found nothing/);

  const page = await openTask({ review_status: "not_reviewed", output_tail: "Not reviewed. The reviewer failed: no credit" });
  const task = words(page.$("threads-list"));
  assert.match(task, /Done, Not reviewed/);
  assert.match(task, /The reviewer failed: no credit/);
  assert.doesNotMatch(task, /found nothing/);
});

test("a merge names the branch that it went to", async () => {
  const page = await openTask({}, { "POST /api/threads/thr-1/merge": () => ({ ok: true, merged: true, into: "topic" }) });
  await press(page, "Merge");
  assert.deepEqual(changes(page), ["POST /api/threads/thr-1/merge"]);
  assert.equal(said(page), "Merged recode/a into topic.");
});

test("a task in a folder without a repository brings its work into the folder, and speaks of no branch", async () => {
  const page = await openTask({ in_folder: true }, { "POST /api/threads/thr-1/merge": () => ({ ok: true, merged: true, into: "notes" }) });
  assert.doesNotMatch(words(page.$("threads-list")), /pull request|branch|Merge/);
  await press(page, "Bring into the folder");
  assert.equal(said(page), "Its work is in the folder notes now.");
});

test("a folder without Git offers no copy, and its one task works in the folder itself", async () => {
  let git_available = false;
  const page = await openTask({}, {
    "GET /api/threads": () => ({ git_available, threads: [TASK] }),
    "POST /api/threads": () => ({ thread: { branch: "" } }),
  });
  const tick = page.$("thread-worktree-toggle");
  assert.deepEqual([tick.checked, tick.disabled], [false, true]);
  assert.match(tick.parentElement.title, /only in a project with Git for now/);
  page.$("thread-prompt-input").value = "Change a file";
  page.$("thread-spawn-btn").click();
  await page.settle();
  const started = page.asked.find((one) => one.what === "POST /api/threads");
  assert.equal(started.body.isolated_worktree, false);

  // Another project is open now, and there a copy is the choice to begin with. Yours stays.
  git_available = true;
  await page.of("loadThreads")();
  assert.deepEqual([tick.checked, tick.disabled], [true, false]);
  assert.match(tick.parentElement.title, /stay as they are/);
  tick.checked = false;
  await page.of("loadThreads")();
  assert.equal(tick.checked, false);
});

test("a task says what is not in its copy, beside what its workers may do", async () => {
  const page = await openTask({ copy_note: "Not in the copy: 1 file over 8 MB.", access_note: "It asks first now." });
  assert.match(words(page.$("threads-list")), /Not in the copy: 1 file over 8 MB\. ?It asks first now\./);
});

test("a merge that was refused says why", async () => {
  const error = "Nothing was merged: your project is on no branch.";
  const page = await openTask({}, { "POST /api/threads/thr-1/merge": () => ({ code: 409, error }) });
  await press(page, "Merge");
  assert.equal(said(page), error);
});

test("a reason that comes with a short name is said in its words", async () => {
  const answer = { code: 503, error: "unavailable", message: "The project could not be read." };
  const page = await openTask({}, { "POST /api/threads/thr-1/verify": () => answer, "DELETE /api/threads/thr-1": () => answer });
  await press(page, "Check again");
  assert.equal(said(page), answer.message);
  await press(page, "Remove");
  assert.equal(said(page), answer.message);
});

test("a task with work that is nowhere else is removed only when the person agrees", async () => {
  const page = await openTask({}, {
    "DELETE /api/threads/thr-1": () => ({ error: "Nothing was removed: it has 2 uncommitted file(s).", code: "unsaved_work" }),
    "DELETE /api/threads/thr-1?discard_work=true": () => ({ ok: true }),
  });
  const questions = [];
  let agrees = false;
  page.page.confirm = (text) => {
    questions.push(text);
    return agrees;
  };
  await press(page, "Remove");
  assert.deepEqual(changes(page), ["DELETE /api/threads/thr-1"]);
  assert.match(questions[0], /2 uncommitted file\(s\)/);

  agrees = true;
  await press(page, "Remove");
  assert.deepEqual(changes(page).slice(1), ["DELETE /api/threads/thr-1", "DELETE /api/threads/thr-1?discard_work=true"]);
});

test("a task that could not be removed says why", async () => {
  const page = await openTask({}, { "DELETE /api/threads/thr-1": () => ({ code: 404, error: "Thread not found" }) });
  page.page.confirm = () => assert.fail("nothing is asked");
  await press(page, "Remove");
  assert.equal(said(page), "Thread not found");
});

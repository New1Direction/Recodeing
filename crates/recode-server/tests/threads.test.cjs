"use strict";

// The cards of background threads. What the server answers is tested in
// crates/recode-server/src/worktree_api/.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { dashboardScript } = require("./page_script.cjs");

const SOURCE = dashboardScript();

/** The source of one of the page's functions. */
function sourceOf(name) {
  const start = SOURCE.search(new RegExp(`\\n(async )?function ${name}\\(`));
  return SOURCE.slice(start, SOURCE.indexOf("\n}\n", start) + 2);
}

function element() {
  const children = [];
  return {
    children,
    append: (...more) => children.push(...more),
    replaceChildren: () => children.splice(0),
    addEventListener: () => {},
  };
}

const words = (node) => [node.textContent, ...(node.children || []).map(words)].filter(Boolean).join("\n");

/** The page's own code for threads. `answer` is what the server says to every request. */
function openPage(answer = {}) {
  const page = vm.createContext({
    banners: [],
    asked: [],
    document: { createElement: element },
    ui: { "threads-list": element(), "thread-feedback": {} },
    questions: [],
    agrees: false,
    confirm: (text) => {
      page.questions.push(text);
      return page.agrees;
    },
    fetch: async (address) => {
      page.asked.push(address);
      if (address.endsWith("?discard_work=true")) return { ok: true, status: 200, json: async () => ({ ok: true }) };
      return { ok: !answer.error, status: answer.error ? 409 : 200, json: async () => answer };
    },
  });
  vm.runInContext(
    `let threadsState = [], lastKnownRunningThreads = new Set(), activeThreadsFilter = "all", threadsPollTimer = null;
     const safe = (value) => String(value ?? "");
     const apiHeaders = () => ({});
     const loadThreads = async () => {};
     const showMagicToast = (...text) => banners.push(text.slice(0, 2).join(" "));
     const setBanner = (_, text) => banners.push(text);
     ${["threadMatchesFilter", "makeThreadBadge", "renderThreadsUi", "askThread", "mergeWorktreeThread", "deleteWorktreeThread"].map(sourceOf).join("\n")}`,
    page,
  );
  const cardOf = (thread) => {
    page.renderThreadsUi([{ id: "thr-1", title: "Change a file", branch: "recode/a", status: "done", ...thread }]);
    return words(page.ui["threads-list"]);
  };
  return { page, cardOf };
}

test("a thread that no model reviewed does not have a clean diff", () => {
  const { cardOf } = openPage();
  assert.match(cardOf({ review_status: "clean" }), /✓ Clean diff/);

  const card = cardOf({ review_status: "not_reviewed", output_tail: "Not reviewed. The reviewer failed: no credit" });
  assert.match(card, /^Not reviewed$/m);
  assert.match(card, /The reviewer failed: no credit/);
  assert.doesNotMatch(card, /Clean diff/);
});

test("a merge names the branch that it went to", async () => {
  const { page, cardOf } = openPage({ ok: true, merged: true, into: "topic" });
  assert.match(cardOf({ branch: "recode/a", isolated_worktree: true }), /^Merge$/m);

  await page.mergeWorktreeThread("thr-1", "recode/a");

  assert.deepEqual([...page.asked], ["/api/threads/thr-1/merge"]);
  assert.deepEqual(page.banners.slice(1), ["Merged `recode/a` cleanly into `topic`.", "Merged into topic recode/a · DPO signal saved"]);
  assert.doesNotMatch(page.banners.join("\n"), /main/i);
});

test("a thread in a folder without a repository offers no pull request", () => {
  const { cardOf } = openPage();
  const thread = { branch: "recode/a", isolated_worktree: true };
  assert.match(cardOf(thread), /^Open PR$/m);

  const card = cardOf({ ...thread, in_folder: true });
  assert.match(card, /^Merge$/m);
  assert.doesNotMatch(card, /Open PR/);
});

test("a thread says what is not in its copy, beside what its workers may do", () => {
  const { cardOf } = openPage();
  const card = cardOf({ copy_note: "Not in the copy: 1 file over 8 MB.", access_note: "It runs Guarded now." });
  assert.match(card, /Not in the copy: 1 file over 8 MB\./);
  assert.match(card, /It runs Guarded now\./);
});

test("a merge that was refused says why", async () => {
  const { page } = openPage({ error: "Nothing was merged: your project is on no branch." });
  await page.mergeWorktreeThread("thr-1", "recode/a");
  assert.equal(page.banners.at(-1), "Nothing was merged: your project is on no branch.");
});

test("a thread with work that is nowhere else is removed only when the person agrees", async () => {
  const { page } = openPage({ error: "Nothing was removed: it has 2 uncommitted file(s).", code: "unsaved_work" });
  await page.deleteWorktreeThread("thr-1");
  assert.deepEqual([...page.asked], ["/api/threads/thr-1"]);
  assert.match(page.questions[0], /2 uncommitted file\(s\)/);

  page.agrees = true;
  await page.deleteWorktreeThread("thr-1");
  assert.deepEqual([...page.asked].slice(1), ["/api/threads/thr-1", "/api/threads/thr-1?discard_work=true"]);
});

test("a thread that could not be removed says why", async () => {
  const { page } = openPage({ error: "Thread not found" });
  await page.deleteWorktreeThread("thr-1");
  assert.deepEqual([...page.questions], []);
  assert.equal(page.banners.at(-1), "Thread not found");
});

"use strict";
// The page with its Changes panel, as a person has it in front of them, and what the server says of the files.
const { openWith, words } = require("./at_the_page.cjs");
const { Event } = require("./small_dom.cjs");

/** The files that the panel loads when it is opened. */
const LAZY = ["diff-view", "changes-view", "changes-tabs"];

const hunk = (header, ...lines) => ({
  index: 0, header, lines, added: lines.filter((line) => line[0] === "+").length, removed: lines.filter((line) => line[0] === "-").length,
});
/** A changed file with its groups of lines. */
function changedFile(path, hunks = [hunk("@@ -3,3 +3,3 @@ fn a()", " a", "-old", "+new", " c")], more = {}) {
  const sum = (what) => hunks.reduce((all, one) => all + one[what], 0);
  return {
    path, status: "M", untracked: false, added: sum("added"), removed: sum("removed"), diff: "", truncated: false,
    // The server's word for how the file is: another one when the file is different.
    hunks: hunks.map((one, index) => ({ ...one, index })), shown: `${path}: ${hunks.flatMap((one) => one.lines).join("|")}`, ...more,
  };
}
const newFile = (path, ...lines) =>
  changedFile(path, [hunk(`@@ -0,0 +1,${lines.length} @@`, ...lines.map((line) => `+${line}`))], { status: "??", untracked: true });

const SRC = changedFile("src/limit.mjs", [
  hunk("@@ -3,3 +3,3 @@ fn a()", " a", "-old", "+new", " c"),
  hunk("@@ -20,2 +20,3 @@", " x", "+y", " z"),
]);
const TEST = changedFile("tests/limit.test.mjs");
const DOC = newFile("docs/limit.md", "# Limits", "", "One.");
const IN_GIT = { is_git_repo: true, branch: "fix/limits", files: [SRC, TEST, DOC], more: 0, outside: { count: 0, names: [] }, notes: [], checkpoints: [] };
const PLAIN = { ...IN_GIT, is_git_repo: false, branch: null };

/** Makes a page load the panel's files as a browser does: when they are asked for, and once. */
function loadsParts(page) {
  const loaded = new Set();
  page.page.loadPart = async (name) => {
    if (!LAZY.includes(name) || loaded.has(name)) return;
    loaded.add(name);
    page.load(`${name}.js`);
  };
}

/** Opens the page and, unless `isClosed`, the panel. `view` is what the server says is different; it can be changed later. */
async function withChanges(view = IN_GIT, answers = {}, { isClosed = false, files = [] } = {}) {
  const server = { view };
  const page = await openWith([...files], {
    "GET /api/changes": () => server.view,
    "GET /api/changes/pr-status": () => ({ is_git_repo: server.view.is_git_repo, gh_available: false }),
    "GET /api/changes/tour/ranges": () => ({ presets: [{ id: "working", label: "Not committed yet" }] }),
    ...answers,
  });
  loadsParts(page);
  const panel = page.$("changes-modal");
  const open = async (...how) => {
    page.page.openChangesModal(...how);
    await page.pass(50);
  };
  if (!isClosed) await open();
  const files_ = () => panel.querySelectorAll(".changes-file");
  return {
    ...page, server, panel, open,
    files: files_,
    names: () => files_().map((row) => row.title),
    picked: () => files_().find((row) => row.getAttribute("aria-current") === "true")?.title,
    /** What is on the right: the file that was picked, or the step. */
    main: () => panel.querySelectorAll(".changes-main").find((one) => !one.closest("[hidden]")),
    rows: () => panel.querySelectorAll(".diff-row").filter((one) => !one.closest("[hidden]")),
    said: () => words(page.$("changes-feedback")),
    press: (name, scope = panel) => page.press(name, scope),
    pick: async (path) => {
      files_().find((row) => row.title === path).click();
      await page.settle();
    },
    key: async (target, key, more = {}) => {
      const event = new Event("keydown", { key, bubbles: true, cancelable: true, ...more });
      target.dispatchEvent(event);
      await page.settle();
      return event;
    },
    point: (row) => row.querySelector(".diff-text").dispatchEvent(new Event("pointerover", { bubbles: true })),
  };
}

module.exports = { DOC, IN_GIT, PLAIN, SRC, TEST, changedFile, hunk, loadsParts, newFile, withChanges };

"use strict";
// `/librarian question` looks through the project, `/librarian owner/repo question` through another repository. Both
// answers look alike.
const assert = require("node:assert/strict");
const test = require("node:test");
const { openWith, refused, words } = require("./at_the_page.cjs");
const { oddWords } = require("./writing.cjs");

const HERE = { files_indexed: 40, engine: "local", summary: "The limit is in one place.", matches: [{ path: "src/limit.mjs", line: 3, snippet: "limit()" }] };
const THERE = { repo: "tokio-rs/axum", commit: "1a2b3c", files_indexed: 1, engine: "llm", summary: "It joins the routes.", matches: [{ path: "src/lib.rs", line: 3, snippet: "fn merge()" }] };

async function asked(args, answers = {}, { files = [] } = {}) {
  const page = await openWith([], { "POST /api/agents/librarian": () => HERE, "POST /api/librarian/external": () => THERE, ...answers });
  page.loadsParts("librarian");
  page.of(`workspaceFilesList = ${JSON.stringify(files)}`);
  await page.page.executeSlashCommand({ name: "librarian", args });
  await page.settle();
  const answer = page.$("timeline").querySelectorAll(".entry").at(-1);
  return { ...page, answer, went: () => page.asked.map(({ what }) => what).filter((what) => /librarian/.test(what)) };
}

test("a question is about this project unless it begins with another repository", async () => {
  const to = async (args, files) => {
    const { went, asked: all } = await asked(args, {}, { files });
    const { body } = all.find(({ what }) => /librarian/.test(what));
    return [went()[0].replace("POST /api/", ""), { ...body }];
  };
  assert.deepEqual(await to("tokio-rs/axum how does merge work?"), ["librarian/external", { repo: "tokio-rs/axum", query: "how does merge work?" }]);
  assert.deepEqual(await to("tokio-rs/axum how does Router::merge work?"), ["librarian/external", { repo: "tokio-rs/axum", query: "how does Router::merge work?" }]);
  assert.deepEqual(await to("https://github.com/serde-rs/json Value enum"), ["librarian/external", { repo: "https://github.com/serde-rs/json", query: "Value enum" }]);
  assert.deepEqual(await to("parse_line_local_symbol"), ["agents/librarian", { query: "parse_line_local_symbol" }]);
  assert.deepEqual(await to("where is the limit?"), ["agents/librarian", { query: "where is the limit?" }]);
  assert.deepEqual(await to("tokio-rs/axum"), ["agents/librarian", { query: "tokio-rs/axum" }], "without a question it is one");
});

test("a file of the project is not taken for another repository", async () => {
  const { went } = await asked("src/limit.mjs what does it do?", {}, { files: [{ path: "src/limit.mjs" }] });
  assert.deepEqual(went(), ["POST /api/agents/librarian"]);
});

test("both answers say what was read, with the places that were found", async () => {
  const here = await asked("where is the limit?");
  assert.match(words(here.answer), /40 files.*The limit is in one place\..*src\/limit\.mjs, line 3.*limit\(\)/);
  const there = await asked("tokio-rs/axum how does merge work?");
  assert.match(words(there.answer), /tokio-rs\/axum.*1a2b3c.*1 file(?!s).*It joins the routes\..*src\/lib\.rs, line 3/);
  for (const { answer } of [here, there]) assert.deepEqual(oddWords(answer), []);
});

test("a place goes into the message box, and one of the project opens", async () => {
  const here = await asked("where is the limit?");
  here.type("Look: ");
  await here.press("Put it in the message box", here.answer);
  assert.equal(here.$("prompt").value, "@src/limit.mjs:3 Look: ");
  assert.ok(here.named("src/limit.mjs, line 3", here.answer), "the place is a button");
  const there = await asked("tokio-rs/axum how does merge work?");
  await there.press("Put it in the message box", there.answer);
  assert.equal(there.$("prompt").value, "[tokio-rs/axum src/lib.rs:3] ");
  assert.equal(there.named("src/lib.rs, line 3", there.answer), undefined, "it is not in this project");
});

test("a failure says why, in words", async () => {
  const there = await asked("tokio-rs/axum how?", { "POST /api/librarian/external": refused("Git could not get tokio-rs/axum.", 502) });
  assert.match(words(there.answer), /Git could not get tokio-rs\/axum\./);
  assert.doesNotMatch(words(there.answer), /\berror\b|\b0 files|HTTP/);
  assert.deepEqual(oddWords(there.answer), []);
  assert.equal(words(there.$("state")).includes("Reading"), false);
});

test("without a question the message box waits for one", async () => {
  const { went, $ } = await asked("");
  assert.deepEqual(went(), []);
  assert.equal($("prompt").value, "/librarian ");
});

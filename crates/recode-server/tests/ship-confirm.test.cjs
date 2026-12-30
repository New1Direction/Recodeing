"use strict";

// The sheet that publishes: it asks about a key that everyone could read, says what becomes public, sends once, and says
// what went wrong. What the server refuses and keeps is tested in crates/recode/tests/push_scan.rs and
// crates/recode-server/src/ship_consent.rs.
const test = require("node:test");
const assert = require("node:assert/strict");
const { choose, held, openWith, refused, words } = require("./at_the_page.cjs");
const { oddWords } = require("./writing.cjs");

const FOLDER = {
  project_name: "board", is_web_app: true, suggested_slug: "board", is_git_repo: true, branch: "main", has_remote: true, secret_scan_clean: true,
  changed_files: ["index.html"], insertions: 3, deletions: 1, suggested_commit_message: "Longer menu", suggested_pr_title: "Longer menu", suggested_pr_body: "Two dishes more.",
};
const [DEPLOY, COPY, SET_UP, COMMIT] = ["deploy-public", "publish-app", "provision-cloud-db", "git-pr"].map((name) => `POST /api/ship/${name}`);
const AGREE = "Everyone may read this key: publish";

/** The sheet of a folder with a web app. `answers` is what the server says to what is pressed. */
async function sheet(answers = {}, { page = "app", folder = {} } = {}) {
  const shown = await openWith(["ship.js"], { "GET /api/ship/preflight": () => ({ ...FOLDER, ...folder }), ...answers });
  await shown.page.RecodeShip.openModal(page);
  await shown.settle();
  return { ...shown, read: () => words(shown.sheet()) };
}
const asks = { code: 409, error: "public_token_unconfirmed", message: "Whoever opens it can copy the token.", confirm: ["abc"] };
const unlessAgreed = (answer) => ({ body }) => (body.confirm_public_keys ? answer : asks);

test("a deploy is asked for again with the person's word, and with what it was asked for", async () => {
  const { press, field, sent, read, named, sheet: open } = await sheet({ [DEPLOY]: unlessAgreed({ provider: "github_pages", public_url: "https://x.invalid/", left_out: [".env: it may have a secret in it"] }) });
  choose(field("Visitors' data is kept in"), "recode_rest");
  field("Address of the database").value = "https://db.example.invalid";
  field("Its public key").value = "a-token";
  await press("Publish");
  assert.match(read(), /Whoever opens it can copy the token\./);
  assert.equal(sent(DEPLOY).length, 1);
  assert.equal("confirm_public_keys" in sent(DEPLOY)[0], false);
  assert.deepEqual(oddWords(open()), []);

  // The word is for the token that was asked about, not for one typed in since.
  field("Its public key").value = "another";
  await press(AGREE);
  const [first, second, ...more] = sent(DEPLOY);
  assert.deepEqual(more, []);
  assert.deepEqual(second, { ...first, confirm_public_keys: ["abc"] });
  assert.equal(second.cloud_db.token, "a-token");
  assert.match(read(), /The app is online at GitHub Pages\..*https:\/\/x\.invalid\/.*Not published: \.env/);
  assert.equal(named(AGREE), undefined);
  assert.deepEqual(oddWords(open()), []);
});

test("a copy asks the same way, and a copy that cannot be downloaded says so", async () => {
  const { press, sent, read, sheet: open } = await sheet({ [COPY]: unlessAgreed({ files_copied: 2, share_url: "http://x.invalid/", bundle_url: "/gone.tar.gz", slug: "board" }) });
  await press("Make a copy here");
  await press(AGREE);
  assert.deepEqual(sent(COPY).map((one) => one.confirm_public_keys), [undefined, ["abc"]]);
  assert.match(read(), /A copy with 2 files is on this computer/);
  await press("Download as .tar.gz");
  assert.match(read(), /The file could not be loaded \(HTTP 404\)\./);
  assert.deepEqual(oddWords(open()), []);
});

test("nothing else that went wrong can be agreed to", async () => {
  for (const no of [
    { error: "secrets_detected", message: "flagged", confirm: ["abc"] },
    { error: "public_token_unconfirmed", message: "asked", confirm: [] },
    { error: "public_deploy_failed", message: "failed" },
  ]) {
    const { press, wrong, named } = await sheet({ [DEPLOY]: () => ({ code: 409, ...no }) });
    await press("Publish");
    assert.equal(wrong(), no.message);
    assert.equal(named(AGREE), undefined);
  }
});

test("while one thing is sent, nothing else is", async () => {
  const later = held();
  const { press, sent, settle, read } = await sheet({ [DEPLOY]: later.answer });
  await press("Publish");
  await press("Publish");
  await press("Make a copy here");
  assert.equal(sent(DEPLOY).length, 1);
  assert.equal(sent(COPY).length, 0);
  later.give({ provider: "vercel", public_url: "https://x.invalid/" });
  await settle();
  assert.match(read(), /online at Vercel/);
});

test("who can read what is said before anything is sent", async () => {
  const { read, field } = await sheet();
  assert.match(read(), /Everyone with the address can open the app, and read the data that it has here now\./);
  assert.match(read(), /into a public repository of yours/);
  choose(field("Visitors' data is kept in"), "recode_rest");
  assert.match(read(), /Everyone who opens the app can read, change and delete all of its data/);
});

test("a database is set up in place, and one that could not be says why", async () => {
  const answers = [{ cloud_db: { url: "https://db.example" } }, refused("Run `wrangler login` first.", 502)()];
  const { press, field, read } = await sheet({ [SET_UP]: () => answers.shift() });
  choose(field("Visitors' data is kept in"), "recode_rest");
  await press("Set up the database");
  assert.equal(field("Address of the database").value, "https://db.example");
  await press("Set up the database");
  assert.match(read(), /The database was not set up\. Run `wrangler login` first\./);
});

test("the changes are committed here only, or go to GitHub as a pull request", async () => {
  const { press, sent, read, field, sheet: open } = await sheet({ [COMMIT]: ({ body }) => (body.create_pr ? { note: "Committed on main, and pushed.", pr_url: "https://github.com/o/r/pull/1" } : { note: "Committed on main." }) }, { page: "pr" });
  assert.match(read(), /1 file has changes that are not committed: 3 lines added, 1 removed\./);
  field("Message of the commit").value = "Two dishes";
  await press("Only commit");
  assert.match(read(), /Committed on main\./);
  await press("Open pull request");
  assert.match(read(), /https:\/\/github\.com\/o\/r\/pull\/1/);
  const all = { branch: "main", commit_message: "Two dishes", pr_title: "Longer menu", pr_body: "Two dishes more." };
  assert.deepEqual(sent(COMMIT), [{ ...all, create_pr: false, push_remote: false }, { ...all, create_pr: true, push_remote: true }]);
  assert.deepEqual(oddWords(open()), []);
});

test("a project without an address on GitHub can commit, and is told why there is no more", async () => {
  const { press, sent, read, named, wrong } = await sheet({ [COMMIT]: refused("Nothing was committed.") }, { page: "pr", folder: { has_remote: false } });
  assert.match(read(), /has no address on GitHub yet/);
  assert.equal(named("Open pull request"), undefined);
  await press("Commit");
  assert.equal(sent(COMMIT)[0].push_remote, false);
  assert.equal(wrong(), "Nothing was committed.");
});

test("what was written stays while the other page of the sheet is looked at", async () => {
  const { press, field } = await sheet();
  field("Name").value = "The menu";
  await press("The changes");
  await press("An app");
  assert.equal(field("Name").value, "The menu");
});

test("a secret in the files, a folder without a page and a folder that cannot be read are said", async () => {
  assert.match((await sheet({}, { folder: { secret_scan_clean: false, secret_findings: ["config.js: a key"] } })).read(), /There may be a secret in the files: config\.js: a key/);
  assert.match((await sheet({}, { folder: { is_web_app: false } })).read(), /There is no web page in this folder/);
  const { wrong } = await sheet({ "GET /api/ship/preflight": refused("The folder is gone.") });
  assert.equal(wrong(), "The folder is gone.");
});

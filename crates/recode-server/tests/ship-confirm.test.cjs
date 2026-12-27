"use strict";

// The Ship panel asks about a key that everyone could read. What the server refuses and keeps is tested in
// crates/recode/tests/push_scan.rs and crates/recode-server/src/ship_consent.rs.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const source = fs.readFileSync(path.join(__dirname, "../ui/ship.js"), "utf8");

/** As much of an element as the panel uses. */
class Element {
  constructor(tag) {
    this.tag = tag;
    this.children = [];
    this.listeners = {};
    this.text = "";
    this.value = "";
    this.classList = { contains: () => false, add() {}, toggle() {} };
  }
  get textContent() {
    return this.text + this.children.map((child) => child.textContent).join(" ");
  }
  set textContent(text) {
    this.text = text;
    this.children = [];
  }
  append(...children) {
    this.children.push(...children);
    // A list shows its first choice.
    if (this.tag === "select" && !this.value) this.value = children[0].value;
  }
  prepend(...children) { this.children.unshift(...children); }
  replaceChildren(...children) { this.children = children; }
  addEventListener(name, listener) { this.listeners[name] = listener; }
  setAttribute() {}
  querySelector() { return null; }
  insertBefore(child) { this.children.push(child); }
  remove() {}
  click() { return this.listeners.click({ target: this, preventDefault() {} }); }
  all() { return [this, ...this.children.flatMap((child) => child.all())]; }
}

/** Open the panel on a web app. `answer` is what the server says to a request with this path and body. */
async function panel(answer) {
  const asked = [];
  const body = new Element("body");
  const document = {
    body,
    readyState: "complete",
    createElement: (tag) => new Element(tag),
    getElementById: () => null,
    querySelector: () => null,
    addEventListener() {},
  };
  const fetch = async (url, options = {}) => {
    const sent = options.body && JSON.parse(options.body);
    if (sent) asked.push([url, sent]);
    const page = { project_name: "board", is_web_app: true, suggested_slug: "board" };
    const [status, data] = sent ? answer(url, sent) : [200, page];
    return { ok: status < 400, status, json: async () => data };
  };
  const context = vm.createContext({ document, fetch, sessionStorage: { getItem: () => "" }, navigator: {} });
  vm.runInContext(source, context, { filename: "ship.js" });
  await context.RecodeShip.openModal("");
  const button = (label) => body.all().find((item) => item.tag === "button" && item.textContent === label);
  const field = (start) => body.all().find((item) => item.placeholder?.startsWith(start));
  return { asked, body, button, field };
}

const AGREE = "Everyone may read this key: publish";
const refusal = [409, { error: "public_token_unconfirmed", message: "Whoever opens it can copy the token.", confirm: ["abc"] }];

test("a deploy is asked for again with the person's word, and with what it was asked for", async () => {
  const page = await panel((url, sent) =>
    sent.confirm_public_keys ? [200, { provider: "github_pages", public_url: "https://x.invalid/" }] : refusal,
  );
  const choice = page.body.all().find((item) => item.tag === "select" && item.children.some((option) => option.value === "recode_rest"));
  choice.value = "recode_rest";
  page.field("https://your-db").value = "https://db.example.invalid";
  page.field("Optional").value = "a-token";
  await page.button("Deploy via CLI").click();
  assert.match(page.body.textContent, /Whoever opens it can copy the token\./);
  assert.equal(page.asked.length, 1);
  assert.equal("confirm_public_keys" in page.asked[0][1], false);

  // The word is for the token that was asked about, not for one typed in since.
  page.field("Optional").value = "another";
  await page.button(AGREE).click();
  assert.equal(page.asked.length, 2);
  assert.equal(page.asked[1][0], "/api/ship/deploy-public");
  assert.deepEqual(page.asked[1][1], { ...page.asked[0][1], confirm_public_keys: ["abc"] });
  assert.equal(page.asked[1][1].cloud_db.token, "a-token");
  assert.match(page.body.textContent, /Deployed via github_pages/);
  assert.equal(page.button(AGREE), undefined);
});

test("a snapshot asks the same way", async () => {
  const page = await panel((url, sent) =>
    sent.confirm_public_keys ? [200, { files_copied: 2, share_url: "http://x.invalid/" }] : refusal,
  );
  await page.button("Export Local Snapshot & .tar.gz").click();
  await page.button(AGREE).click();
  assert.deepEqual(page.asked.map(([url, sent]) => [url, sent.confirm_public_keys]), [
    ["/api/ship/publish-app", undefined],
    ["/api/ship/publish-app", ["abc"]],
  ]);
  assert.match(page.body.textContent, /Snapshot ready \(2 files\)/);
});

test("nothing else that went wrong can be agreed to", async () => {
  for (const refused of [
    { error: "secrets_detected", message: "flagged", confirm: ["abc"] },
    { error: "public_token_unconfirmed", message: "asked", confirm: [] },
    { error: "public_deploy_failed", message: "failed" },
  ]) {
    const page = await panel(() => [409, refused]);
    await page.button("Deploy via CLI").click();
    assert.match(page.body.textContent, new RegExp(refused.message));
    assert.equal(page.button(AGREE), undefined);
  }
});

/** Choose the Worker as the app's database and set it up. What the page says before and after that. */
async function setUpWorker(answer) {
  const page = await panel(answer);
  const all = page.body.all();
  const kind = all.find((item) => item.tag === "select" && item.children.some((option) => option.value === "recode_rest"));
  const note = all.find((item) => item.className?.includes("rc-ship-db-note"));
  kind.value = "recode_rest";
  kind.listeners.change();
  const before = !note || note.hidden ? "" : note.textContent;
  await page.button("Provision Worker KV").click();
  return { before, after: note?.textContent || "" };
}

test("who can read and change the data is said before the database is set up", async () => {
  const { before } = await setUpWorker(() => [200, { cloud_db: { url: "https://db.example" } }]);
  assert.match(before, /Everyone who opens the app can read, change and delete all of its data/);
});

test("a database that could not be set up says why", async () => {
  const message = "Could not create Cloudflare KV namespace via `wrangler` (run `wrangler login` first)";
  const { after } = await setUpWorker(() => [502, { error: "wrangler_kv_failed", message }]);
  assert.ok(after.includes(message), after);
});

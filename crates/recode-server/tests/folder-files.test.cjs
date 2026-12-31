"use strict";

// The files that the page names are those of the folder that is open: in the editor, behind an @ and in the tree. A file
// that was open in another folder is never saved into this one, and what was typed there is still there on the way back.
const test = require("node:test");
const assert = require("node:assert/strict");
const { dashboard, openPage } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");

const SHOP = { "README.md": "# Shop", "src/models.mjs": "a", "src/checkout/my-models-list.mjs": "b", "docs/old/remodel.md": "c", "src/index.mjs": "d" };
const BLOG = { "README.md": "# Blog", "posts/first.md": "e" };
const FOLDERS = { "/work/shop": SHOP, "/work/blog": BLOG };
const settled = (view) => ({ current: view, current_name: view.split("/").at(-1), recent: [] });

/** A page with the folder /work/shop open, where another one can be opened. */
async function openShop({ cut = false, more = {} } = {}) {
  let open = "/work/shop";
  const page = openPage({
    answers: {
      "GET /api/files": () => ({
        root: open, project_name: open.split("/").at(-1), cut,
        files: Object.entries(FOLDERS[open]).map(([path, text]) => ({ path, size: text.length })),
      }),
      "POST /api/files/read": ({ body }) => ({ path: body.path, content: FOLDERS[open][body.path] }),
      "POST /api/files/write": () => ({ ok: true }),
      "GET /api/workspaces": () => settled(open),
      "POST /api/workspaces/switch": ({ body }) => settled((open = body.path)),
      ...more,
    },
  });
  await page.settle();
  page.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  const editor = page.$("editor-textarea");
  return {
    page, editor,
    async files() { page.$("nav-files").click(); await page.pass(50); },
    async go(folder) {
      const chats = page.lines.length;
      void page.page.recodeSwitchWorkspace(folder);
      await page.pass(50);
      if (page.lines.length > chats) page.line().open({ chat: `chat-${folder}`, project: folder }, dashboard("caught_up", { working: false }));
      await page.pass(50);
    },
    async write(text) {
      editor.value = text;
      editor.dispatchEvent(new Event("input", { bubbles: true }));
      await page.pass(50);
    },
    written: () => page.asked.filter(({ what }) => what === "POST /api/files/write").map(({ body }) => body),
  };
}
const suggested = (page) => [...page.$("at-palette").children].map((one) => one.querySelector("strong").textContent);

test("another folder is opened: the editor lets go of the files of the old one, and saves none of them into it", async () => {
  const { page, editor, files, go, write, written } = await openShop();
  await files();
  assert.equal(editor.value, "# Shop");
  await write("# Shop, half rewritten");

  await go("/work/blog");
  assert.doesNotMatch(editor.value, /Shop/, "the file of the other folder is not in the editor");
  await page.page.saveEditorFile?.();
  await page.settle();
  assert.deepEqual(written().filter(({ content }) => /Shop/.test(content)), [], "no text of the old folder was saved into this one");

  await files();
  assert.equal(editor.value, "# Blog", "Files shows the folder that is open");
  await go("/work/shop");
  await files();
  assert.equal(editor.value, "# Shop, half rewritten", "what was typed is still there");
});

test("a file is saved with the folder it was read from, so that the server can refuse it in another one", async () => {
  const { page, files, write, written } = await openShop();
  await files();
  await write("# Shop, better");
  page.$("editor-save-btn").click();
  await page.settle();
  assert.deepEqual(written(), [{ path: "README.md", content: "# Shop, better", root: "/work/shop" }]);
});

test("an @ names the files of the folder that is open, the likeliest first, and reads none of them", async () => {
  const { page, go } = await openShop();
  page.type("look at @models");
  await page.pass(50);
  assert.deepEqual(suggested(page), ["@src/models.mjs", "@src/checkout/my-models-list.mjs"]);
  page.type("look at @remo");
  await page.pass(50);
  assert.equal(suggested(page)[0], "@docs/old/remodel.md");
  page.type("look at @srcidx");
  await page.pass(50);
  assert.deepEqual(suggested(page), ["@src/index.mjs"], "letters in this order are enough");
  assert.equal(page.asked.some(({ what }) => what === "POST /api/files/read"), false);

  page.type("");
  await go("/work/blog");
  page.type("look at @");
  await page.pass(50);
  assert.deepEqual(suggested(page).sort(), ["@README.md", "@posts/first.md"]);
});

test("a file that the agent made is behind the @ the next time", async () => {
  const { page } = await openShop();
  page.type("@new");
  await page.pass(50);
  assert.deepEqual(suggested(page), []);
  SHOP["src/new.mjs"] = "f";
  try {
    page.type("");
    await page.pass(6_000);
    page.type("@new");
    await page.pass(50);
    assert.deepEqual(suggested(page), ["@src/new.mjs"]);
  } finally {
    delete SHOP["src/new.mjs"];
  }
});

test("Files begins with the folders closed, except the ones the open file is in", async () => {
  const { page, files } = await openShop();
  await files();
  const names = () => [...page.$("files-tree").querySelectorAll(".files-tree-name")].map((one) => one.textContent);
  assert.deepEqual(names(), ["docs", "src", "README.md"]);
  await page.of("openEditorFile")("src/checkout/my-models-list.mjs");
  await page.settle();
  assert.deepEqual(names(), ["docs", "src", "checkout", "my-models-list.mjs", "index.mjs", "models.mjs", "README.md"]);
});

test("a list that stops before the end says so, in Files and nowhere as a full count", async () => {
  const { page, files } = await openShop({ cut: true });
  await files();
  assert.equal(page.$("files-count-pill").textContent, "First 5 files");
  const whole = await openShop();
  await whole.files();
  assert.equal(whole.page.$("files-count-pill").textContent, "5 files");
});

test("a new file, a copy and a dropped file ask not to replace one that is there", async () => {
  const taken = { code: 409, error: "file_exists", message: "There is already a file with this name." };
  const { page, files, written } = await openShop({ more: { "POST /api/files/write": ({ body }) => (body.create ? taken : { ok: true }) } });
  await files();
  page.$("files-new-btn").click();
  page.$("files-new-path-input").value = "src/index.mjs";
  page.$("files-inline-create").dispatchEvent(new Event("submit", { bubbles: true }));
  await page.settle();
  await page.of("duplicateCurrentEditorFile")();
  assert.ok(written().length >= 2);
  assert.ok(written().every((one) => one.create === true && one.root === "/work/shop"), "each says that the file is to be a new one");
  assert.equal(page.$("editor-textarea").value, "# Shop", "the editor stays with the file it had");
  assert.match(page.document.body.textContent, /There is already a file with this name/);
});

test("another file is opened while one is being saved: each keeps its own text", async () => {
  let answer;
  const { page, editor, files, write } = await openShop({ more: { "POST /api/files/write": () => new Promise((done) => { answer = () => done({ ok: true }); }) } });
  await files();
  await write("# Shop, one");
  page.$("editor-save-btn").click();
  await page.settle();
  await page.of("openEditorFile")("src/index.mjs");
  answer();
  await page.pass(50);
  assert.equal(editor.value, "d");
  assert.equal(page.$("editor-dirty-pill").hidden, true, "nobody changed src/index.mjs");
  await page.of("openEditorFile")("README.md");
  assert.equal(editor.value, "# Shop, one");
  assert.equal(page.$("editor-dirty-pill").hidden, true, "README.md is saved");
});

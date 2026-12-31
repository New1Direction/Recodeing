"use strict";

// The version of the page without a server answers the page's requests itself. Three of them asked for a
// variable that was not there, so reading or saving hooks, threads and automations failed every time.
const test = require("node:test");
const assert = require("node:assert/strict");
const { resolveObjectURL } = require("node:buffer");
const vm = require("node:vm");
const { allInSight, choose, openWith, words } = require("./at_the_page.cjs");
const { browserBuild } = require("./browser_build.cjs");
const { oddWords } = require("./writing.cjs");

test("in the browser version hooks and rules are saved and read back", async (t) => {
  const call = await browserBuild(t);
  assert.deepEqual((await call("/api/gate/config", undefined, "GET")).hooks, []);
  const hooks = [{ event: "Stop", matcher: "", command: "true" }];
  assert.equal((await call("/api/gate/config", { hooks, rules: [] })).ok, true);
  assert.deepEqual((await call("/api/gate/config", undefined, "GET")).hooks, hooks);
});

test("in the browser version a thread is made, listed and removed", async (t) => {
  const call = await browserBuild(t);
  const listed = async () => (await call("/api/threads", undefined, "GET")).threads.map((thread) => thread.title);
  assert.deepEqual(await listed(), []);
  await call("/api/threads", { prompt: "Fix the parser" });
  assert.deepEqual(await listed(), ["Fix the parser"]);
  const [{ id }] = (await call("/api/threads", undefined, "GET")).threads;
  await call(`/api/threads/${id}`, undefined, "DELETE");
  assert.deepEqual(await listed(), []);
});

test("in the browser version an automation is made, listed and removed", async (t) => {
  const call = await browserBuild(t);
  const listed = async () => (await call("/api/automations", undefined, "GET")).automations.map((job) => job.name);
  assert.deepEqual(await listed(), []);
  const { automation } = await call("/api/automations", { name: "Nightly check", prompt: "Look" });
  assert.deepEqual(await listed(), ["Nightly check"]);
  await call(`/api/automations/${automation.id}`, undefined, "DELETE");
  assert.deepEqual(await listed(), []);
});

// ---- nothing is made up ------------------------------------------------------------------------------

test("the browser version says what only Recodeing on a computer can do, and does not act as if it did it", async (t) => {
  const call = await browserBuild(t);
  const asks = {
    "/api/visual/audit": { viewport: "mobile" },
    "/api/visual/url-blueprint": { url: "https://example.com" },
    "/api/orbs/launch": { prompt: "Fix the parser" },
    "/api/orbs/triggers": { kind: "github_issues" },
    "/api/orbs/config": { default_driver: "fly" },
    "/api/phone-pair": {},
    "/api/multiplayer/rooms": { permission: "co_steer" },
    "/api/bakeoff": { prompt: "A new head" },
    "/api/ship/publish-app": { slug: "cafe" },
    "/api/ship/deploy-public": { slug: "cafe" },
  };
  for (const [route, body] of Object.entries(asks)) {
    const said = await call(route, body);
    assert.equal(said.status, 400, `${route} answers ${JSON.stringify(said).slice(0, 200)}`);
    assert.match(said.message, /^[A-Z][^·→—]*\.$/, route);
  }
  const look = (route) => call(route, undefined, "GET");
  assert.deepEqual((await look("/api/orbs")).orbs, []);
  assert.equal(Object.values((await look("/api/orbs/status")).drivers).some((one) => one.ready), false);
  assert.deepEqual((await look("/api/multiplayer/rooms")).rooms, []);
  const phone = await look("/api/phone-pair");
  assert.deepEqual([phone.active, phone.candidates, phone.paired_devices], [false, [], []]);
});

test("a check in the browser version is looked at, and a command is not said to work", async (t) => {
  const call = await browserBuild(t);
  const add = async (check) => (await call("/api/pins", check)).pin.last_passed;
  assert.equal(await add({ kind: "web_dom", title: "Has a head", target: "no-such.html", must_contain: ["<h1"] }), false);
  assert.equal(await add({ kind: "shell_cmd", title: "The tests pass", target: "npm test" }), null);
  const states = (await call("/api/pins/verify", {})).pins.map((one) => [one.title, one.last_passed]);
  assert.deepEqual(states.slice(0, 2), [["The tests pass", null], ["Has a head", false]]);
});

test("the walk through the changes does not show a file that did not change as new", async (t) => {
  const call = await browserBuild(t);
  const before = await call("/api/changes/tour", { range: "working" });
  assert.match(before.overview, /^Nothing has changed yet\./);
  assert.deepEqual(before.steps.filter((one) => one.added > 0 || one.hunks.some((hunk) => hunk.lines.some((line) => line[0] !== " "))), []);
  await call("/api/apps/create", { name: "Cafe" });
  const after = await call("/api/changes/tour", { range: "working" });
  assert.match(after.overview, /files changed/);
  assert.ok(after.steps.some((one) => one.added > 0));
});

/** Files of the project as they were kept, and then as they are now. */
async function changedIn(call, kept, now) {
  const write = async (files) => { for (const [path, content] of Object.entries(files)) await call("/api/files/write", { path, content }); };
  await write(kept);
  const { files } = await call("/api/changes/keep");
  assert.deepEqual(files, [], "what was kept is not a change any more");
  await write(now);
  const read = async (path) => (await call("/api/files/read", { path })).content;
  return { read, changes: () => call("/api/changes", undefined, "GET") };
}

test("in the browser version a line, a group and a file are taken back, each with a way to undo it", async (t) => {
  const call = await browserBuild(t);
  const lines = Array.from({ length: 20 }, (_, at) => `line ${at + 1}`);
  const before = `${lines.join("\n")}\n`;
  const after = before.replace("line 2\n", "second\n").replace("line 18\n", "line 18\nextra\n");
  const { read, changes } = await changedIn(call, { "a.txt": before }, { "a.txt": after });
  const view = await changes();
  assert.deepEqual([view.is_git_repo, view.branch], [false, null], "there is no Git in a browser");
  const [file] = view.files;
  assert.deepEqual([file.path, file.added, file.removed, file.hunks.length], ["a.txt", 2, 1, 2]);

  const lineOf = (hunk, text) => file.hunks[hunk].lines.indexOf(text);
  const steps = [
    ["revert-line", { hunk_index: 0, line: lineOf(0, "-line 2") }, after.replace("second\n", "line 2\nsecond\n")],
    ["revert-line", { hunk_index: 1, line: lineOf(1, "+extra") }, after.replace("extra\n", "")],
    ["revert-hunk", { hunk_index: 1 }, after.replace("extra\n", "")],
    ["revert-file", {}, before],
  ];
  for (const [what, part, expected] of steps) {
    const { revert } = await call(`/api/changes/${what}`, { path: "a.txt", ...part });
    assert.equal(await read("a.txt"), expected, what);
    await call("/api/changes/rewind", { checkpoint_id: revert.safety_checkpoint });
    assert.equal(await read("a.txt"), after, `${what} is undone`);
  }
  const { status, message } = await call("/api/changes/revert-line", { path: "a.txt", hunk_index: 0, line: 0 });
  assert.equal(status, 400);
  assert.match(message, /not one that changed/);
});

test("in the browser version the check names the line of the file, and says it as the server does", async (t) => {
  const call = await browserBuild(t);
  const start = Array.from({ length: 9 }, (_, at) => `const n${at} = ${at};\n`).join("");
  await changedIn(call, { "app.js": start }, { "app.js": `${start}page.innerHTML = name;\n`, "notes.txt": "TODO later\n" });
  const { summary, findings } = await call("/api/changes/review", {});
  assert.equal(summary, "Looked at 2 changed files and found 2 possible problems.");
  assert.deepEqual(findings.map((one) => [one.path, one.line, one.severity]), [["app.js", 10, "bug"], ["notes.txt", 1, "suggestion"]]);
  const one = await call("/api/changes/review", { path: "notes.txt" });
  assert.equal(one.summary, "Looked at 1 changed file and found 1 possible problem.");
});

test("the Changes panel works in the browser version, without a word about Git", async (t) => {
  const page = await openWith([]);
  page.loadsParts("diff-view", "changes-view", "changes-tabs");
  const call = await browserBuild(t, page.page);
  page.of("standaloneBrowserOs = true");
  await changedIn(call, { "a.txt": "one\ntwo\n" }, { "a.txt": "one\nzwei\n" });
  const panel = page.$("changes-modal");
  const settle = async () => { for (let at = 0; at < 6; at += 1) await page.pass(20); };
  void page.page.openChangesModal();
  await settle();
  assert.match(words(panel), /a\.txt.*two.*zwei/);
  const seen = [];
  for (const name of ["Step by step", "Problems", "Checkpoints", "Files"]) {
    await page.press(name, panel);
    await settle();
    seen.push(allInSight(panel));
    assert.deepEqual(oddWords(panel), [], name);
  }
  assert.doesNotMatch(seen.join(" "), /\bgit\b|commit|branch|push|stage|opfs/i);
  await page.press("Keep changes", panel);
  await settle();
  assert.match(words(panel), /Nothing has changed/);
});

test("an app that the browser version begins has plain words in it", async (t) => {
  const page = await openWith([]);
  const call = await browserBuild(t, page.page);
  await call("/api/apps/create", { name: "Cafe", idea: "" });
  const files = (await Promise.all(["index.html", "app.js"].map((name) => call("/api/files/read", { path: name })))).map((one) => one.content);
  for (const text of files) {
    assert.ok(text, "the file is there");
    assert.doesNotMatch(text, /RecodeDB Live|App Studio|[·→✓—]/);
  }
  assert.match(files[0], /<input id="item-input" aria-label="New item"/);
});

/** The scripts of the preview in their order, and what the first of them tells the page around it. */
async function preview(call) {
  const { preview_url } = await call("/api/apps/preview", undefined, "GET");
  const html = await resolveObjectURL(preview_url).text();
  const scripts = [...html.matchAll(/<script>([\s\S]*?)<\/script>/g)].map((one) => one[1]);
  const [told, heard] = [[], {}];
  const listen = (name, run) => { (heard[name] ??= []).push(run); };
  class Element { constructor(more) { Object.assign(this, more); } }
  const window = { addEventListener: listen, parent: { postMessage: (said) => told.push(JSON.parse(JSON.stringify(said))) } };
  const context = vm.createContext({ window, Element, localStorage: { getItem: () => null, setItem() {} }, document: { addEventListener: listen, documentElement: { style: {} } } });
  vm.runInContext(scripts[0], context);
  const happen = (name, event) => { for (const run of heard[name] ?? []) run({ preventDefault() {}, stopPropagation() {}, ...event }); };
  return { html, scripts, told, happen, Element, window: context.window };
}

test("in the browser version's preview a part can be picked, and what goes wrong reaches the page", async (t) => {
  const call = await browserBuild(t);
  await call("/api/apps/create", { name: "Cafe", idea: "" });
  const { told, happen, Element } = await preview(call);
  const head = new Element({ tagName: "H1", id: "", className: "", textContent: "Cafe" });
  happen("click", { target: head });
  assert.deepEqual(told, [], "a press is a press until picking is on");
  happen("message", { data: { type: "recode-tap-mode", enabled: true } });
  happen("click", { target: head });
  assert.deepEqual(told.splice(0), [{ type: "recode-element-picked", selector: "h1", text: "Cafe" }]);
  happen("error", { message: "col is not defined", filename: "app.js", lineno: 3 });
  happen("unhandledrejection", { reason: new Error("no answer") });
  assert.deepEqual(told.map((one) => [one.type, one.entry.message]), [["recode-runtime-error", "col is not defined"], ["recode-runtime-error", "no answer"]]);
});

test("the data of an app is there before the app's own scripts, which stay as they were written", async (t) => {
  const call = await browserBuild(t);
  await call("/api/files/write", { path: "index.html", content: '<html><head><script src="/recode-app-sdk.js"></script></head><body><script>use(window.RecodeDB)</script></body></html>' });
  await call("/api/files/write", { path: "app.js", content: 'price.replace(/x/, "$&$\'");' });
  const { scripts, window } = await preview(call);
  assert.equal(typeof window.RecodeDB.collection, "function");
  assert.deepEqual(scripts.slice(1), ["use(window.RecodeDB)", 'price.replace(/x/, "$&$\'");']);
});

// ---- a folder of the computer, and a model with a key ------------------------------------------------

/** A folder as the browser gives it. Files named in `locked` cannot be written. */
function folder(name, files, locked = []) {
  const written = { ...files };
  return {
    name,
    written,
    async *entries() {
      for (const [one, text] of Object.entries(files)) {
        const bytes = new TextEncoder().encode(text);
        yield [one, { kind: "file", getFile: async () => ({ size: bytes.length, arrayBuffer: async () => bytes.buffer.slice(0) }) }];
      }
    },
    getFileHandle: async (one) => ({
      createWritable: async () => {
        if (locked.includes(one)) throw new Error("locked");
        return { write: async (text) => { written[one] = text; }, close: async () => {} };
      },
    }),
    removeEntry: async (one) => { delete written[one]; },
  };
}

async function browserPage(t, showDirectoryPicker) {
  const page = await openWith(["webgpu.js"]);
  if (showDirectoryPicker) page.page.showDirectoryPicker = showDirectoryPicker;
  const call = await browserBuild(t, page.page);
  const corner = page.document.getElementById("recode-browser-live-btn");
  corner.click();
  await page.settle();
  const press = async (name, scope) => {
    await page.press(name, scope);
    await page.pass(20);
  };
  return { ...page, call, corner, press };
}

test("a folder and a model are set in one sheet, in plain words", async (t) => {
  const { sheet, corner } = await browserPage(t);
  assert.equal(words(corner), "Folder and model");
  assert.equal(corner.getAttribute("style"), null);
  assert.equal(words(sheet().querySelector("h2")), "Folder and model");
  assert.deepEqual(oddWords(sheet()), []);
  for (const field of sheet().querySelectorAll("input, select")) assert.ok(field.closest("label")?.querySelector("span")?.textContent);
  assert.equal(sheet().querySelectorAll("button.primary").length, 1);
  assert.match(words(sheet()), /This browser cannot open a folder/);
});

test("a key goes to the company it is from: another one gets an empty field, and nothing connects without a key", async (t) => {
  const { page, press, field, wrong, corner, sheet } = await browserPage(t);
  choose(field("Company"), "gemini");
  field("Key").value = "test-key";
  choose(field("Company"), "openai");
  assert.equal(field("Key").value, "");
  await press("Connect the model");
  assert.match(wrong(), /key/);
  assert.equal(page.RecodeWebGPU.isByokActive(), false);
  field("Key").value = "other-key";
  await press("Connect the model");
  const saved = page.RecodeWebGPU.getByokConfig();
  assert.deepEqual([saved.provider, saved.apiKey, saved.persistLocal], ["openai", "other-key", false]);
  assert.equal(words(corner), "Folder and model: OpenAI");
  assert.equal(sheet(), null, "it is done, so the sheet closes");
  corner.click();
  await press("Disconnect");
  assert.equal(page.RecodeWebGPU.isByokActive(), false);
  assert.equal(words(corner), "Folder and model");
});

test("a folder is opened, and a file that could not be written there is named", async (t) => {
  const given = folder("cafe", { "a.txt": "one", "b.txt": "two" }, ["b.txt"]);
  const { press, sheet, corner, call } = await browserPage(t, async () => given);
  await press("Open a folder");
  assert.match(words(sheet()), /cafe is open, with 2 files\./);
  assert.equal(words(corner), "Folder and model: cafe");
  await call("/api/files/write", { path: "b.txt", content: "changed" });
  assert.equal(words(corner), "Folder and model: cafe, 1 file is not written");
  corner.click();
  assert.match(words(sheet()), /Not written to the folder: b\.txt\./);
  assert.deepEqual(oddWords(sheet()), []);
  await press("Write all files again");
  assert.equal(given.written["a.txt"], "one");
  assert.match(words(sheet()), /Not written to the folder: b\.txt\./);
});

/** A folder in the browser's own store, where the page keeps its files over a reload. */
function kept() {
  const inside = new Map();
  const at = (name, make, { create } = {}) => {
    if (!inside.has(name) && !create) throw Object.assign(new Error("not there"), { name: "NotFoundError" });
    if (!inside.has(name)) inside.set(name, make());
    return inside.get(name);
  };
  const file = () => {
    const one = { kind: "file", text: "", getFile: async () => ({ text: async () => one.text }) };
    one.createWritable = async () => ({ write: async (text) => { one.text = text; }, close: async () => {} });
    return one;
  };
  return {
    kind: "directory", inside,
    getDirectoryHandle: async (name, how) => at(name, kept, how),
    getFileHandle: async (name, how) => at(name, file, how),
    removeEntry: async (name) => { inside.delete(name); },
    entries: () => inside.entries(),
  };
}

test("after a reload there are the files of the folder, and not also those of the sample", async (t) => {
  const store = kept();
  const { page, press, call } = await browserPage(t, async () => folder("cafe", { "a.txt": "one" }));
  page.navigator.storage = { getDirectory: async () => store };
  await call("/api/files/write", { path: "sample.txt", content: "of the sample" });
  assert.ok(store.inside.get("recode-workspace").inside.has("sample.txt"));
  await press("Open a folder");
  assert.deepEqual([...store.inside.get("recode-workspace").inside.keys()], ["a.txt"]);
});

test("a folder that is not chosen after all is no error", async (t) => {
  const { press, wrong, sheet } = await browserPage(t, async () => { throw Object.assign(new Error("The user aborted a request."), { name: "AbortError" }); });
  await press("Open a folder");
  assert.equal(wrong(), "");
  assert.doesNotMatch(words(sheet()), /aborted/);
});

// ---- the chat, and a model that runs in the page -----------------------------------------------------

test("without a model the chat says so, and changes no file but those of the sample", async (t) => {
  const { page } = await openWith(["webgpu.js"]);
  const call = await browserBuild(t, page);
  const mod = await page.RecodeBrowserOS.ensureWasm();
  const ask = async (text) => (await page.RecodeWebGPU.runBrowserPrompt(text, mod, null, null)).text;
  const read = async (name) => (await call("/api/files/read", { path: name })).content;
  assert.match(await ask("What is this?"), /^No model is connected/);
  assert.match(await ask("Fix the parser"), /^No model is connected, so this is only an example of a change/);
  assert.match(await read("main.py"), /def format_title/);
  // The files of a person's own project often have these names too.
  await call("/api/files/write", { path: "main.py", content: "print('mine')\n" });
  await call("/api/files/write", { path: "test_main.py", content: "# mine\n" });
  assert.match(await ask("Fix the parser"), /^No model is connected, so nothing was changed/);
  assert.deepEqual([await read("main.py"), await read("test_main.py")], ["print('mine')\n", "# mine\n"]);
});

test("a model that could not be loaded is not said to be ready", async () => {
  const { RecodeWebGPU } = (await openWith(["webgpu.js"])).page;
  const said = [];
  const result = await RecodeWebGPU.loadModel(RecodeWebGPU.models[0].id, (text) => said.push(text), (_done, text) => said.push(text));
  assert.equal(result.ok, false);
  assert.equal(RecodeWebGPU.activeModelId, null);
  said.push(result.message, (await RecodeWebGPU.probeWebGpu()).reason, (await RecodeWebGPU.runComputeBenchmark()).message);
  for (const one of RecodeWebGPU.models) said.push(one.label, one.note);
  for (const text of said) assert.doesNotMatch(text, /[·—~]|Armed|harness|Wasm|WebGPU|VRAM|adapter/);
});

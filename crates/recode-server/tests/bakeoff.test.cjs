"use strict";

// What the bake-off dialog offers and says when a variant is kept. The server's side is tested in
// crates/recode-server/src/changes_api/checkpoint_tests/winners.rs.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const source = fs.readFileSync(path.join(__dirname, "../ui/bakeoff.js"), "utf8");
const settled = () => new Promise((resolve) => setTimeout(resolve, 10));

/** Just enough of an element: children, text and listeners. */
function makeElement(tag) {
  const listeners = {};
  const node = {
    tagName: tag.toUpperCase(),
    className: "",
    dataset: {},
    options: [],
    children: [],
    own: "",
    get textContent() { return node.own + node.children.map((child) => child.textContent ?? child).join(" "); },
    set textContent(text) { [node.own, node.children] = [String(text), []]; },
    append: (...children) => { node.children.push(...children); },
    replaceChildren: (...children) => { [node.own, node.children] = ["", children]; },
    remove() {},
    setAttribute() {},
    focus() {},
    addEventListener: (type, run) => { listeners[type] = run; },
    click: () => listeners.click?.({ target: node }),
    all: () => node.children.flatMap((child) => (child.all ? [child, ...child.all()] : [])),
  };
  return node;
}

function bakeOff(id, more = {}) {
  const variant = (side) => ({ side, spec: { label: `${id} ${side}` }, status: "COMPLETED", branch: `bakeoff/${id}-${side}`, files_changed: ["a.txt"] });
  return { id, project_path: "/work/shop", is_of_open_project: true, applied_winner: null, variant_a: variant("a"), variant_b: variant("b"), ...more };
}

/** The dialog, open, with these bake-offs. `apply` answers `[status, data]` when a variant is to be kept. */
async function dialog(bakeOffs, apply = () => [200, {}]) {
  const body = makeElement("body");
  const did = { kept: [], polls: 0 };
  const page = vm.createContext({
    document: { readyState: "complete", body, createElement: makeElement, getElementById: () => null, querySelector: () => null },
    sessionStorage: { getItem: () => "secret" },
    setInterval: () => (did.polls += 1),
    clearInterval() {},
    fetch: async (url, { method, body: sent }) => {
      const [status, data] = (() => {
        if (method === "GET" && url === "/api/bakeoff") return [200, { bakeoffs: bakeOffs }];
        if (method === "GET") return [200, { bakeoff: bakeOffs.find((bake) => url.endsWith(bake.id)) }];
        did.kept.push([url, JSON.parse(sent)]);
        return apply(did.kept.length);
      })();
      return { ok: status < 400, status, json: async () => data };
    },
  });
  vm.runInContext(source, page, { filename: "bakeoff.js" });
  page.RecodeBakeoff.openModal();
  await settled();
  const all = () => body.children.at(-1).all();
  const button = (label) => all().find((node) => node.tagName === "BUTTON" && node.textContent.includes(label));
  const banner = () => all().find((node) => node.className === "rc-ship-banner").textContent;
  const click = async (label) => {
    button(label).click();
    await settled();
  };
  return { did, all, button, banner, click, page, body };
}

test("a bake-off of another project offers no button to keep a variant", async () => {
  const other = bakeOff("bake_1", { is_of_open_project: false });
  const { button, all } = await dialog([other]);
  assert.equal(button("Keep Variant"), undefined);
  assert.ok(button("Tour Branch"));
  assert.ok(all().some((node) => node.textContent.includes("/work/shop") && node.textContent.includes("another project")));
});

test("the dialog opens with the newest bake-off of the open project", async () => {
  const listed = [bakeOff("bake_3", { is_of_open_project: false }), bakeOff("bake_2"), bakeOff("bake_1")];
  const { all, button, page, body } = await dialog(listed);
  const shows = (id) => all().some((node) => node.textContent === `${id} a`);
  assert.ok(shows("bake_2") && !shows("bake_3"));
  assert.ok(button("Keep Variant A"));
  // Also when it is opened once more, after another project was.
  [listed[0].is_of_open_project, listed[1].is_of_open_project] = [true, false];
  page.RecodeBakeoff.openModal();
  await settled();
  assert.equal(body.children.length, 2);
  assert.ok(shows("bake_3") && !shows("bake_2"));
});

test("a bake-off that still runs is looked at again after the dialog was closed", async () => {
  const running = bakeOff("bake_1");
  running.variant_a.status = "RUNNING";
  assert.equal((await dialog([running])).did.polls, 1);
  assert.equal((await dialog([bakeOff("bake_1")])).did.polls, 0);
});

test("a kept variant says what came, what did not, and how to undo it", async () => {
  const answer = {
    applied: true,
    files_applied: 2,
    files_removed: 1,
    not_applied: { count: 3, names: ["dist/", "run.log"] },
    safety_checkpoint: "cp-1-9",
    safety_label: "Before keeping variant A",
  };
  const { did, banner, click } = await dialog([bakeOff("bake_1")], () => [200, answer]);
  await click("Keep Variant A");
  assert.deepEqual(did.kept, [["/api/bakeoff/bake_1/apply", { winner: "a" }]]);
  assert.equal(
    banner(),
    "Kept Variant A: 2 files written, 1 file deleted. Not taken over: `dist/`, `run.log` and 1 more. To undo this, rewind to: Before keeping variant A",
  );
  const same = await dialog([bakeOff("bake_1")], () => [200, { applied: true, files_applied: 0, files_removed: 0, safety_checkpoint: null }]);
  await same.click("Keep Variant A");
  assert.equal(same.banner(), "Kept Variant A: your files already have all that it changed.");
});

test("files that changed since are named, and replaced only after another click", async () => {
  const message = "These files changed in your project since the bake-off started: `a.txt`. Nothing was changed.";
  const { did, banner, button, click } = await dialog([bakeOff("bake_1")], (time) =>
    time === 1
      ? [409, { error: "changed_since_bakeoff", message, files: ["a.txt"], anyway: "these versions" }]
      : [200, { applied: true, files_applied: 1, files_removed: 0, safety_checkpoint: "cp-1-9", safety_label: "Before keeping variant B" }]);
  await click("Keep Variant B");
  assert.ok(banner().includes(message));
  assert.equal(did.kept.length, 1);
  await click("Apply anyway");
  assert.deepEqual(did.kept[1], ["/api/bakeoff/bake_1/apply", { winner: "b", anyway: "these versions" }]);
  assert.match(banner(), /^Kept Variant B: 1 file written\./);
  assert.equal(button("Apply anyway"), undefined);
});

test("other refusals offer no such button, and files that came are said to be there", async () => {
  const running = await dialog([bakeOff("bake_1")], () => [409, { error: "turn_running", message: "Wait for the agent." }]);
  await running.click("Keep Variant A");
  assert.equal(running.banner(), "Variant A was not kept: Wait for the agent.");
  assert.equal(running.button("Apply anyway"), undefined);
  assert.equal(running.button("Keep Variant A").disabled, false);

  const noted = { error: "state_file_busy", message: "It is being changed.", applied: true, files_applied: 1, files_removed: 0, safety_checkpoint: "cp-1-9" };
  const written = await dialog([bakeOff("bake_1")], () => [500, noted]);
  await written.click("Keep Variant A");
  assert.match(written.banner(), /^Kept Variant A: 1 file written\..*rewind to: cp-1-9.*could not be noted.*It is being changed\./);
});

test("a bake-off says what is not in the copies", async () => {
  const note = "Not in the copy: 1 file over 8 MB.";
  const { all } = await dialog([bakeOff("bake_1", { note })]);
  assert.ok(all().some((node) => node.textContent === note));
});

test("a variant whose changes Git cannot tell says so", async () => {
  const bake = bakeOff("bake_1");
  Object.assign(bake.variant_a, { files_changed: [], changes_unknown: "index file corrupt" });
  const { all } = await dialog([bake]);
  const said = all().map((node) => node.textContent).join("\n");
  assert.match(said, /Git cannot tell what changed/);
  assert.match(said, /index file corrupt/);
});

"use strict";
// The changed lines of a file, drawn by ui/diff-view.js for every place that shows them.
const assert = require("node:assert/strict");
const test = require("node:test");
const { openPage } = require("./whole_page.cjs");
const { Event } = require("./small_dom.cjs");
const { oddWords } = require("./writing.cjs");

const hunk = (header, ...lines) => ({ index: 0, header, lines, added: 0, removed: 0 });
const file = (...hunks) => ({ path: "src/limit.mjs", diff: "", truncated: false, hunks: hunks.map((one, index) => ({ ...one, index })) });
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();

function drawn(what, options = {}) {
  const page = openPage();
  page.load("diff-view.js");
  const view = page.page.RecodeDiff.draw(what, options);
  page.document.body.append(view);
  const rows = () => view.querySelectorAll(".diff-row");
  const press = async (name, where = view) => {
    const button = where.querySelectorAll("button").find((one) => words(one) === name);
    assert.ok(button, `there is no "${name}" in "${words(view)}"`);
    if (button.type === "submit") button.closest("form").dispatchEvent(new Event("submit", { cancelable: true, bubbles: true }));
    else button.click();
    await page.settle();
  };
  return { ...page, view, rows, press };
}

const seen = (row) => [row.className.replace("diff-row is-", ""), words(row.querySelector(".diff-number")), row.querySelector(".diff-text").textContent];

test("a line has its number in the file as it is now, and one that was removed has none", () => {
  const { rows } = drawn(file(hunk("@@ -3,3 +3,4 @@ fn main", " a", "-  b", "+  c", "+d", " e")));
  assert.deepEqual(rows().map(seen), [["ctx", "3", "a"], ["del", "", "  b"], ["add", "4", "  c"], ["add", "5", "d"], ["ctx", "6", "e"]]);
});

test("a group of lines says where it is, and in what", () => {
  const { view } = drawn(file(
    hunk("@@ -3,3 +3,4 @@ fn main() {", " a", "-b", "+c", "+d", " e"),
    hunk("@@ -20,2 +21,3 @@", " a", "+b", " c"),
    hunk("@@ -40,2 +42 @@", " a", "-b"),
  ));
  assert.deepEqual(view.querySelectorAll(".diff-head").map(words), ["Lines 4 to 5fn main() {", "Line 22", "After line 42"]);
  const gone = drawn(file(hunk("@@ -1,2 +0,0 @@", "-a", "-b")));
  assert.deepEqual(gone.view.querySelectorAll(".diff-head").map(words), ["The whole file"]);
});

test("the first line that changed is where the file is opened", () => {
  const { page } = drawn(file());
  const first = (...hunks) => page.RecodeDiff.firstLine(file(...hunks));
  assert.equal(first(hunk("@@ -3,3 +3,3 @@", " a", "-old", "+new", " c")), 4);
  assert.equal(first(hunk("@@ -4,1 +3,0 @@", "-gone")), 4);
  assert.equal(first(hunk("@@ -1,2 +0,0 @@", "-a", "-b")), 1);
  assert.equal(first(), 1);
});

test("a new file has no head above its lines: all of it is new", () => {
  const { view, rows } = drawn({ ...file(hunk("@@ -0,0 +1,2 @@", "+a", "+b")), untracked: true });
  assert.equal(view.querySelectorAll(".diff-head").length, 0);
  assert.equal(rows().length, 2);
});

test("in a line that changed, the words that differ are marked", () => {
  const marks = (...lines) => drawn(file(hunk("@@ -1,1 +1,1 @@", ...lines))).view.querySelectorAll("mark").map((one) => one.textContent);
  assert.deepEqual(marks("-  if (used > limit) {", "+  if (used >= limit) {"), ["="]);
  assert.deepEqual(marks("-const total = sum(items);", "+const totals = sum(items);"), ["total", "totals"]);
  assert.deepEqual(marks("-let a = 1;", "+return await fetchAll();"), [], "two lines with little in common are two lines");
  assert.deepEqual(marks("-one", "-two", "+one!", "+two!"), ["!", "!"], "the first with the first, the second with the second");
});

test("the colours of the code are cut where a mark begins and ends, and no letter is lost", () => {
  const { rows } = drawn(file(hunk("@@ -1,1 +1,1 @@", '-const name = "old name";', '+const name = "new name";')));
  const [before, after] = rows().map((row) => row.querySelector(".diff-text"));
  assert.equal(before.textContent, 'const name = "old name";');
  assert.equal(after.textContent, 'const name = "new name";');
  assert.equal(after.querySelector("mark").textContent, "new");
  assert.ok(after.querySelector("mark").querySelector(".tok-str"), "the mark keeps the colour of its text");
});

test("a long change is drawn in parts, and what is there stays", async () => {
  const { rows, press, view } = drawn(file(hunk("@@ -0,0 +1,2300 @@", ...Array.from({ length: 2300 }, (_, at) => `+line ${at + 1}`))));
  assert.equal(rows().length, 1000);
  const first = rows()[0];
  await press("Show 1,000 more lines");
  assert.equal(rows().length, 2000);
  await press("Show 300 more lines");
  assert.equal(rows().length, 2300);
  assert.equal(rows()[0], first);
  assert.equal(view.querySelectorAll(".diff-more").length, 0);
});

test("a change that is drawn again has as many lines as before", () => {
  const long = file(hunk("@@ -0,0 +1,2300 @@", ...Array.from({ length: 2300 }, (_, at) => `+line ${at + 1}`)));
  assert.equal(drawn(long, { atLeast: 2000 }).rows().length, 2000);
});

test("what was cut can be asked for, and is refused in words", async () => {
  const cut = { ...file(hunk("@@ -1,1 +1,1 @@", "+a")), truncated: true };
  let asked = 0;
  const { press, view } = drawn(cut, { whole: async () => { asked += 1; throw new Error("The file is gone."); } });
  assert.match(words(view), /This is only the beginning of what changed\./);
  await press("Show all of it");
  assert.equal(asked, 1);
  assert.match(words(view), /The file is gone\./);
  assert.match(words(drawn(cut).view), /There is more than can be shown here\. Open the file to see all of it\./);
});

test("Git's own signs are said in words", () => {
  const last = drawn(file(hunk("@@ -1,1 +1,1 @@", "-a", "\\ No newline at end of file", "+b", " c")));
  assert.deepEqual(last.rows().map(seen), [["del", "", "a"], ["add", "1", "b"], ["ctx", "2", "c"]]);
  assert.match(words(last.view), /No line break at the end of the file/);
  const says = (diff, more) => words(drawn({ ...file(), diff, ...more }).view);
  assert.equal(says("Binary files a/dot.png and b/dot.png differ\n"), "This is not text, so there are no lines to show.");
  assert.equal(says("old mode 100644\nnew mode 100755\n"), "The text is the same. Only its permissions have changed.");
  assert.equal(says("similarity index 100%\nrename from old.txt\nrename to new.txt\n"), "The text is the same. The file was called old.txt.");
  assert.equal(says("", { untracked: true }), "The file is empty.");
  assert.equal(says("It is too large to be read here."), "It is too large to be read here.");
});

test("a line of a file that was made by a program is cut, and says so", () => {
  const { rows } = drawn(file(hunk("@@ -0,0 +1,1 @@", `+${"x".repeat(9000)}`)));
  assert.match(rows()[0].querySelector(".diff-text").textContent, /^x{2000}$/);
  assert.match(words(rows()[0]), /and 7,000 more letters$/);
});

test("what can be done with a line stands at the line that is pointed at", async () => {
  const did = [];
  const { rows, press, view } = drawn(file(hunk("@@ -1,2 +1,2 @@", "-a", "+b", " c")), {
    lineTools: (line) => [["Quote", "", () => did.push(["quote", line.number, line.text])], ...(line.sort === "ctx" ? [] : [["Revert", "", () => did.push(["revert", line.hunk.index, line.at, line.number])]])],
  });
  assert.equal(view.querySelectorAll(".diff-tools").length, 0);
  const point = (row, how = "pointerover") => row.querySelector(".diff-text").dispatchEvent(new Event(how, { bubbles: true }));
  point(rows()[1]);
  await press("Revert");
  await press("Quote");
  assert.deepEqual(did, [["revert", 0, 1, 1], ["quote", 1, "b"]]);
  point(rows()[2], "focusin");
  assert.equal(view.querySelectorAll(".diff-tools").length, 1, "there is one group for all lines");
  assert.deepEqual(rows()[2].querySelectorAll(".diff-tools button").map(words), ["Quote"]);
});

test("a comment is written under its line, and stays in the field until it is saved", async () => {
  const saved = [];
  let refuse = true;
  const { rows, press, view, settle } = drawn(file(hunk("@@ -7,2 +7,2 @@", " a", "-b", "+c")), {
    onComment: async (comment) => {
      if (refuse) throw new Error("The dashboard did not answer.");
      saved.push({ ...comment });
    },
  });
  rows()[2].querySelector(".diff-number").click();
  const field = () => view.querySelector(".diff-write textarea");
  assert.equal(rows()[2].nextSibling, view.querySelector(".diff-write"));
  assert.equal(field().getAttribute("aria-label"), "Comment on line 8 of src/limit.mjs");
  field().value = "  keep the old name ";
  await press("Comment", view.querySelector(".diff-write"));
  assert.match(words(view.querySelector(".diff-write")), /The dashboard did not answer\./);
  assert.equal(field().value, "  keep the old name ");
  refuse = false;
  field().dispatchEvent(new Event("keydown", { key: "Enter", bubbles: true, cancelable: true }));
  await settle();
  assert.deepEqual(saved, [{ line: 8, code: "+c", text: "keep the old name" }]);
  assert.equal(field(), null);
});

test("a comment that was saved stands under its line at once, and the place that keeps it can take it away", async () => {
  const kept = [];
  let closed = 0;
  const { rows, press, view, document, settle } = drawn(file(hunk("@@ -7,2 +7,2 @@", " a", "-b", "+c")), {
    onComment: async ({ line, text }) => {
      kept.push(text);
      return { line, text, remove: async () => { kept.pop(); } };
    },
    onClose: () => { closed += 1; },
  });
  const [first] = rows();
  rows()[2].querySelector(".diff-number").click();
  view.querySelector("textarea").value = "keep the old name";
  await press("Comment", view.querySelector(".diff-write"));
  assert.match(words(rows()[2].nextSibling), /^keep the old name\s*Remove$/);
  assert.equal(rows()[0], first, "nothing else was drawn again");
  assert.equal(document.activeElement, rows()[2].querySelector(".diff-number"));
  await press("Remove");
  assert.deepEqual([kept, view.querySelectorAll(".diff-comment").length, closed], [[], 0, 1]);
});

test("a comment can also be begun with the button at the line, which stands there without other tools too", async () => {
  const { rows, press, view } = drawn(file(hunk("@@ -1,1 +1,1 @@", "+a")), { onComment: async () => {}, lineTools: () => [["Quote", "", () => {}]] });
  rows()[0].querySelector(".diff-text").dispatchEvent(new Event("pointerover", { bubbles: true }));
  assert.deepEqual(rows()[0].querySelectorAll(".diff-tools button").map(words), ["Comment", "Quote"]);
  await press("Comment");
  assert.equal(rows()[0].nextSibling, view.querySelector(".diff-write"));
});

test("Escape closes the field of a comment and nothing around it", () => {
  const { rows, view, document } = drawn(file(hunk("@@ -1,1 +1,1 @@", "+a")), { onComment: async () => {} });
  let around = 0;
  document.body.addEventListener("keydown", () => { around += 1; });
  rows()[0].querySelector(".diff-number").click();
  view.querySelector("textarea").dispatchEvent(new Event("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  assert.equal(view.querySelector(".diff-write"), null);
  assert.equal(around, 0);
});

test("a place without comments has numbers that nothing happens at", () => {
  const { rows } = drawn(file(hunk("@@ -1,1 +1,1 @@", "+a")));
  assert.equal(rows()[0].querySelectorAll("button").length, 0);
});

test("comments stand under their lines, and one whose line is gone stands at the end", async () => {
  const removed = [];
  const { view, rows, press } = drawn(file(hunk("@@ -1,2 +1,2 @@", "+a", " b")), {
    comments: [
      { line: 1, text: "Why?", remove: () => removed.push("Why?") },
      { line: 90, text: "And this?", by: "Ada" },
    ],
    onComment: async () => {},
  });
  assert.match(words(rows()[0].nextSibling), /^Why\?\s*Remove$/);
  assert.match(words(view.lastChild), /^Ada on line 90: And this\?$/);
  await press("Remove");
  assert.deepEqual(removed, ["Why?"]);
});

/** The two halves of each row, where a file stands beside what it was. */
const pairs = (view) => view.querySelectorAll(".diff-pair").map((pair) => pair.children.map((half) => {
  const text = half.querySelector(".diff-text");
  return text ? `${words(half.querySelector(".diff-number"))}${words(half.querySelector(".diff-sign"))} ${text.textContent}` : words(half);
}));

test("side by side, each line stands beside what it was, with the number that it has there", () => {
  const { view } = drawn(file(hunk("@@ -3,4 +5,4 @@ fn main", " a", "-b", "-c", "+B", " d", "+e")), { isBeside: true });
  assert.deepEqual(pairs(view), [["3 a", "5 a"], ["4− b", "6+ B"], ["5− c", ""], ["6 d", "7 d"], ["", "8+ e"]]);
  assert.deepEqual(view.querySelectorAll(".diff-head").map(words), ["Lines 6 to 8fn main"]);
  assert.equal(view.querySelectorAll(".diff-row").length, 0);
});

test("side by side, the words that differ are marked on both sides", () => {
  const { view } = drawn(file(hunk("@@ -1,1 +1,1 @@", "-return Math.ceil(x);", "+return Math.floor(x);")), { isBeside: true });
  assert.deepEqual(view.querySelectorAll(".diff-pair mark").map((one) => one.textContent), ["ceil", "floor"]);
});

test("side by side, the sides can have names", () => {
  const { view } = drawn(file(hunk("@@ -1,1 +1,1 @@", "-a", "+b")), { isBeside: true, sides: ["Branch 2", "Branch 7"] });
  assert.deepEqual(view.querySelector(".diff-sides").children.map(words), ["Branch 2", "Branch 7"]);
  const { view: plain } = drawn(file(hunk("@@ -1,1 +1,1 @@", "-a", "+b")), { isBeside: true });
  assert.equal(plain.querySelector(".diff-sides"), null);
});

test("side by side, a new file has nothing beside it, and Git's own words stand on the side that they are about", () => {
  const NO_END = "\\ No newline at end of file";
  const says = "No line break at the end of the file";
  const { view } = drawn({ ...file(hunk("@@ -0,0 +1,1 @@", "+a", NO_END)), untracked: true }, { isBeside: true });
  assert.deepEqual(pairs(view), [["", "1+ a"], ["", says]]);
  const { view: other } = drawn(file(hunk("@@ -1,1 +1,1 @@", "-a", NO_END, "+b", NO_END)), { isBeside: true });
  assert.deepEqual(pairs(other), [["1− a", "1+ b"], [says, says]]);
  const { view: same } = drawn(file(hunk("@@ -1,2 +1,1 @@", "-a", " b", NO_END)), { isBeside: true });
  assert.deepEqual(pairs(same), [["1− a", ""], ["2 b", "1 b"], [says, says]]);
});

test("side by side, what is copied comes from the side where the selection began", () => {
  const { view } = drawn(file(hunk("@@ -1,1 +1,1 @@", "-a", "+b")), { isBeside: true });
  const [before, now] = view.querySelector(".diff-pair").children;
  now.querySelector(".diff-text").dispatchEvent(new Event("pointerdown", { bubbles: true }));
  assert.equal(view.dataset.side, "now");
  before.querySelector(".diff-text").dispatchEvent(new Event("pointerdown", { bubbles: true }));
  assert.equal(view.dataset.side, "before");
});

test("side by side, a long change is drawn in parts too", async () => {
  const lines = Array.from({ length: 1200 }, (_, at) => ` line ${at}`);
  const { view, press } = drawn(file(hunk("@@ -1,1200 +1,1200 @@", ...lines)), { isBeside: true });
  assert.equal(pairs(view).length, 1000);
  await press("Show 200 more lines");
  assert.equal(pairs(view).length, 1200);
  assert.deepEqual(pairs(view).at(-1), ["1200 line 1199", "1200 line 1199"]);
});

test("all of it is written like the rest of the page", async () => {
  const { view, rows, press } = drawn({ ...file(hunk("@@ -1,2 +1,2 @@ fn a()", "-a", "+b")), truncated: true }, {
    onComment: async () => {}, whole: async () => {}, comments: [{ line: 1, text: "Why?", remove() {} }],
    lineTools: () => [["Quote", "", () => {}]], hunkTools: () => [["Revert", "", () => {}]],
  });
  rows()[0].querySelector(".diff-number").click();
  await press("Show all of it");
  assert.deepEqual(oddWords(view), []);
});

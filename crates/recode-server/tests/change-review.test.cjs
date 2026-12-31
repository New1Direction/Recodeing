"use strict";
const { test } = require("node:test");
const assert = require("node:assert/strict");
const review = require("../ui/change-review.js");
const { dashboardScript } = require("./page_script.cjs");

// A tiny stand-in for the DOM: enough for renderProposedChanges, with no innerHTML at all, so
// anything rendered can only have gone in as text.
function fakeDocument() {
  const make = (tag) => ({
    tag,
    className: "",
    textContent: "",
    children: [],
    attrs: {},
    append(...nodes) {
      this.children.push(...nodes);
    },
    setAttribute(name, value) {
      this.attrs[name] = String(value);
    },
  });
  return {
    createElement: make,
    createTextNode: (text) => ({ tag: "#text", textContent: String(text), children: [] }),
  };
}
function texts(node, out = []) {
  if (node.textContent) out.push(node.textContent);
  for (const child of node.children) texts(child, out);
  return out;
}

// The detail an approval request carries, as recode-agent's approval.rs builds it.
function detailFor(tool, input) {
  const call = JSON.stringify({ call_id: "c1", tool, input }, null, 2);
  return `It would write:\n- \`a.txt\`\n\nWhy you are being asked:\n- outside the project\n\n\nExact proposed tool call:\n\`\`\`json\n${call}\n\`\`\``;
}

test("files are grouped so code comes before tests, docs, settings and generated files", () => {
  const g = (p) => review.fileGroup(p).id;
  assert.equal(g("src/auth/login.rs"), "code");
  assert.equal(g("crates/x/tests/login.rs"), "tests");
  assert.equal(g("web/login.test.ts"), "tests");
  assert.equal(g("pkg/login_test.go"), "tests");
  assert.equal(g("test_login.py"), "tests");
  assert.equal(g("README.md"), "docs");
  assert.equal(g("docs/guide.html"), "docs");
  assert.equal(g("LICENSE"), "docs");
  assert.equal(g("Cargo.toml"), "config");
  assert.equal(g(".github/workflows/ci.yml"), "config");
  assert.equal(g("Cargo.lock"), "generated");
  assert.equal(g("app/__pycache__/x.cpython-312.pyc"), "generated");
  assert.equal(g("dist/app.min.js"), "generated");
});

test("pictures, tables and papers are not called code", () => {
  for (const path of ["photos/cover.png", "budget.csv", "Letters/offer.PDF", "plan.xlsx", "talk.key", "film.mov", "song.mp3"]) {
    assert.equal(review.fileGroup(path).label, "Other files", path);
  }
  assert.equal(review.fileGroup("ui/logo.svg").id, "other");
  assert.equal(review.fileGroup("Makefile.am").id, "code", "what is not known is looked at first");
  const order = review.orderChangedFiles([{ path: "a.png", added: 0, removed: 0 }, { path: "Cargo.toml", added: 1, removed: 0 }, { path: "Cargo.lock", added: 9, removed: 0 }, { path: "b.rs", added: 1, removed: 0 }]);
  assert.deepEqual(order.map((file) => file.path), ["b.rs", "Cargo.toml", "a.png", "Cargo.lock"]);
});

test("changed files are ordered by group, then by size, then by path", () => {
  const files = [
    { path: "Cargo.lock", added: 900, removed: 10 },
    { path: "README.md", added: 3, removed: 0 },
    { path: "tests/login.rs", added: 40, removed: 0 },
    { path: "src/small.rs", added: 1, removed: 1 },
    { path: "src/login.rs", added: 30, removed: 4 },
    { path: "Cargo.toml", added: 1, removed: 0 },
  ];
  assert.deepEqual(
    review.orderChangedFiles(files).map((f) => f.path),
    ["src/login.rs", "src/small.rs", "tests/login.rs", "README.md", "Cargo.toml", "Cargo.lock"],
  );
  // The input is not reordered in place.
  assert.equal(files[0].path, "Cargo.lock");
  assert.deepEqual(review.orderChangedFiles(null), []);
});

test("a unified diff is reordered by file without losing a line", () => {
  const section = (path, plus) =>
    `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n-old\n${"+new\n".repeat(plus)}`;
  const diff = section("Cargo.lock", 5) + section("tests/a.rs", 1) + section("src/a.rs", 2);
  const ordered = review.orderUnifiedDiff(diff);
  const order = [...ordered.matchAll(/^diff --git a\/(\S+)/gm)].map((m) => m[1]);
  assert.deepEqual(order, ["src/a.rs", "tests/a.rs", "Cargo.lock"]);
  assert.deepEqual(ordered.split("\n").sort(), diff.split("\n").sort());
  assert.equal(review.orderUnifiedDiff("not a diff"), "not a diff");
});

test("the exact call is read back from an approval request's detail", () => {
  const call = review.parseProposedCall(detailFor("write_file", { path: "a.txt", content: "hi\n" }));
  assert.deepEqual(call, { tool: "write_file", input: { path: "a.txt", content: "hi\n" } });
  assert.equal(review.parseProposedCall("Run this command?\n```sh\nls\n```"), null);
  assert.equal(review.parseProposedCall("Exact proposed tool call:\n```json\n{not json\n```"), null);
  assert.equal(review.parseProposedCall(undefined), null);
});

test("a patch call becomes per-file removed and added lines", () => {
  const changes = review.proposedChanges({
    tool: "patch",
    input: {
      edits: [
        { path: "src/a.rs", old_text: "fn a() {}\n", new_text: "fn a() {\n    b();\n}\n" },
        { path: "src/new.rs", op: "create", content: "pub fn b() {}\n" },
        { path: "old.rs", op: "delete" },
        {
          path: "src/c.rs",
          replacements: [
            { old_text: "x", new_text: "y" },
            { old_text: "p", new_text: "q" },
          ],
        },
      ],
    },
  });
  assert.equal(changes.truncated, false);
  const byPath = Object.fromEntries(changes.files.map((f) => [f.path, f]));
  assert.deepEqual(byPath["src/a.rs"].hunks, [
    { removed: ["fn a() {}"], added: ["fn a() {", "    b();", "}"] },
  ]);
  assert.equal(byPath["src/new.rs"].kind, "create");
  assert.deepEqual(byPath["src/new.rs"].hunks[0].added, ["pub fn b() {}"]);
  assert.equal(byPath["old.rs"].kind, "delete");
  assert.equal(byPath["src/c.rs"].hunks.length, 2);
});

test("whole-file writes, Edit-style calls, deletes and moves are understood", () => {
  const write = review.proposedChanges({ tool: "write_file", input: { path: "a.txt", content: "1\n2\n" } });
  assert.equal(write.files[0].kind, "write");
  assert.deepEqual(write.files[0].hunks[0].added, ["1", "2"]);

  const edit = review.proposedChanges({
    tool: "Edit",
    input: { file_path: "/p/a.py", old_string: "a = 1", new_string: "a = 2" },
  });
  assert.deepEqual(edit.files[0], {
    path: "/p/a.py",
    kind: "edit",
    hunks: [{ removed: ["a = 1"], added: ["a = 2"] }],
  });

  const multi = review.proposedChanges({
    tool: "MultiEdit",
    input: { file_path: "b.py", edits: [{ old_string: "x", new_string: "y" }] },
  });
  assert.equal(multi.files[0].path, "b.py");

  assert.equal(review.proposedChanges({ tool: "delete_file", input: { path: "z" } }).files[0].kind, "delete");
  const move = review.proposedChanges({ tool: "move_file", input: { from: "a", to: "b" } });
  assert.deepEqual([move.files[0].kind, move.files[0].to], ["move", "b"]);

  assert.deepEqual(review.proposedChanges({ tool: "execute_command", input: { command: "ls" } }).files, []);
  assert.deepEqual(review.proposedChanges(null).files, []);
});

test("long previews are cut and say so", () => {
  const many = review.proposedChanges({
    tool: "patch",
    input: { edits: Array.from({ length: 25 }, (_, i) => ({ path: `f${i}.rs`, content: "x" })) },
  });
  assert.equal(many.files.length, 20);
  assert.equal(many.truncated, true);

  const long = review.proposedChanges({
    tool: "write_file",
    input: { path: "big.txt", content: "line\n".repeat(1000) },
  });
  assert.equal(long.files[0].hunks[0].added.length, 300);
  assert.equal(long.truncated, true);
});

test("the preview renders file names and code as text, never as markup", () => {
  const evil = "<img src=x onerror=alert(1)>";
  const changes = review.proposedChanges({
    tool: "patch",
    input: { edits: [{ path: `${evil}.rs`, old_text: evil, new_text: "safe" }] },
  });
  const node = review.renderProposedChanges(fakeDocument(), changes);
  const shown = texts(node);
  assert.ok(shown.includes(`${evil}.rs`));
  assert.ok(shown.includes(`-${evil}`));
  assert.ok(shown.includes("+safe"));
  assert.equal(review.renderProposedChanges(fakeDocument(), { files: [] }), null);
});

test("approval text keeps commands exact and drops only the fence and backtick marks", () => {
  const detail = [
    "````sh",
    "echo '```'",
    "rm -rf **build** [x](http://e.invalid)",
    "````",
    "in `/tmp/p`",
    "",
    "Why you are being asked:",
    "- it deletes files (`rm -rf`)",
  ].join("\n");
  const node = review.renderReviewDetail(fakeDocument(), detail);
  const code = node.children.find((c) => c.className === "review-code");
  assert.equal(code.attrs["data-lang"], "sh");
  // The shorter fence inside the command does not close the box, and nothing is restyled.
  assert.equal(code.children[0].textContent, "echo '```'\nrm -rf **build** [x](http://e.invalid)");
  const shown = texts(node);
  assert.ok(shown.includes("/tmp/p"));
  assert.ok(shown.includes("rm -rf"));
  assert.ok(shown.includes("- it deletes files ("));
  // An unclosed fence stays as plain text instead of swallowing the rest.
  const open = review.renderReviewDetail(fakeDocument(), "```sh\nls");
  assert.deepEqual(texts(open), ["```sh", "ls"]);
});

test("an edit shows unchanged lines as context, not as removed and added", () => {
  assert.deepEqual(review.diffLines(["a", "b", "c"], ["a", "x", "c", "d"]), [
    { op: " ", text: "a" },
    { op: "-", text: "b" },
    { op: "+", text: "x" },
    { op: " ", text: "c" },
    { op: "+", text: "d" },
  ]);
  assert.deepEqual(review.diffLines([], ["new"]), [{ op: "+", text: "new" }]);
  const changes = review.proposedChanges({
    tool: "patch",
    input: { edits: [{ path: "s.py", old_text: "def f():\n    return 1\n", new_text: "def f():\n    check()\n    return 1\n" }] },
  });
  const shown = texts(review.renderProposedChanges(fakeDocument(), changes));
  assert.ok(shown.includes("edit +1 −0"));
  assert.ok(shown.includes(" def f():"));
  assert.ok(shown.includes("+    check()"));
});

test("a permission request may offer once and no, and lasting answers about the sandbox between them", () => {
  const NETWORK = "Allow the network in this folder";
  const program = (name) => `Always allow ${name} outside the sandbox`;
  for (const [between, network, name] of [
    [[], false, null],
    [[program("gh")], false, "gh"],
    [[program("cargo-nextest")], false, "cargo-nextest"],
    [[NETWORK], true, null],
    [[NETWORK, program("npm")], true, "npm"],
  ]) {
    const options = ["Allow once", ...between, "Deny"];
    assert.deepEqual(review.permissionAnswers(options), { network, program: name }, JSON.stringify(options));
  }
});

test("any other set of permission answers is refused", () => {
  for (const options of [
    null,
    [],
    ["Allow once"],
    ["Deny", "Allow once"],
    ["Allow once", "Allow write_file for the rest of the take", "Deny"],
    ["Allow once", "Always allow gh pr outside the sandbox", "Deny"],
    ["Allow once", "Always allow ../gh outside the sandbox", "Deny"],
    ["Allow once", "Always allow <b>gh</b> outside the sandbox", "Deny"],
    ["Allow once", "Always allow gh outside the sandbox", "Always allow npm outside the sandbox", "Deny"],
    ["Allow once", "Allow the network in this folder", "Allow the network in this folder", "Deny"],
    ["Allow once", "Always allow gh outside the sandbox", "Allow the network in this folder", "Deny"],
    ["Allow once", "Allow the network in this folder", "Allow write_file for the rest of the take", "Deny"],
    ["Allow once", 7, "Deny"],
  ]) {
    assert.equal(review.permissionAnswers(options), null, JSON.stringify(options));
  }
});

test("the dashboard checks a permission request's answers with the same rule", () => {
  const dashboard = dashboardScript();
  assert.match(dashboard, /RecodeChangeReview\?\.permissionAnswers\?\.\(q\.options\)/);
  // Without the helper the page still accepts the plain pair, and nothing else.
  assert.match(dashboard, /\?\? \(q\.options\.length === 2 && q\.options\[0\] === "Allow once" && q\.options\[1\] === "Deny"\)/);
});

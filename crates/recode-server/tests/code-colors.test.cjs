"use strict";
// The colours of code in the editor and in a diff: told apart by how the text looks, and never at the cost of a letter.
const assert = require("node:assert/strict");
const test = require("node:test");
const { openPage } = require("./whole_page.cjs");

const { page } = openPage();
/** The coloured pieces of `text`, as [colour, piece]. */
const colored = (text, path) => {
  const parts = [...page.codeParts(text, path)].map((part) => [...part]);
  assert.equal(parts.map(([, piece]) => piece).join(""), text, "no letter is lost");
  return parts.filter(([color]) => color).map(([color, piece]) => [color.replace("tok-", ""), piece]);
};

test("words, texts, numbers and calls have their colours", () => {
  assert.deepEqual(colored('const n = total("a // b", 12); // sum', "a.mjs"), [
    ["kw", "const"], ["fn", "total"], ["str", '"a // b"'], ["num", "12"], ["com", "// sum"],
  ]);
  assert.deepEqual(colored("def total(x):  # sum\n    return 'a'", "a.py"), [
    ["kw", "def"], ["fn", "total"], ["com", "# sum"], ["kw", "return"], ["str", "'a'"],
  ]);
});

test("a sign is a comment only in a language that has it", () => {
  assert.deepEqual(colored("a { color: #fff; }", "a.css"), []);
  assert.deepEqual(colored("#[derive(Debug)] // why", "a.rs"), [["fn", "derive"], ["com", "// why"]]);
  assert.deepEqual(colored("this.#limit = 3;", "a.ts"), [["kw", "this"], ["num", "3"]]);
  assert.deepEqual(colored("name = \"x\" # why", "Cargo.toml"), [["str", '"x"'], ["com", "# why"]]);
});

test("a lifetime of Rust does not begin a text", () => {
  assert.deepEqual(colored("fn name<'a>(x: &'a str) -> char { 'x' }", "a.rs"), [["kw", "fn"], ["str", "'x'"]]);
});

test("a type in angle brackets is not a tag, except where there are tags", () => {
  assert.deepEqual(colored("let all: Vec<String>;", "a.rs"), [["kw", "let"]]);
  assert.deepEqual(colored("let all: Array<string>;", "a.ts"), [["kw", "let"]]);
  assert.deepEqual(colored('<p class="big">for all of us</p>', "a.html"), [["tag", '<p class="big">'], ["tag", "</p>"]]);
});

test("an apostrophe in one line does not colour the next ones", () => {
  assert.deepEqual(colored("<p>don't</p>\nconst a = 'b';", "a.jsx").at(-1), ["str", "'b'"]);
});

test("prose has no colours", () => {
  for (const name of ["README.md", "notes.txt"]) assert.deepEqual(colored("# It's a class for `all` of us, isn't it (3)?", name), []);
});

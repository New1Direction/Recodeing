"use strict";

// An answer that is being written: the page draws it again and again while the reader reads it. What was there stays
// the same elements, so a line that the reader marked stays marked, and only what is new costs anything.
const test = require("node:test");
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { dashboardScript } = require("./page_script.cjs");
const { markup, smallDocument } = require("./small_dom.cjs");

const script = dashboardScript();
const DRAWING = [
  "safe", "displayText", "asWritten", "keepWritten", "inlineCopy", "appendAddressText", "parseInlineFileRef",
  "appendInlineMarkdown", "renderMarkdown", "writeReply", "flushStreamingNow",
];

function named(name) {
  const from = script.search(new RegExp(`^(?:async )?function ${name}\\(`, "m"));
  assert.notEqual(from, -1, `the page has no ${name}`);
  return script.slice(from, script.indexOf("\n}\n", from) + 3);
}

/** The part of the page that draws over what is there, from its first line to the end of its file. */
const growing = script.slice(script.indexOf("/* A reply that grows."), script.length);

/** A reply's row in a page that runs the page's own drawing. */
function openReply() {
  const document = smallDocument();
  const copied = [];
  const nothing = () => {};
  const page = vm.createContext({
    document, URL, writtenText: new WeakMap(), openEditorFile: nothing, switchView: nothing, showMagicToast: nothing,
    navigator: { clipboard: { writeText: async (text) => { copied.push(text); } } }, setTimeout: nothing,
    window: { cancelAnimationFrame: nothing }, timelineFollowing: false, scrollIfFollowing: nothing,
    chatActivity: { thoughtHeadline: () => "" }, streaming: null,
  });
  const constants = script.match(/^const \w+_CHAR_RE = .*$/gm).join("\n");
  vm.runInContext(`${constants}\n${DRAWING.map(named).join("\n")}\n${growing}`, page);
  const row = document.createElement("article");
  const body = document.createElement("div");
  body.className = "entry-body";
  row.append(body);
  return { body, copied, document, page, row, write: (text) => page.writeReply(row, text) };
}

/** The same element, not one that looks like it. Says so without printing the whole page. */
const isStill = (now, was, what) => assert.ok(now === was, `${what} was made again`);

/** What a page shows that draws `text` once, from nothing. */
function drawnOnce(text) {
  const { body, page } = openReply();
  body.append(page.renderMarkdown(text));
  return markup(body);
}

const ADDRESS = "0x52908400098527886E0F7030069857D2E4169EE7";
const REPLY = [
  "# What I found", "", `The key sits in \`src/limit.mjs:12\` and goes to ${ADDRESS} now.`, "It is **never *read* twice**.", "",
  "1. Open it", "2. Run `make`", "", "- one", "- two with [a link](https://example.com/a_b)", "* three", "Text right after a list",
  "", "```js", "const a = 1;", "", "const b = 2;", "```", "", "Between `two` blocks", "```", "no language", "", "```", "## Next", "",
  "   ", "Last words with 日本語 and *an open mark", "", "```sh", "echo not closed yet", "",
].join("\n");

test("however it arrives, a reply looks as if it had been drawn once", () => {
  for (const step of [1, 2, 7, 40]) {
    const { body, write } = openReply();
    for (let end = 1; end <= REPLY.length; end += step) {
      write(REPLY.slice(0, end));
      assert.equal(markup(body), drawnOnce(REPLY.slice(0, end)), `after ${end} characters, ${step} at a time`);
    }
  }
});

test("the long name of a code block's language grows to its end", () => {
  const { body, write } = openReply();
  const text = "```the-language-of-the-configuration\nkey = 1\n```";
  for (let end = 1; end <= text.length; end += 1) {
    write(text.slice(0, end));
    assert.equal(markup(body), drawnOnce(text.slice(0, end)), `after ${end} characters`);
  }
});

test("a heading whose words are still to come does not stop the page", () => {
  for (const text of ["# ", "Text\n### ", "Text\n## \nmore"]) {
    const { body, page } = openReply();
    const source = `renderMarkdown(${JSON.stringify(text)})`;
    body.append(vm.runInContext(source, page, { timeout: 2_000 }));
    assert.equal(body.textContent, text.replaceAll("\n", ""));
  }
});

test("what the reader marked is still there when the reply has grown", () => {
  const { body, write } = openReply();
  write("First paragraph.\n\n```sh\nmake all\n");
  const [paragraph, block] = body.childNodes;
  const line = paragraph.firstChild;
  const code = block.querySelector("code").firstChild;
  for (const more of ["make te", "make test\n```\n\nThe last", "make test\n```\n\nThe last words."]) {
    write(`First paragraph.\n\n\`\`\`sh\nmake all\n${more}`);
  }
  isStill(body.childNodes[0], paragraph, "a finished paragraph");
  isStill(paragraph.firstChild, line, "the text of a finished paragraph");
  isStill(body.childNodes[1], block, "a code block that grew");
  isStill(block.querySelector("code").firstChild, code, "the text of a code block that grew");
  assert.equal(code.data, "make all\nmake test");
});

test("a text that grows gets only its new characters", () => {
  const { body, write } = openReply();
  write("Some words th");
  const text = body.childNodes[0].firstChild;
  const changes = [];
  const replaceData = text.replaceData;
  text.replaceData = (...change) => { changes.push(change); replaceData.apply(text, change); };
  write("Some words that go on");
  isStill(body.childNodes[0].firstChild, text, "a text that grew");
  assert.deepEqual(changes, [[13, 0, "at go on"]]);
});

test("a word more costs the same in a long reply as in a short one", () => {
  const madeForAWord = (paragraphs) => {
    const { document, write } = openReply();
    const long = Array.from({ length: paragraphs }, (_, n) => `Paragraph ${n} with \`code\` and **more**.`).join("\n\n");
    write(`${long}\n\nThe last`);
    write(`${long}\n\nThe last word`);
    const before = document.made;
    write(`${long}\n\nThe last word is`);
    return document.made - before;
  };
  assert.ok(madeForAWord(400) <= madeForAWord(2), `${madeForAWord(400)} against ${madeForAWord(2)} elements and texts`);
});

test("a finished reply that differs from what was streamed is shown as it ended", () => {
  const { body, write } = openReply();
  write("The key is abc.\n\n- one\n- two\n\nBye");
  const ended = "The key is [redacted].\n\n- one\n\nBye now";
  write(ended);
  assert.equal(markup(body), drawnOnce(ended));
  body.textContent = "written over by something else";
  write(ended);
  assert.equal(markup(body), drawnOnce(ended));
});

test("a long reply is still shortened once, however it came", () => {
  const long = Array.from({ length: 900 }, (_, n) => `Paragraph ${n} has forty characters in it.`).join("\n\n");
  const { body, write } = openReply();
  for (const end of [30_000, 31_990, 32_001, 34_000, long.length]) write(long.slice(0, end));
  assert.equal(markup(body), drawnOnce(long));
  assert.equal(body.textContent.split("[Display shortened").length, 2);
});

test("the buttons of a reply that grew copy what stands beside them", async () => {
  const { body, copied, write } = openReply();
  write(`Send to ${ADDRESS}`);
  write(`Send to ${ADDRESS} or \`ab\n\`\`\`\none`);
  write(`Send to ${ADDRESS} or \`abc\`\n\`\`\`\none\ntwo\n\`\`\``);
  await body.querySelector("input").click();
  body.querySelector(".md-inline-code").click();
  await body.querySelector(".md-code-block").querySelector("input").click();
  assert.deepEqual(copied, [ADDRESS, "abc", "one\ntwo"]);
});

test("a thought that is being written keeps its text too", () => {
  const { document, page } = openReply();
  const thinkingBody = document.createElement("div");
  thinkingBody.textContent = "First I look";
  const text = thinkingBody.firstChild;
  const thinkingEl = { dataset: { stepTarget: "" } };
  page.streaming = { thinkingEl, thinkingBody, thinkingText: "First I look at it", dirtyThinking: true };
  page.flushStreamingNow();
  assert.equal(thinkingBody.textContent, "First I look at it");
  isStill(thinkingBody.firstChild, text, "a thought that grew");
});

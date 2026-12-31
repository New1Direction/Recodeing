"use strict";

// The export of a conversation, from what the agent sends through the page's own drawing of it to the file.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { dashboardScript } = require("./page_script.cjs");

const script = dashboardScript();
const DRAWN_AT_MOST = 4;

/** The page's own functions that draw and export messages. */
const NAMES = [
  "safe", "displayText", "asWritten", "roleOf", "keepWritten", "showBrowserAnswer", "submitPromptText", "showConversation", "appendAddressText", "parseInlineFileRef", "appendInlineMarkdown", "renderMarkdown", "writeReply",
  "timeOf", "createEntryElement", "entry", "trimOldestEntry", "clearTimelineEntries", "updateLiveStreamingEntry", "flushStreamingNow",
  "resetStreaming", "textBlocks", "renderStoredOrLiveMessage", "messageOf", "collectTimelineMessages", "escapeDocHtml", "exportThread",
];

function named(name) {
  const from = script.search(new RegExp(`^(?:async )?function ${name}\\(`, "m"));
  assert.notEqual(from, -1, `the page has no ${name}`);
  return script.slice(from, script.indexOf("\n}\n", from) + 3);
}

/** As much of an element as a message needs. */
class Element {
  constructor(tag) {
    Object.assign(this, { tag, children: [], parent: null, dataset: {}, listeners: {}, className: "", own: "" });
    const names = () => this.className.split(" ").filter(Boolean);
    this.classList = {
      contains: (name) => names().includes(name),
      add: (name) => { this.className = [...names(), name].join(" "); },
      remove: (name) => { this.className = names().filter((one) => one !== name).join(" "); },
    };
  }
  get textContent() { return this.own + this.children.map((child) => child.textContent).join(""); }
  set textContent(text) { this.own = String(text); this.children = []; }
  get isConnected() { return Boolean(this.parent); }
  get childElementCount() { return this.children.length; }
  append(...children) { for (const child of children) this.insertBefore(child, null); }
  insertBefore(child) {
    const added = child.tag === "fragment" ? child.children : [child];
    for (const one of added) one.parent = this;
    this.children = [...this.children, ...added];
  }
  replaceChildren(...children) { this.own = ""; this.children = []; this.append(...children); }
  remove() { if (this.parent) this.parent.children = this.parent.children.filter((child) => child !== this); this.parent = null; }
  setAttribute() {}
  addEventListener(name, run) { this.listeners[name] = run; }
  click() { return this.listeners.click?.(); }
  all() { return this.children.flatMap((child) => [child, ...child.all()]); }
  /** `.name` below this one, or `:scope > .name` right below it. */
  querySelectorAll(selector) {
    const isNear = selector.startsWith(":scope > ");
    const name = selector.replace(":scope > ", "").slice(1);
    return (isNear ? this.children : this.all()).filter((one) => one.classList.contains(name));
  }
  querySelector(selector) { return this.querySelectorAll(selector)[0] ?? null; }
}

function page() {
  const make = (tag) => new Element(tag);
  const files = [];
  const copied = [];
  const ui = { timeline: make("main"), prompt: {}, "empty-state": {}, project: { textContent: "my/app" }, model: { textContent: "m" } };
  const idle = { thinkingEl: null, thinkingText: "", dirtyThinking: false, textEl: null, textBody: null, textContent: "", dirtyText: false, rafId: 0 };
  const nothing = () => {};
  const document = {
    createElement: make, createDocumentFragment: () => make("fragment"), body: make("body"),
    createTextNode: (text) => Object.assign(make("text"), { own: text }),
  };
  const context = vm.createContext({
    ui, document, streaming: idle, catchingUp: false, entries: 0, trimmed: false, MAX_TIMELINE_ENTRIES: DRAWN_AT_MOST, EXCERPT_CHARS: 1200,
    writtenText: new WeakMap(), olderMessages: [], timelineFollowing: true, activeThreadTitle: "", currentView: "", openActivity: null, ralphState: {}, toolRowMap: new Map(), swarmChatCardMap: new Map(),
    startMissing: false, standaloneBrowserOs: false, sessionMode: "browser", providersState: null, pendingAttachments: [], active: false, firstSent: false,
    ended: false, finishing: false, recordPromptHistory: nothing, hideAtPalette: nothing, syncBangShellState: nothing, renderComposerAttachments: nothing,
    setStatus: nothing, loadChanges: nothing, maybeAppendPlanApproveBar: nothing, switchView: nothing,
    chatImages: { splitImageRefs: (text) => ({ text, images: [] }), thumbnail: () => ({ button: make("button"), img: make("img") }) },
    openImageViewer: nothing, showAttachmentImage: nothing,
    chatActivity: { isGroup: () => false }, chatMediaTracker: null,
    createEntryIconSvg: () => make("svg"), typingIndicatorEl: () => null, syncTypingIndicator: nothing, settleActivity: nothing,
    scrollIfFollowing: nothing, setActiveThreadTitle: nothing, hideUnpluggedMeter: nothing, controls: nothing, showMagicToast: nothing,
    window: { requestAnimationFrame: () => 1, cancelAnimationFrame: nothing },
    navigator: { clipboard: { writeText: async (text) => { copied.push(text); } } },
    Blob: class { constructor(parts) { files.push(parts.join("")); } },
    URL: { createObjectURL: () => "blob:x", revokeObjectURL: nothing }, setTimeout: () => 0,
  });
  vm.runInContext(`${script.match(/^const \w+_CHAR_RE = .*$/gm).join("\n")}\n${NAMES.map(named).join("\n")}`, context);
  const say = (type, text) => context.renderStoredOrLiveMessage({ type, message: { id: "m", content: [{ type: "text", text }] } });
  const exported = (format) => { context.exportThread(format); return files.at(-1); };
  return { context, copied, exported, ui, say };
}

const REPLY = "Two steps:\n\n1. Build it\n2. Run `make`\n\n```sh\nmake all\n./run\n```\n\n- **fast**\n- small";

test("an exported reply has its lines, lists and code as the agent wrote them", () => {
  const { exported, say } = page();
  say("user", "How do I\nstart it?");
  say("assistant", REPLY);
  const text = exported("md");
  assert.ok(text.includes("### You\n\nHow do I\nstart it?"), text);
  assert.ok(text.includes(`### Recode\n\n${REPLY}`), text);
});

test("a reply that came in pieces is exported as it ended", () => {
  const { context, exported, say } = page();
  say("user", "Go");
  for (const piece of ["Two steps:\n\n1. Bui", "ld it"]) context.updateLiveStreamingEntry("text", piece);
  assert.ok(exported("md").includes("Two steps:\n\n1. Bui"));
  context.updateLiveStreamingEntry("text", "\n2. Run");
  context.flushStreamingNow();
  assert.ok(exported("md").includes("1. Build it\n2. Run"));
  say("assistant", REPLY);
  const text = exported("md");
  assert.ok(text.includes(REPLY));
  assert.equal(text.split("### Recode").length, 2, "the reply is there twice");
});

test("a very long message is exported whole, though the page shows its start only", () => {
  const { exported, say, ui } = page();
  const long = `${"word ".repeat(10_000)}the end`;
  say("user", long);
  say("assistant", long);
  assert.ok(!ui.timeline.textContent.includes("the end"));
  assert.equal(exported("md").split(long).length, 3);
});

test("messages that the page no longer shows are exported all the same", () => {
  const { context, exported, say, ui } = page();
  for (let turn = 0; turn < DRAWN_AT_MOST; turn += 1) {
    say("user", `question ${turn}`);
    say("assistant", `answer ${turn}`);
  }
  assert.ok(!ui.timeline.textContent.includes("question 0"));
  const said = exported("md").match(/(?:question|answer) \d/g);
  assert.deepEqual(said, [0, 1, 2, 3].flatMap((turn) => [`question ${turn}`, `answer ${turn}`]));

  // They leave with their conversation.
  context.clearTimelineEntries();
  say("user", "another one");
  assert.ok(!exported("md").includes("question"));
});

test("a message with a picture names it in the export", () => {
  const { context, exported } = page();
  context.entry("user", "You", "task", "What is this?", "", { attachments: [{ name: "error.png" }] });
  context.entry("user", "You", "task", "", "", { attachments: [{ name: "page.png" }] });
  const text = exported("md");
  assert.ok(text.includes("### You\n\nWhat is this?\n[image: error.png]"), text);
  assert.ok(text.includes("### You\n\n[image: page.png]"), text);
});

/** What a room that is shared now gets of the page. */
function sharedWithARoom({ context, ui }) {
  vm.runInContext(script.match(/^globalThis\.recodeWrittenText = .*$/m)?.[0] ?? "", context);
  const room = fs.readFileSync(path.join(__dirname, "../ui/multiplayer.js"), "utf8");
  const from = room.indexOf("  function collectTimelineMessages() {");
  context.document.querySelectorAll = () => ui.timeline.querySelectorAll(".entry");
  const sent = vm.runInContext(`(${room.slice(from, room.indexOf("\n  }\n", from) + 4)})()`, context);
  return Array.from(sent, (one) => [one.role, one.text]);
}

test("a shared room gets what was written, without the labels of the buttons below it", () => {
  const shown = page();
  shown.say("user", "Hello");
  shown.say("assistant", REPLY);
  assert.deepEqual(sharedWithARoom(shown), [["user", "Hello"], ["assistant", REPLY]]);
});

test("a shared room gets the cards that other parts of the page add to the conversation", () => {
  const shown = page();
  shown.say("user", "Hello");
  const card = new Element("article");
  card.className = "entry assistant librarian-answer";
  card.textContent = "Librarian: three files";
  shown.ui.timeline.append(card);
  assert.deepEqual(sharedWithARoom(shown), [["user", "Hello"], ["assistant", "Librarian: three files"]]);
});

test("a room that is shared before the reply begins gets no labels in its place", async () => {
  const shown = page();
  const during = [];
  shown.context.standaloneBrowserOs = true;
  shown.context.window.RecodeWebGPU = {
    async runBrowserPrompt() {
      during.push(sharedWithARoom(shown));
      return { text: REPLY };
    },
  };
  await shown.context.submitPromptText("How?");
  assert.deepEqual(during, [[["user", "How?"]]]);
});

test("an exported page shows what was written and runs none of it", () => {
  const { exported, say } = page();
  say("assistant", "<script>alert(1)</script>");
  const text = exported("html");
  assert.ok(text.includes("&lt;script&gt;alert(1)&lt;/script&gt;"));
  assert.ok(!text.includes("<script>"));
});

test("Copy on a reply gives what the agent wrote", async () => {
  const { copied, say, ui } = page();
  say("assistant", REPLY);
  await ui.timeline.all().find((one) => one.title === "Copy response").click();
  assert.deepEqual(copied, [REPLY]);
});

const copyReply = (ui) => ui.timeline.all().find((one) => one.title === "Copy response").click();

test("in the browser version the reply is exported and copied, not the text that stands in for it", async () => {
  const { context, copied, exported, ui } = page();
  const during = [];
  const said = () => Array.from(context.collectTimelineMessages(), (one) => one.text);
  context.standaloneBrowserOs = true;
  context.window.RecodeWebGPU = {
    async runBrowserPrompt(_prompt, _wasm, onPiece) {
      during.push(said());
      onPiece("Two steps:\n\n1. Bui");
      during.push(said());
      return { text: REPLY };
    },
  };
  await context.submitPromptText("How?");
  assert.deepEqual(during, [["How?"], ["How?", "Two steps:\n\n1. Bui"]]);
  assert.deepEqual(said(), ["How?", REPLY]);
  assert.ok(exported("md").includes(`### Recode\n\n${REPLY}`));
  await copyReply(ui);
  assert.deepEqual(copied, [REPLY]);
});

test("joined emoji and the scripts that join or part letters stay as they were written", async () => {
  const { copied, exported, say, ui } = page();
  const written = "👩\u200D💻 می\u200Cخواهم क\u094D\u200Dष co\u00ADoperate \u200Fשלום";
  say("assistant", written);
  await copyReply(ui);
  assert.deepEqual(copied, [written]);
  for (const format of ["md", "html"]) assert.ok(exported(format).includes(written), format);
});

test("what can steer a terminal or turn text around is written out in a copy and an export", async () => {
  const { copied, exported, say, ui } = page();
  say("assistant", "one\r\ntwo\tthree \u001b[201~ \u001b]52;c;eA==\u0007 \u202Eabc \u2066d");
  await copyReply(ui);
  const written = "one\ntwo\tthree \\u{001b}[201~ \\u{001b}]52;c;eA==\\u{0007} \\u{202e}abc \\u{2066}d";
  assert.deepEqual(copied, [written]);
  for (const format of ["md", "html"]) assert.ok(exported(format).includes(written), format);
});

test("an export says when the page does not have the beginning of the conversation", () => {
  const { context, exported } = page();
  const told = "The beginning of this conversation is not in this file";
  const messages = [{ type: "user", message: { id: "m", content: [{ type: "text", text: "go on" }] } }];
  context.showConversation({ messages, start_missing: true });
  for (const format of ["md", "html"]) assert.ok(exported(format).includes(told), format);
  context.showConversation({ messages, start_missing: false });
  for (const format of ["md", "html"]) assert.ok(!exported(format).includes(told), format);
});

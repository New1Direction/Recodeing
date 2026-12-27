"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const visuals = require("../ui/chat-visuals.js");
const { dashboardScript } = require("./page_script.cjs");
// Adds the diagram reader to `visuals`, as its script tag does in the page.
require("../ui/chat-diagrams.js");

// ---- a small fake document ---------------------------------------------------------------------

/** Just enough of the DOM for chat-visuals.js: elements, text nodes, attributes, events, shadows. */
function fakeDocument() {
  const doc = {};
  const textNode = (text) => ({ nodeType: 3, text: String(text), get textContent() { return this.text; } });
  const element = (tag, ns = null) => {
    const node = {
      nodeType: 1,
      tagName: tag.toUpperCase(),
      localName: tag,
      namespaceURI: ns,
      ownerDocument: doc,
      attributes: new Map(),
      children: [],
      listeners: {},
      shadowRoot: null,
      dataset: {},
      hidden: false,
      append(...nodes) {
        for (const child of nodes) this.children.push(typeof child === "string" ? textNode(child) : child);
      },
      setAttribute(name, value) {
        this.attributes.set(name, String(value));
      },
      getAttribute(name) {
        return this.attributes.has(name) ? this.attributes.get(name) : null;
      },
      addEventListener(type, fn) {
        (this.listeners[type] ||= []).push(fn);
      },
      click() {
        for (const fn of this.listeners.click || []) fn({ type: "click" });
      },
      attachShadow() {
        this.shadowRoot = element("#shadow-root");
        return this.shadowRoot;
      },
      set textContent(value) {
        this.children = [textNode(value)];
      },
      get textContent() {
        return this.children.map((child) => child.textContent).join("");
      },
    };
    return node;
  };
  doc.createElement = (tag) => element(tag);
  doc.createElementNS = (ns, tag) => element(tag, ns);
  doc.createTextNode = textNode;
  return doc;
}

/** Every element under `node`, shadow roots included, in document order. */
function walk(node, out = []) {
  if (!node || node.nodeType !== 1) return out;
  out.push(node);
  if (node.shadowRoot) walk(node.shadowRoot, out);
  for (const child of node.children) walk(child, out);
  return out;
}

const find = (node, tag) => walk(node).filter((el) => el.localName === tag);
const svgOf = (box) => find(box, "svg")[0];

/** The page's own code block for `source`, as dashboard.js builds it: a Copy input and a pre. */
function codeBlock(doc, source) {
  const block = doc.createElement("div");
  const copy = doc.createElement("input");
  copy.type = "button";
  copy.value = "Copy";
  const pre = doc.createElement("pre");
  const code = doc.createElement("code");
  code.textContent = source;
  pre.append(code);
  block.append(copy, pre);
  return block;
}

function render(lang, source) {
  const doc = fakeDocument();
  const block = codeBlock(doc, source);
  return { box: visuals.wrap(block, lang, source), block };
}

/** The one-line reason a block was not drawn, or null when it was drawn. */
function errorLine(box) {
  const line = walk(box).find((el) => el.className === "cv-error");
  return line ? line.textContent : null;
}

/** Every attribute value in the tree, so tests can check none carries the model's text. */
const attributeValues = (node) => walk(node).flatMap((el) => [...el.attributes.values()]);

const HOSTILE = "<img src=x onerror=alert(1)>";

// ---- charts ------------------------------------------------------------------------------------

test("a bar chart draws a bar per value, a legend for two series and its axis", () => {
  const spec = {
    type: "bar",
    title: "Test time",
    units: "s",
    labels: ["Mon", "Tue", "Wed"],
    series: [
      { name: "Before", values: [12, 30, 8] },
      { name: "After", values: [6, 14, null] },
    ],
  };
  const { box, block } = render("chart", JSON.stringify(spec));
  assert.equal(errorLine(box), null);
  assert.equal(box.className, "chat-visual is-chart");
  const svg = svgOf(box);
  assert.equal(svg.namespaceURI, "http://www.w3.org/2000/svg");
  assert.equal(svg.getAttribute("role"), "img");
  const bars = find(svg, "path").filter((p) => p.getAttribute("d").endsWith("Z"));
  assert.equal(bars.length, 5, "one bar per non-null value");
  const texts = find(svg, "text").map((t) => t.textContent);
  for (const word of ["Test time", "Before", "After", "Mon", "Tue", "Wed", "s", "0", "30"]) {
    assert.ok(texts.includes(word), `the chart shows ${word}: ${texts.join("|")}`);
  }
  // Each bar names its value in a tooltip.
  const tips = find(svg, "title").map((t) => t.textContent);
  assert.ok(tips.includes("Tue · Before: 30 s"), tips.join("|"));
  // Series take the fixed colour slots in order.
  const groups = find(svg, "g").map((g) => g.getAttribute("class")).filter(Boolean);
  assert.deepEqual(groups, ["cv-c1", "cv-c2"]);
  // The source stays in the page, hidden behind Show source, with its Copy button.
  assert.equal(block.hidden, true);
  assert.ok(box.children.includes(block));
  const toggle = walk(box).find((el) => el.value === "Show source");
  assert.equal(toggle.type, "button");
  toggle.click();
  assert.equal(block.hidden, false);
  assert.equal(toggle.value, "Hide source");
  assert.equal(toggle.getAttribute("aria-expanded"), "true");
  toggle.click();
  assert.equal(block.hidden, true);
});

test("the picture sits in a shadow root, so the reply's text is still the block's source", () => {
  const source = JSON.stringify({ labels: ["a", "b"], values: [1, 2] });
  const { box } = render("chart", source);
  const figure = box.children[0];
  assert.equal(figure.className, "chat-visual-figure");
  assert.ok(figure.shadowRoot, "the figure has a shadow root");
  const link = figure.shadowRoot.children[0];
  assert.equal(link.localName, "link");
  assert.equal(link.getAttribute("href"), "/chat-visuals.css");
  assert.equal(box.textContent, source);
});

test("a line chart draws one line per series, with a dot per point", () => {
  const spec = {
    type: "line",
    labels: ["1", "2", "3", "4"],
    series: [
      { name: "p50", values: [1, 2, null, 4] },
      { name: "p99", values: [3, 5, 8, 13] },
    ],
  };
  const { box } = render("chart", JSON.stringify(spec));
  assert.equal(errorLine(box), null);
  const svg = svgOf(box);
  const lines = find(svg, "path").filter((p) => p.getAttribute("fill") === "none");
  assert.equal(lines.length, 2);
  // A null breaks the line in two.
  assert.equal((lines[0].getAttribute("d").match(/M/g) || []).length, 2);
  assert.equal(find(svg, "circle").length, 7);
});

test("pie and donut charts draw a slice per value and a legend with shares", () => {
  for (const type of ["pie", "donut"]) {
    const spec = { type, units: "files", labels: ["Rust", "JS", "C"], values: [6, 3, 1] };
    const { box } = render("chart", JSON.stringify(spec));
    assert.equal(errorLine(box), null, type);
    const svg = svgOf(box);
    assert.equal(find(svg, "path").length, 3, type);
    const legend = find(svg, "text").map((t) => t.textContent).join("|");
    assert.ok(legend.includes("Rust  6 files · 60%"), legend);
    if (type === "donut") assert.ok(legend.includes("10"), "the donut shows the total");
  }
  const whole = render("chart", JSON.stringify({ type: "pie", labels: ["All", "None"], values: [5, 0] }));
  assert.equal(errorLine(whole.box), null);
  assert.equal(find(svgOf(whole.box), "circle").length, 1, "one full slice is a circle");
});

test("a chart that cannot be drawn stays a code block with one plain line saying why", () => {
  const cases = [
    ["{not json", "Chart not drawn: it is not valid JSON"],
    [JSON.stringify({ type: "radar", labels: ["a"], values: [1] }), "type must be bar, line, pie or donut"],
    [JSON.stringify({ labels: ["a", "b"], values: [1] }), "series 1 has 1 values for 2 labels"],
    [JSON.stringify({ labels: ["a"], values: ["1"] }), "value 1 of series 1 is not a number"],
    [JSON.stringify({ type: "pie", labels: ["a"], series: [{ values: [1] }, { values: [2] }] }), "a pie chart shows one series"],
    [JSON.stringify({ type: "pie", labels: ["a", "b"], values: [-1, 2] }), "cannot show negative values"],
    [JSON.stringify([1, 2]), "a chart is a JSON object"],
  ];
  for (const [source, expected] of cases) {
    const { box, block } = render("chart", source);
    const line = errorLine(box);
    assert.ok(line && line.includes(expected), `${source} -> ${line}`);
    assert.ok(!line.includes("\n"));
    assert.equal(box.className, "chat-visual is-invalid");
    assert.equal(svgOf(box), undefined);
    assert.equal(block.hidden, false, "the code stays visible");
    assert.ok(box.children.includes(block));
    // The reason is outside the reply's text too, so Copy still gets only the code.
    assert.equal(box.textContent, source);
  }
});

test("charts have size limits, and the line names the limit", () => {
  const labels = Array.from({ length: 61 }, (_, i) => `d${i}`);
  const tooMany = render("chart", JSON.stringify({ type: "line", labels, values: labels.map(() => 1) }));
  assert.match(errorLine(tooMany.box), /61 labels; the most is 60/);
  const series = Array.from({ length: 9 }, () => ({ values: [1] }));
  assert.match(errorLine(render("chart", JSON.stringify({ labels: ["a"], series })).box), /9 series; the most is 8/);
  const longLabel = render("chart", JSON.stringify({ labels: ["x".repeat(121)], values: [1] }));
  assert.match(errorLine(longLabel.box), /longer than 120 characters/);
  const bars = Array.from({ length: 41 }, (_, i) => `b${i}`);
  const crowded = render("chart", JSON.stringify({ labels: bars, series: [1, 2, 3, 4].map(() => ({ values: bars.map(() => 1) })) }));
  assert.match(errorLine(crowded.box), /at most 160 bars/);
  const slices = render("chart", JSON.stringify({ type: "pie", labels: bars.slice(0, 9), values: bars.slice(0, 9).map(() => 1) }));
  assert.match(errorLine(slices.box), /at most 8 slices/);
  const huge = render("chart", `{"labels": ["a"], "values": [1], "pad": "${"x".repeat(20001)}"}`);
  assert.match(errorLine(huge.box), /longer than 20000 characters/);
});

test("markup in a chart's labels is drawn as text, never as markup or attributes", () => {
  const spec = { title: HOSTILE, units: "<b>", labels: [HOSTILE, "ok"], series: [{ name: HOSTILE, values: [1, 2] }, { name: "b", values: [2, 1] }] };
  const { box } = render("chart", JSON.stringify(spec));
  assert.equal(errorLine(box), null);
  const all = walk(box);
  assert.ok(!all.some((el) => /^(img|b|script|foreignobject|a)$/i.test(el.localName)), "no element came from the text");
  assert.ok(find(svgOf(box), "text").some((t) => t.textContent.includes(HOSTILE)));
  for (const value of attributeValues(box)) {
    assert.ok(!value.includes("onerror") && !value.includes("<"), `attribute holds model text: ${value}`);
  }
  for (const el of all) for (const name of el.attributes.keys()) assert.ok(!/^on/i.test(name), name);
});

// ---- diagrams ----------------------------------------------------------------------------------

test("a flowchart draws its boxes, links, arrowheads and link labels", () => {
  const source = [
    "graph TD",
    "  A[Read the issue] --> B{Can it be reproduced?}",
    "  B -->|yes| C(Write a failing test)",
    "  B -- no --> D[Ask for steps]",
    "  C --> E[Fix]; E --> F[Done]",
    "  A --> F",
    "  classDef hot fill:#f00",
    "  click A callback",
  ].join("\n");
  const { box } = render("mermaid", source);
  assert.equal(errorLine(box), null);
  assert.equal(box.className, "chat-visual is-diagram");
  const svg = svgOf(box);
  const texts = find(svg, "text").map((t) => t.textContent);
  for (const word of ["Read the issue", "Write a failing test", "Ask for steps", "yes", "no", "Done"]) {
    assert.ok(texts.includes(word), `${word}: ${texts.join("|")}`);
  }
  assert.ok(texts.some((t) => t.startsWith("Can it be")), "the choice's label is wrapped");
  assert.equal(find(svg, "rect").filter((r) => r.getAttribute("class") === "cv-node").length, 5);
  assert.equal(find(svg, "polygon").filter((p) => p.getAttribute("class") === "cv-node").length, 1);
  const links = find(svg, "path");
  assert.equal(links.length, 6);
  assert.equal(find(svg, "polygon").filter((p) => p.getAttribute("class") !== "cv-node").length, 6);
  for (const link of links) assert.match(link.getAttribute("d"), /^M[-\d. ]+(C[-\d. ]+)+$/);
});

test("a diagram in LR, with a cycle, chains, line styles and no header, still draws", () => {
  const lr = render("diagram", "flowchart LR\n  a --> b --> c\n  c -.-> a\n  b === d\n  d --- e");
  assert.equal(errorLine(lr.box), null);
  const svg = svgOf(lr.box);
  const links = find(svg, "path");
  assert.equal(links.length, 5);
  assert.ok(links.some((l) => l.getAttribute("stroke-dasharray")), "the dotted link is dashed");
  assert.ok(links.some((l) => l.getAttribute("stroke-width") === "2.5"), "the thick link is thick");
  assert.equal(find(svg, "polygon").length, 3, "only arrows get heads");
  const bare = render("diagram", "start --> stop\nstop --> stop");
  assert.equal(errorLine(bare.box), null, "no header means top to bottom");
  const quoted = render("diagram", 'graph TD\n  A["Two<br>lines"]:::hot --> B(("f(x)"))');
  assert.equal(errorLine(quoted.box), null);
  const texts = find(svgOf(quoted.box), "text").map((t) => t.textContent);
  assert.ok(texts.includes("Two") && texts.includes("lines") && texts.includes("f(x)"), texts.join("|"));
});

test("a diagram that cannot be read says which line, and other Mermaid kinds say what is drawn", () => {
  assert.match(errorLine(render("mermaid", "sequenceDiagram\n  A->>B: hi").box), /only flowcharts/);
  assert.match(errorLine(render("diagram", "graph TD\n  A --> B\n  A & B --> C").box), /line 3: cannot read "& B --> C"/);
  assert.match(errorLine(render("diagram", "graph TD\n  A[open --> B").box), /line 2: "\[" is not closed/);
  assert.match(errorLine(render("diagram", "graph XY\n A --> B").box), /direction must be TD, LR, BT or RL/);
  assert.match(errorLine(render("diagram", "%% nothing here").box), /nothing to draw/);
});

test("diagrams have size limits on nodes, links and label length", () => {
  const nodes = Array.from({ length: 41 }, (_, i) => `n${i} --> n${i + 1}`).join("\n");
  assert.match(errorLine(render("diagram", nodes).box), /more than 40 nodes/);
  const links = Array.from({ length: 81 }, () => "a --> b").join("\n");
  assert.match(errorLine(render("diagram", links).box), /more than 80 links/);
  assert.match(errorLine(render("diagram", `A[${"y".repeat(121)}]`).box), /longer than 120 characters/);
  const forty = Array.from({ length: 39 }, (_, i) => `n${i} --> n${i + 1}`).join("\n");
  assert.equal(errorLine(render("diagram", forty).box), null, "40 nodes still draw");
});

test("markup in a diagram's labels is drawn as text", () => {
  const { box } = render("diagram", `graph LR\n  A["${HOSTILE}"] -->|<script>x</script>| B[<b>bold</b>]`);
  assert.equal(errorLine(box), null);
  const texts = find(svgOf(box), "text").map((t) => t.textContent).join("|");
  assert.ok(texts.includes("onerror=alert(1)>"), texts);
  assert.ok(texts.includes("<b>bold</b>"), texts);
  assert.ok(!walk(box).some((el) => /^(img|b|script)$/i.test(el.localName)));
  for (const value of attributeValues(box)) assert.ok(!value.includes("<"), value);
});

// ---- timelines ---------------------------------------------------------------------------------

test("a timeline draws a dot, a date and the words for each event", () => {
  const events = [
    { when: "2026-12-01", what: "Pressings shipped" },
    { when: "2026-12-04", what: "Checked with three agents ".repeat(4).trim() },
    { when: 2027, what: "Charts in the chat" },
  ];
  const { box } = render("timeline", JSON.stringify({ title: "Recodeing", events }));
  assert.equal(errorLine(box), null);
  assert.equal(box.className, "chat-visual is-timeline");
  const svg = svgOf(box);
  assert.equal(find(svg, "circle").length, 3);
  const texts = find(svg, "text").map((t) => t.textContent);
  for (const word of ["Recodeing", "2026-12-01", "Pressings shipped", "2027", "Charts in the chat"]) {
    assert.ok(texts.includes(word), `${word}: ${texts.join("|")}`);
  }
  assert.ok(texts.filter((t) => t.startsWith("Checked")).length >= 1);
  const bare = render("timeline", JSON.stringify([{ when: "now", what: "x" }]));
  assert.equal(errorLine(bare.box), null, "a bare list works too");
});

test("timelines check their events and their size", () => {
  assert.match(errorLine(render("timeline", "[]").box), /a timeline is a JSON list/);
  assert.match(errorLine(render("timeline", '[{"when": {}}]').box), /"when" of event 1 is not text/);
  assert.match(errorLine(render("timeline", '["just text"]').box), /event 1 is not an object/);
  const many = Array.from({ length: 41 }, (_, i) => ({ when: String(i), what: "x" }));
  assert.match(errorLine(render("timeline", JSON.stringify(many)).box), /41 events; the most is 40/);
  const wordy = [{ when: "now", what: "z".repeat(241) }];
  assert.match(errorLine(render("timeline", JSON.stringify(wordy)).box), /longer than 240 characters/);
});

test("markup in a timeline is drawn as text", () => {
  const { box } = render("timeline", JSON.stringify([{ when: HOSTILE, what: HOSTILE }]));
  assert.equal(errorLine(box), null);
  assert.ok(find(svgOf(box), "text").some((t) => t.textContent.includes("<img src=x")));
  assert.ok(!walk(box).some((el) => el.localName === "img"));
});

// ---- which blocks are drawn --------------------------------------------------------------------

test("only chart, diagram, mermaid and timeline blocks are drawn", () => {
  assert.equal(visuals.kindOf("chart"), "chart");
  assert.equal(visuals.kindOf("Mermaid"), "diagram");
  assert.equal(visuals.kindOf("timeline extra"), "timeline");
  assert.equal(visuals.kindOf("js"), null);
  assert.equal(visuals.kindOf("constructor"), null);
  assert.equal(visuals.kindOf(""), null);
  const doc = fakeDocument();
  assert.equal(visuals.wrap(codeBlock(doc, "x"), "sh", "x"), null);
});

test("the files never write HTML from text", () => {
  for (const file of ["chat-visuals.js", "chat-diagrams.js"]) {
    const source = fs.readFileSync(path.join(__dirname, "../ui", file), "utf8");
    for (const sink of ["innerHTML", "outerHTML", "insertAdjacentHTML", "document.write", "DOMParser", "eval("]) {
      assert.ok(!source.includes(sink), `${file} uses ${sink}`);
    }
  }
});

test("without chat-diagrams.js a diagram stays code and says so; charts still draw", () => {
  const file = require.resolve("../ui/chat-visuals.js");
  const cached = require.cache[file];
  delete require.cache[file];
  let alone;
  try {
    alone = require(file);
  } finally {
    require.cache[file] = cached;
  }
  assert.notEqual(alone, visuals);
  const doc = fakeDocument();
  const box = alone.wrap(codeBlock(doc, "graph TD\nA --> B"), "mermaid", "graph TD\nA --> B");
  assert.ok(box.className.includes("is-invalid"));
  assert.match(errorLine(box), /^Diagram not drawn: the diagram reader \(chat-diagrams\.js\) did not load\.$/);
  const chart = '{"labels": ["a"], "values": [1]}';
  assert.ok(alone.wrap(codeBlock(doc, chart), "chart", chart).className.includes("is-chart"));
  visuals.addDiagrams({
    parse: () => {
      throw new Error("replaced");
    },
    draw: () => null,
  });
  const again = visuals.wrap(codeBlock(doc, "graph TD\nA --> B"), "mermaid", "graph TD\nA --> B");
  assert.ok(again.className.includes("is-diagram"), "the first reader stays");
});

// ---- dashboard.js's hook -----------------------------------------------------------------------

/** dashboard.js's renderMarkdown, with chat-visuals.js loaded, against the fake document. */
function dashboardMarkdown() {
  const source = dashboardScript();
  const start = source.indexOf("function inlineCopy(");
  const end = source.indexOf("\nfunction ", source.indexOf("function renderMarkdown(") + 25);
  const doc = fakeDocument();
  doc.createDocumentFragment = () => doc.createElement("#fragment");
  globalThis.RecodeChatVisuals = visuals;
  const build = new Function(
    "document",
    "openEditorFile",
    "switchView",
    "showMagicToast",
    "displayText",
    `${source.slice(start, end)}; return renderMarkdown;`,
  );
  return build(doc, () => {}, () => {}, () => {}, (s) => s);
}

test("the reply draws a closed chart fence, and leaves a fence still being written as code", () => {
  const renderMarkdown = dashboardMarkdown();
  const spec = JSON.stringify({ labels: ["a", "b"], values: [1, 2] });
  const closed = renderMarkdown(`Here:\n\n\`\`\`chart\n${spec}\n\`\`\`\n\nDone.`);
  const drawn = closed.children.find((el) => el.className === "chat-visual is-chart");
  assert.ok(drawn, "the closed fence is drawn");
  assert.equal(closed.textContent, `Here:${spec}Done.`);
  const open = renderMarkdown(`Here:\n\n\`\`\`chart\n${spec.slice(0, 10)}`);
  assert.ok(!walk(open).some((el) => String(el.className).startsWith("chat-visual")), "an open fence stays code");
  const plain = renderMarkdown("```js\nlet a = 1;\n```");
  assert.equal(plain.children[0].children[1].localName, "pre");
  delete globalThis.RecodeChatVisuals;
});

// ---- published pages ---------------------------------------------------------------------------

const ID = "abcdefghijklmnopqrstuvwxy2";
const published = (overrides = {}) => ({
  name: "publish_pressing",
  data: {
    id: ID,
    version: 3,
    title: "Weekly report",
    url: { local: `http://127.0.0.1:4567/p/${ID}/v/3/`, tailnet: null },
    ...overrides,
  },
});

test("a published page shows as a card with a sandboxed preview and Open full size", () => {
  const doc = fakeDocument();
  let opened = null;
  const card = visuals.pressingCard(published(), "", {
    document: doc,
    pageHost: "127.0.0.1",
    openGallery: (info) => (opened = info),
  });
  assert.equal(card.localName, "article");
  assert.match(card.className, /\bentry\b/);
  assert.ok(card.textContent.includes("Weekly report"));
  assert.ok(card.textContent.includes("version 3"));
  const [frame] = find(card, "iframe");
  assert.equal(frame.getAttribute("sandbox"), "allow-scripts");
  assert.ok(!/allow-same-origin|allow-top-navigation|allow-popups|allow-forms/.test(frame.getAttribute("sandbox")));
  assert.equal(frame.getAttribute("src"), `http://127.0.0.1:4567/p/${ID}/v/3/`);
  assert.equal(frame.getAttribute("referrerpolicy"), "no-referrer");
  const sandboxAt = [...frame.attributes.keys()].indexOf("sandbox");
  assert.ok(sandboxAt < [...frame.attributes.keys()].indexOf("src"), "sandbox is set before src");
  const open = find(card, "button")[0];
  assert.equal(open.textContent, "Open full size");
  open.click();
  assert.equal(opened.id, ID);
});

test("a page's card shows no frame away from 127.0.0.1 or without a server, and says why", () => {
  const doc = fakeDocument();
  const remote = visuals.pressingCard(published(), "", { document: doc, pageHost: "my-mac.tailnet.ts.net" });
  assert.equal(find(remote, "iframe").length, 0);
  assert.match(remote.textContent, /only when the dashboard is open at 127\.0\.0\.1/);
  const offline = visuals.pressingCard(published({ url: { local: null, tailnet: null } }), "", { document: doc, pageHost: "127.0.0.1" });
  assert.equal(find(offline, "iframe").length, 0);
  assert.match(offline.textContent, /Pressings server was not running/);
});

test("only a well-formed Pressings result makes a card, and its address must be the page's own", () => {
  const doc = fakeDocument();
  const options = { document: doc, pageHost: "127.0.0.1" };
  assert.equal(visuals.pressingCard({ name: "read_file", data: published().data }, "", options), null);
  assert.equal(visuals.pressingCard(published({ id: "../../etc" }), "", options), null);
  assert.equal(visuals.pressingCard(published({ version: "3" }), "", options), null);
  assert.equal(visuals.pressingCard(null, "", options), null);
  for (const local of [
    "https://evil.example/p/x/v/3/",
    `http://127.0.0.1:4567/p/${ID}/v/4/`,
    `http://127.0.0.1:4567/p/${"b".repeat(26)}/v/3/`,
    `javascript:alert(1)//http://127.0.0.1:4567/p/${ID}/v/3/`,
    `http://127.0.0.1:99999/p/${ID}/v/3/`,
  ]) {
    const card = visuals.pressingCard(published({ url: { local } }), "", options);
    assert.equal(find(card, "iframe").length, 0, local);
  }
  const titled = visuals.pressingCard(published({ title: HOSTILE }), "", options);
  assert.ok(titled.textContent.includes(HOSTILE));
  assert.ok(!walk(titled).some((el) => el.localName === "img"));
  assert.ok(!attributeValues(titled).some((value) => value.includes("onerror")));
});

test("a saved chat opened again, whose result has no data, reads the page from the result text", () => {
  const text = `${JSON.stringify(published().data, null, 2)}\n\nThe Pressings server could not start (busy), so links will not open until \`recode press serve\` runs.`;
  const card = visuals.pressingCard({ name: "edit_pressing" }, text, { document: fakeDocument(), pageHost: "127.0.0.1" });
  assert.ok(card);
  assert.equal(find(card, "iframe")[0].getAttribute("src"), `http://127.0.0.1:4567/p/${ID}/v/3/`);
  assert.equal(visuals.pressingCard({ name: "publish_pressing" }, "not json", { document: fakeDocument() }), null);
});

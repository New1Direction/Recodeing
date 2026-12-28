"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { create, clampHeight, changeText, NEW_TEXT } = require("../ui/panels.js");

/** As much of an element as panels.js uses. */
function element(tag) {
  const heard = {};
  const node = {
    tag, children: [], style: {}, hidden: false, disabled: false, textContent: "", parent: null,
    append(...nodes) { for (const child of nodes) { child.parent = node; node.children.push(child); } },
    replaceChildren(...nodes) { node.children = []; node.append(...nodes); },
    remove() { node.parent.children = node.parent.children.filter((child) => child !== node); },
    setAttribute(name, value) { node[name] = value; },
    addEventListener(kind, work) { heard[kind] = work; },
    fire: (kind, event) => heard[kind]?.(event),
    classes: new Set(),
    classList: {
      contains: (name) => String(node.className || "").split(" ").includes(name),
      toggle: (name, on) => { if (on) node.classes.add(name); else node.classes.delete(name); },
    },
  };
  if (tag === "iframe") {
    const inner = { got: [], postMessage(message, to) { inner.got.push({ message, to }); } };
    const listeners = [];
    node.inner = inner;
    node.contentWindow = { frames: [inner], addEventListener: (_, work) => listeners.push(work) };
    node.say = (data, source = inner) => listeners.forEach((work) => work({ source, data }));
  }
  return node;
}

const all = (node, wanted) =>
  [node, ...node.children.flatMap((child) => all(child, () => true))].filter(wanted);
const byText = (node, text) => all(node, (one) => one.textContent === text)[0];
const frames = (node) => all(node, (one) => one.tag === "iframe");
const settle = () => new Promise((resolve) => setImmediate(resolve));

const panel = (more) => ({
  id: "p1", title: "Agents", version: 1, url: "/panel-frame/p1/1/", waiting: [], unknown: [], can_undo: false, ...more,
});

function home(answers) {
  const slot = element("section");
  const calls = [];
  const composed = [];
  const document = { createElement: element, documentElement: { dataset: {} }, hidden: false };
  let tick = null;
  const api = async (method, url, body) => {
    calls.push([method, url, body]);
    const answer = answers[url];
    if (answer instanceof Error) throw answer;
    return typeof answer === "function" ? answer(body) : answer;
  };
  const view = create(slot, {
    document, api, compose: (text) => composed.push(text), isOpen: () => true,
    setInterval: (work) => { tick = work; },
  });
  return { slot, calls, composed, document, view, tick: () => tick() };
}

test("a pinned panel is sent its own data and nobody else's", async () => {
  const at = home({
    "/api/panels": { panels: [panel(), panel({ id: "p2", title: "Costs", url: "/panel-frame/p2/1/" })], offers: [] },
    "/api/panels/data": { panels: { p1: { agents: [1] }, p2: { costs: {} } } },
  });
  await at.view.refresh();
  const [one, two] = frames(at.slot);
  assert.equal(one.src, "/panel-frame/p1/1/?theme=dark");
  assert.deepEqual(one.inner.got.at(-1).message, { type: "recode:panel:data", agents: [1] });
  assert.deepEqual(two.inner.got.at(-1).message, { type: "recode:panel:data", costs: {} });
});

test("a new version reloads that panel alone, and a frame is never moved", async () => {
  const list = { panels: [panel(), panel({ id: "p2", url: "/panel-frame/p2/1/" })], offers: [] };
  const at = home({ "/api/panels": () => list, "/api/panels/data": { panels: {} } });
  await at.view.refresh();
  const before = frames(at.slot);
  before.forEach((frame) => { frame.loads = 0; Object.defineProperty(frame, "src", { set() { frame.loads += 1; } }); });
  list.panels = [panel({ version: 2, url: "/panel-frame/p1/2/", can_undo: true }), list.panels[1]];
  await at.view.refresh();
  await at.view.refresh();
  assert.deepEqual(frames(at.slot), before);
  assert.deepEqual(before.map((frame) => frame.loads), [1, 0]);
});

test("only the panel's own frame is heard, and it can set nothing but its height within bounds", async () => {
  const at = home({ "/api/panels": { panels: [panel()], offers: [] }, "/api/panels/data": { panels: { p1: { agents: [] } } } });
  await at.view.refresh();
  const [frame] = frames(at.slot);
  frame.fire("load");
  const sent = frame.inner.got.length;
  frame.say({ type: "recode:panel:height", px: 400 }, { another: "window" });
  assert.equal(frame.style.height, undefined);
  frame.say({ type: "recode:panel:height", px: 99999 });
  assert.equal(frame.style.height, "900px");
  frame.say({ type: "recode:panel:height", px: "1px;position:fixed" });
  assert.equal(frame.style.height, "900px");
  frame.say({ type: "recode:panel:ready" });
  assert.equal(frame.inner.got.length, sent + 1);
  assert.equal(clampHeight(NaN), null);
});

test("adding a panel allows exactly what was shown", async () => {
  const offer = { id: "p1", title: "<b>Agents</b>", reads: [{ name: "agents", what: "your conversations" }], unknown: ["keys"] };
  const at = home({
    "/api/panels": { panels: [], offers: [offer] },
    "/api/panels/pin": { panels: [panel()], offers: [] },
    "/api/panels/data": { panels: {} },
  });
  await at.view.refresh();
  assert.ok(byText(at.slot, "<b>Agents</b>"), "a title is text");
  const words = all(at.slot, () => true).map((node) => node.textContent).join(" ");
  assert.match(words, /could read your conversations\..*asks for keys, which this version/s);
  byText(at.slot, "Add to Home").fire("click");
  await settle();
  assert.deepEqual(at.calls.find(([method]) => method === "POST"), ["POST", "/api/panels/pin", { id: "p1", allow: ["agents"] }]);
  assert.equal(frames(at.slot).length, 1);
  assert.equal(byText(at.slot, "Add to Home"), undefined);
});

test("a version that asks for more says so until the person allows it", async () => {
  const waiting = [{ name: "costs", what: "totals of cost" }];
  const at = home({
    "/api/panels": { panels: [panel({ waiting })], offers: [] },
    "/api/panels/pin": { panels: [panel()], offers: [] },
    "/api/panels/data": { panels: {} },
  });
  await at.view.refresh();
  assert.ok(byText(at.slot, "This panel also asks to read totals of cost."));
  byText(at.slot, "Allow").fire("click");
  await settle();
  assert.deepEqual(at.calls.find(([method]) => method === "POST")[2], { id: "p1", allow: ["costs"] });
  assert.equal(byText(at.slot, "Allow"), undefined);
});

test("undo names the version on the screen, and a refusal is shown", async () => {
  const at = home({
    "/api/panels": { panels: [panel({ version: 4, can_undo: true })], offers: [] },
    "/api/panels/undo": new Error("This panel changed since you looked. Nothing was undone."),
    "/api/panels/data": { panels: {} },
  });
  await at.view.refresh();
  byText(at.slot, "Undo last change").fire("click");
  await settle();
  assert.deepEqual(at.calls.at(-1), ["POST", "/api/panels/undo", { id: "p1", version: 4 }]);
  assert.ok(byText(at.slot, "This panel changed since you looked. Nothing was undone."));
});

test("data that could not be read is said and not passed off as new", async () => {
  const at = home({ "/api/panels": { panels: [panel()], offers: [] }, "/api/panels/data": new Error("The saved runs could not be read.") });
  await at.view.refresh();
  assert.ok(byText(at.slot, "The panels show older data. The saved runs could not be read."));
  at.document.hidden = true;
  const asked = at.calls.length;
  at.tick();
  assert.equal(at.calls.length, asked, "a hidden page asks for nothing");
});

test("asking for a panel or a change starts a message the person finishes", async () => {
  const at = home({ "/api/panels": { panels: [panel()], offers: [] }, "/api/panels/data": { panels: {} } });
  await at.view.refresh();
  byText(at.slot, "New panel…").fire("click");
  byText(at.slot, "Change…").fire("click");
  assert.deepEqual(at.composed, [NEW_TEXT, changeText(panel())]);
  assert.match(at.composed[1], /pressing p1, live version 1/);
});

test("drawing Home anew leaves the panels where they are, between its two halves", () => {
  const source = fs.readFileSync(path.join(__dirname, "../ui/project-tools.js"), "utf8");
  const view = element("view");
  const node = (className) => {
    const made = element("div");
    made.className = className;
    made.replaceWith = (next) => { view.children[view.children.indexOf(made)] = next; };
    return made;
  };
  const document = { getElementById: () => null, createElement: () => node(""), head: element("head") };
  const context = { document };
  vm.runInNewContext(source, context);
  const draw = () => {
    const shell = node("rebot-shell");
    const parts = ["rebot-composer-card", "rebot-starters", "rebot-flat-sec"].map(node);
    shell.append(...parts);
    // As a browser does: a node that goes elsewhere leaves where it was.
    const [composer, ...later] = parts;
    context.RecodeProjectTools.placeHome(view, shell, {});
    assert.equal(view.children[0], shell);
    assert.equal(shell.children[0], composer);
    assert.deepEqual(view.children[2].children, later);
    return view.children[1];
  };
  const slot = draw();
  assert.equal(slot.id, "home-panels");
  assert.equal(draw(), slot);
  assert.equal(view.children.length, 3);
  assert.equal(document.head.children.filter((child) => child.src === "/panels.js").length, 1);
});

"use strict";
// "Pull & Tour Branch" says where the work is when that is not, or not only, the branch on the card.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

const ui = (name) => fs.readFileSync(path.join(__dirname, "..", "ui", name), "utf8");
const ORB = { id: "orb_1", title: "t", driver: "local_orb", status: "COMPLETED", branch: "orb/1", spend_cap_usd: 5 };

/** As much of an element as the page uses. */
class Element {
  constructor(tag) {
    Object.assign(this, { tag, children: [], parent: null, listeners: {}, dataset: {}, style: {}, hidden: false, own: "" });
  }
  set textContent(text) { this.own = text; this.children = []; }
  get textContent() { return this.own + this.children.map((child) => child.textContent).join("\n"); }
  append(...children) { for (const child of children) { child.parent = this; this.children.push(child); } }
  replaceChildren(...children) { this.children = []; this.append(...children); }
  replaceWith(other) {
    other.parent = this.parent;
    this.parent.children = this.parent.children.map((child) => (child === this ? other : child));
  }
  remove() { this.parent.children = this.parent.children.filter((child) => child !== this); }
  addEventListener(name, listener) { this.listeners[name] = listener; }
  setAttribute() {}
  all() { return [this, ...this.children.flatMap((child) => child.all())]; }
  button(label) { return this.all().find((one) => one.tag === "button" && one.textContent === label); }
}

async function pulled(answer) {
  const body = new Element("body");
  const tours = [];
  const answers = { "/api/orbs": { orbs: [ORB], triggers: [], config: {} }, "/api/orbs/orb_1/sync": answer };
  const context = vm.createContext({
    document: {
      body, readyState: "complete", addEventListener() {},
      createElement: (tag) => new Element(tag), getElementById: () => null, querySelector: () => null,
    },
    sessionStorage: { getItem: () => "" },
    fetch: async (url) => ({ ok: true, json: async () => answers[url] ?? {} }),
    RecodeFileTour: { open: (range) => tours.push(range) },
    addEventListener() {}, setInterval() {}, setTimeout() {}, console,
  });
  for (const name of ["dollars.js", "orb-fleet.js"]) vm.runInContext(ui(name), context, { filename: name });
  await context.RecodeOrbFleet.open();
  const button = body.button("Pull & Tour Branch");
  await button.listeners.click();
  await new Promise((resolve) => setImmediate(resolve));
  return { body, tours };
}

test("work that is on the branch of the card is toured at once", async () => {
  const { tours } = await pulled({ branch: "orb/1", other_branches: [], tour_range: "HEAD..orb/1", message: "m" });
  assert.deepEqual(tours, ["HEAD..orb/1"]);
});

test("the person reads where the work is before the tour when it is elsewhere", async () => {
  const message = "Its commits are on the local branch `orb/1-2`.";
  for (const elsewhere of [{ branch: "orb/1-2", other_branches: [] }, { branch: "orb/1", other_branches: ["orb/1-2"] }]) {
    const { body, tours } = await pulled({ ...elsewhere, tour_range: "HEAD..x", message });
    assert.deepEqual(tours, []);
    const box = body.all().find((one) => one.textContent === message);
    assert.equal(box?.hidden, false);
    body.button("Tour Branch").listeners.click();
    assert.deepEqual(tours, ["HEAD..x"]);
  }
});

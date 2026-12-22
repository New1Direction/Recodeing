"use strict";
// The parts of the shared canvas page (ui/jam.js) that need no browser, and how it is loaded.

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");

const jam = require("../ui/jam.js");
const read = (name) => fs.readFileSync(path.join(__dirname, "..", "ui", name), "utf8");

test("a painter's name says who is a person", () => {
  assert.deepEqual(jam.readName("host"), { name: "Host", kind: "person" });
  assert.deepEqual(jam.readName("guest:Sam.ab12cd"), { name: "Sam", kind: "person" });
  assert.deepEqual(jam.readName("backdrop"), { name: "backdrop", kind: "agent" });
});

test("a mark goes in by its place and not by when it came", () => {
  assert.equal(jam.placeInLayer([], 5), 0);
  assert.equal(jam.placeInLayer([100, 200, 300], 250), 2);
  assert.equal(jam.placeInLayer([100, 200, 300], 400), 3);
  assert.equal(jam.placeInLayer([100, 200, 300], 50), 0);
});

test("a hand-drawn line starts and ends where the hand did", () => {
  assert.equal(jam.smoothPath([[10, 10]]), "M10 10l0.1 0", "a tap leaves a dot");
  assert.equal(jam.smoothPath([[0, 0], [10, 0], [20, 10]]), "M0 0Q10 0 15 5L20 10");
});

test("a long line is thinned to fit and keeps both ends", () => {
  const points = Array.from({ length: 5000 }, (_, i) => [i / 10, Math.sin(i / 50) * 40]);
  const kept = jam.thin(points, 0.5, 280);
  assert.ok(kept.length <= 280 && kept.length > 100, String(kept.length));
  assert.deepEqual(kept[0], points[0]);
  assert.deepEqual(kept[kept.length - 1], points[4999]);
  assert.deepEqual(jam.thin([[1, 1]], 1, 280), [[1, 1]]);
});

test("the page listens with EventSource and keeps the dashboard's token out of the address", () => {
  const src = read("jam.js");
  assert.ok(src.includes("new EventSource("));
  assert.equal(/getReader\(/.test(src), false, "WebKit hands a fetch stream over late");
  assert.ok(src.includes("/canvas/ticket"));
});

test("the canvas is loaded when its tab opens, and offline too", () => {
  assert.equal(read("index.html").includes("jam.js"), false, "not part of the first load");
  assert.ok(read("swarms.js").includes('script.src = "./jam.js"'));
  for (const file of ["./jam.js", "./jam.css"]) assert.ok(read("sw.js").includes(`"${file}"`));
});

test("what others send is never read as HTML", () => {
  assert.equal(/innerHTML|insertAdjacentHTML|outerHTML/.test(read("jam.js")), false);
});

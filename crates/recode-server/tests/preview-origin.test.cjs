"use strict";
// Where the dashboard loads a live preview from (ui/preview-origin.js), and that the two pages
// that make preview frames use it.

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const preview = require("../ui/preview-origin.js");

const read = (relative) => fs.readFileSync(path.join(__dirname, "..", relative), "utf8");

const LOCAL = { protocol: "http:", hostname: "127.0.0.1", port: "7842", origin: "http://127.0.0.1:7842" };
const REMOTE = { protocol: "https:", hostname: "box.tail.ts.net", port: "", origin: "https://box.tail.ts.net" };

test("a preview path loads from localhost on the dashboard's port", () => {
  const target = preview.frameTarget("/app-preview/", LOCAL);

  assert.equal(target.src, "http://localhost:7842/app-preview/");
  assert.equal(target.error, undefined);
});

test("the dev-server proxy and bake-off previews load from the preview origin too", () => {
  assert.equal(preview.frameTarget("/dev-proxy/3000/?t=1", LOCAL).src, "http://localhost:7842/dev-proxy/3000/?t=1");
  assert.equal(
    preview.frameTarget("/api/bakeoff/b1/preview/a/?t=2", LOCAL).src,
    "http://localhost:7842/api/bakeoff/b1/preview/a/?t=2",
  );
});

test("an address on the dashboard's own origin is moved to the preview origin", () => {
  const target = preview.frameTarget("http://127.0.0.1:7842/app-preview/index.html", LOCAL);

  assert.equal(target.src, "http://localhost:7842/app-preview/index.html");
});

test("a preview frame keeps its own origin, so its storage works, and gets no popups", () => {
  const { sandbox } = preview.frameTarget("/app-preview/", LOCAL);

  assert.deepEqual(sandbox.split(" ").sort(), ["allow-forms", "allow-modals", "allow-same-origin", "allow-scripts"]);
});

test("a page made in the dashboard (blob or data) gets no origin while a session token exists", () => {
  for (const url of ["blob:http://127.0.0.1:7842/3f1c", "data:text/html,<p>hi</p>"]) {
    const target = preview.frameTarget(url, LOCAL, { hasSession: true });

    assert.equal(target.src, url);
    assert.ok(!target.sandbox.includes("allow-same-origin"), target.sandbox);
    assert.ok(target.sandbox.includes("allow-scripts"));
  }
});

test("with no server and no token, a blob preview keeps the page's origin as before", () => {
  const target = preview.frameTarget("blob:https://demo.example/3f1c", REMOTE, { hasSession: false });

  assert.ok(target.sandbox.includes("allow-same-origin"));
});

test("a dashboard that is not at 127.0.0.1 gets a reason and no address", () => {
  const target = preview.frameTarget("/app-preview/", REMOTE, { hasSession: true });

  assert.equal(target.src, undefined);
  assert.match(target.error, /127\.0\.0\.1/);
});

test("anything that is not a preview path is refused", () => {
  for (const url of ["//evil.example/x", "https://evil.example/", "javascript:alert(1)", "", "app-preview/", "/api/shell/exec"]) {
    const target = preview.frameTarget(url, LOCAL, { hasSession: true });

    assert.equal(target.src, undefined, url);
    assert.ok(target.error, url);
  }
});

test("only a message from the preview frame's own window is accepted", () => {
  const frameWindow = {};
  const frame = { contentWindow: frameWindow };

  assert.equal(preview.isFromFrame({ source: frameWindow }, frame), true);
  assert.equal(preview.isFromFrame({ source: {} }, frame), false);
  assert.equal(preview.isFromFrame({ source: null }, frame), false);
  assert.equal(preview.isFromFrame({ source: frameWindow }, null), false);
});

test("the pages that make preview frames ask this file for the address and the sandbox", () => {
  for (const file of ["ui/app-creator.js", "ui/bakeoff.js"]) {
    const source = read(file);

    assert.match(source, /RecodePreviewOrigin\.frameTarget\(/, file);
    assert.doesNotMatch(source, /setAttribute\("sandbox", "[^"]*allow-same-origin/, file);
  }
  assert.match(read("ui/app-creator.js"), /RecodePreviewOrigin\.isFromFrame\(/);
});

test("the page loads this file before the scripts that use it", () => {
  const page = read("ui/index.html");
  const at = (name) => page.indexOf(`<script src="/${name}"`);

  assert.ok(at("preview-origin.js") > 0, "preview-origin.js is not loaded");
  assert.ok(at("preview-origin.js") < at("app-creator.js"));
  assert.ok(at("preview-origin.js") < at("bakeoff.js"));
});

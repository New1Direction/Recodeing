"use strict";
// What the composer says while it cannot send (ui/dashboard.js): a connection that dropped after
// it worked is not a missing link, and its last run's outcome is unknown, not failed.

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { dashboardScript } = require("./page_script.cjs");

const source = dashboardScript();

/** dashboard.js's offlineWords, on its own. */
function offlineWords() {
  const start = source.indexOf("function offlineWords(");
  assert.ok(start >= 0, "dashboard.js has offlineWords");
  const end = source.indexOf("\nfunction ", start + 1);
  return new Function(`${source.slice(start, end)}\nreturn offlineWords;`)();
}

test("a dropped connection is told apart from a link that never worked", () => {
  const words = offlineWords();
  const dropped = words(false, true);
  assert.match(dropped.placeholder, /^Not connected/);
  assert.match(dropped.bar, /The connection is lost\./);
  assert.match(dropped.bar, /not known/);
  assert.match(dropped.bar, /nothing is sent again by itself/);
  assert.doesNotMatch(`${dropped.placeholder} ${dropped.bar}`, /no session|link/);

  const never = words(false, false);
  assert.match(never.bar, /has no session/);
  assert.match(never.placeholder, /^Open the link/);

  const ended = words(true, true);
  assert.equal(ended.bar, "This session has ended.");
});

test("the page remembers a connection that worked, and uses the words for both messages", () => {
  assert.match(source, /let hadSessionConnection = false;/);
  const open = source.slice(source.indexOf('socket.addEventListener("open"'), source.indexOf('socket.addEventListener("message"'));
  assert.match(open, /hadSessionConnection = true;/);
  assert.equal(source.match(/offlineWords\(ended, hadSessionConnection\)/g)?.length, 2);
});

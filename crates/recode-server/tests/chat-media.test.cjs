"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const ChatMedia = require("../ui/chat-media.js");

test("normalizeMediaPath accepts project-relative images and videos and rejects unsafe paths", () => {
  assert.deepEqual(ChatMedia.normalizeMediaPath("./test-results/login/video.webm"), {
    path: "test-results/login/video.webm",
    kind: "video",
    ext: "webm",
    basename: "video.webm",
    isE2e: true,
  });
  assert.deepEqual(ChatMedia.normalizeMediaPath("shots/home.PNG"), {
    path: "shots/home.PNG",
    kind: "image",
    ext: "png",
    basename: "home.PNG",
    isE2e: false,
  });
  assert.equal(ChatMedia.normalizeMediaPath(".recode/captures/flow.mp4")?.isE2e, true);

  for (const bad of [
    "",
    "/etc/passwd.png",
    "../outside.webm",
    "a/../b.png",
    "https://example.com/a.png",
    "data:image/png;base64,AAAA",
    "@.recode/attachments/123-shot.png",
    "shots/a.png?token=1",
    "shots/a.png#frag",
    "shots\\win.png",
    "README.md",
    ".env",
  ]) {
    assert.equal(ChatMedia.normalizeMediaPath(bad), null, `expected null for ${bad}`);
  }
});

test("parseStandaloneMediaLine and extractInlineMedia parse Markdown images and video links", () => {
  const vid = ChatMedia.parseStandaloneMediaLine("![Login flow](test-results/auth/video.webm)");
  assert.equal(vid?.kind, "video");
  assert.equal(vid?.caption, "Login flow");
  assert.equal(vid?.path, "test-results/auth/video.webm");

  const linkVid = ChatMedia.parseStandaloneMediaLine("[Watch E2E replay](.recode/captures/run1.mp4)");
  assert.equal(linkVid?.kind, "video");
  assert.equal(linkVid?.caption, "Watch E2E replay");

  assert.equal(ChatMedia.parseStandaloneMediaLine("[Docs](docs/README.md)"), null);
  assert.equal(ChatMedia.parseStandaloneMediaLine("![Remote](https://example.com/x.png)"), null);

  const inline = ChatMedia.extractInlineMedia(
    "Fixed header spacing: ![Before](shots/before.png) and ![After](./shots/after.png) plus duplicate ![Dup](shots/before.png).",
  );
  assert.deepEqual(
    inline.map((x) => ({ path: x.path, caption: x.caption, kind: x.kind })),
    [
      { path: "shots/before.png", caption: "Before", kind: "image" },
      { path: "shots/after.png", caption: "After", kind: "image" },
    ],
  );
});

test("extractCommandMedia detects E2E commands and project media paths in output", () => {
  const res = ChatMedia.extractCommandMedia(
    "npx playwright test tests/login.spec.ts",
    "1 failed:\n  video: test-results/login-chromium/video.webm\n  screenshot: ./test-results/login-chromium/test-failed-1.png\n",
  );
  assert.equal(res.shouldScanRecent, true);
  assert.deepEqual(
    res.items.map((i) => i.path),
    [
      "test-results/login-chromium/video.webm",
      "test-results/login-chromium/test-failed-1.png",
    ],
  );

  const plain = ChatMedia.extractCommandMedia("cargo check", "Finished dev profile");
  assert.equal(plain.shouldScanRecent, false);
  assert.deepEqual(plain.items, []);
});

test("formatting helpers produce clean timestamps, sizes, and frame filenames", () => {
  assert.equal(ChatMedia.formatBytes(512), "512 B");
  assert.equal(ChatMedia.formatBytes(2048), "2.0 KB");
  assert.equal(ChatMedia.formatBytes(1.5 * 1024 * 1024), "1.5 MB");
  assert.equal(ChatMedia.formatTimestamp(0), "0:00.0");
  assert.equal(ChatMedia.formatTimestamp(64.23), "1:04.2");
  assert.equal(ChatMedia.frameFilename("test-results/login/video.webm", 4.2), "video-0m04s.png");
});

test("session tracker deduplicates tool and recent E2E media within a turn", async () => {
  const fakeDoc = {
    createElement(tag) {
      return {
        tagName: tag.toUpperCase(),
        className: "",
        dataset: {},
        children: [],
        textContent: "",
        append(...nodes) {
          this.children.push(...nodes);
        },
        replaceChildren(...nodes) {
          this.children = [...nodes];
        },
        setAttribute() {},
        addEventListener() {},
        classList: { toggle() {} },
        remove() {},
      };
    },
  };

  const recentCalls = [];
  const tracker = ChatMedia.createSessionTracker({
    resolveTicket: async (path) => ({ ok: true, url: `/api/media/stream/${"a".repeat(32)}`, path, bytes: 1024 }),
    fetchRecent: async (sinceMs) => {
      recentCalls.push(sinceMs);
      return [
        { path: "test-results/login/video.webm", url: `/api/media/stream/${"b".repeat(32)}`, bytes: 4096 },
        { path: "test-results/login/test-failed-1.png", url: `/api/media/stream/${"c".repeat(32)}`, bytes: 2048 },
      ];
    },
  });

  tracker.recordCall("call-1", "execute_command", { command: "npx playwright test" }, true);
  const cards = [];
  await tracker.handleToolResult(
    fakeDoc,
    "call-1",
    "execute_command",
    true,
    "Saved video: test-results/login/video.webm",
    (card) => cards.push(card),
  );
  assert.equal(recentCalls.length, 1);
  assert.equal(cards.length, 1);
  const grid = cards[0].children[1];
  assert.equal(grid.children.length, 2, "video from stdout + screenshot from recent scan deduplicated");

  // A second tool call referencing the same screenshot in the same turn is skipped.
  tracker.recordCall("call-2", "inspect_media", { path: "test-results/login/test-failed-1.png" }, true);
  await tracker.handleToolResult(fakeDoc, "call-2", "inspect_media", false, "Looked at screenshot", (card) =>
    cards.push(card),
  );
  assert.equal(cards.length, 1);

  // New turn resets deduplication.
  tracker.resetTurn();
  tracker.recordCall("call-3", "inspect_media", { path: "test-results/login/test-failed-1.png" }, false);
  await tracker.handleToolResult(fakeDoc, "call-3", "inspect_media", false, "Looked again", (card) =>
    cards.push(card),
  );
  assert.equal(cards.length, 2);
});

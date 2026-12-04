"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const images = require("../ui/chat-images.js");

test("a sent message shows its images instead of their paths", () => {
  const sent = "what is wrong here?\n\n@.recode/attachments/1796412237948-image.png (screenshot 1280x720)";
  assert.deepEqual(images.splitImageRefs(sent), {
    text: "what is wrong here?",
    images: [{ name: "1796412237948-image.png", width: 1280, height: 720 }],
  });
});

test("a message that was only images has no text left", () => {
  const sent =
    "Inspect @.recode/attachments/1-a.png (screenshot 10x20) and @.recode/attachments/2-b.jpg (screenshot ?x?)";
  assert.deepEqual(images.splitImageRefs(sent), {
    text: "",
    images: [
      { name: "1-a.png", width: 10, height: 20 },
      { name: "2-b.jpg", width: null, height: null },
    ],
  });
});

test("a path typed by hand is shown too; anything else stays text", () => {
  assert.deepEqual(images.splitImageRefs("look at @.recode/attachments/x.webp please"), {
    text: "look at please",
    images: [{ name: "x.webp", width: null, height: null }],
  });
  const plain = "see @src/main.rs and @.recode/attachments/../secret.png and @.recode/attachments/notes.txt";
  assert.deepEqual(images.splitImageRefs(plain), { text: plain, images: [] });
  assert.deepEqual(images.splitImageRefs(""), { text: "", images: [] });
  assert.deepEqual(images.splitImageRefs(null), { text: "", images: [] });
});

test("pasted images come from the clipboard's files, once each", () => {
  const png = { type: "image/png", name: "a.png" };
  const item = (kind, type, file) => ({ kind, type, getAsFile: () => file });
  const clipboard = {
    items: [item("string", "text/plain", null), item("file", "image/png", png), item("file", "application/pdf", { type: "application/pdf" })],
    files: [png],
  };
  assert.deepEqual(images.imageFiles(clipboard), [png]);
  const finder = { items: [], files: [{ type: "image/jpeg", name: "photo.jpg" }, { type: "text/plain", name: "x.txt" }] };
  assert.deepEqual(images.imageFiles(finder).map((file) => file.name), ["photo.jpg"]);
  assert.deepEqual(images.imageFiles(null), []);
  assert.deepEqual(images.imageFiles({ items: [item("string", "text/plain", null)], files: [] }), []);
});

test("an image is sized to fit and encoded small enough to upload", () => {
  assert.deepEqual(images.fitWithin(2560, 1600, 1280), { width: 1280, height: 800 });
  assert.deepEqual(images.fitWithin(400, 300, 1280), { width: 400, height: 300 });
  assert.deepEqual(images.fitWithin(0, 0, 1280), { width: 1, height: 1 });
  const tries = images.ENCODINGS;
  assert.equal(tries[0].mime, "image/png");
  assert.ok(tries.slice(1).every((t) => t.mime === "image/jpeg" && t.scale <= 1));
  assert.ok(tries.at(-1).scale < 1);
  assert.equal(images.dataUrlBytes("data:image/png;base64,QUJD"), 3);
  assert.equal(images.dataUrlBytes("data:image/png;base64,QUI="), 2);
  assert.ok(images.MAX_UPLOAD_BYTES < 2 * 1024 * 1024, "under the agent's 2 MB image limit");
});

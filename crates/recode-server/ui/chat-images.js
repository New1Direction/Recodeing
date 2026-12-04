/* Chat images: pasting them in, showing them in your messages, opening and copying them.
 *
 * A pasted image is uploaded into the project's .recode/attachments/ and the message carries
 * its path ("@.recode/attachments/<name> (screenshot WxH)"); the agent turns that path into an
 * image for the model. This file finds those paths in a message so the page can show the
 * pictures instead, picks the images out of a paste, and fits them under the upload limit.
 * The pure helpers are tested in tests/chat-images.test.cjs. */
(function (root, factory) {
  if (typeof module === "object" && module.exports) module.exports = factory();
  else root.RecodeChatImages = factory();
})(typeof self !== "undefined" ? self : this, function () {
  "use strict";

  /** Largest encoded image uploaded, in bytes: under the server's 2.5 MB request (base64 adds a
      third) and the agent's 2 MB limit for an image it passes to the model. */
  const MAX_UPLOAD_BYTES = Math.floor(1.75 * 1024 * 1024);
  /** Longest side of an uploaded image, in pixels. */
  const MAX_DIMENSION = 1280;
  /** Encodings tried in order until one fits: PNG keeps screenshots sharp, JPEG fits photos. */
  const ENCODINGS = [
    { mime: "image/png", quality: undefined, scale: 1 },
    { mime: "image/jpeg", quality: 0.9, scale: 1 },
    { mime: "image/jpeg", quality: 0.82, scale: 0.75 },
    { mime: "image/jpeg", quality: 0.75, scale: 0.5 },
  ];

  // An attachment path as the page writes it, with its optional size note. The name is the one
  // the server made: no leading dot, no slash, an image extension.
  const REF =
    /@\.recode\/attachments\/([A-Za-z0-9_-][A-Za-z0-9._-]*\.(?:png|jpe?g|webp|gif))(?![A-Za-z0-9._/-])(?: \(screenshot (\d+|\?)x(\d+|\?)\))?/gi;
  const GAP = "\uE000";
  const ONLY_IMAGES = /^\s*Inspect(?:\s+and)*\s*$/;

  const size = (value) => (value && value !== "?" ? Number(value) : null);

  /**
   * The text of a message without its image paths, and the images it named.
   * @param {string} message
   * @returns {{text: string, images: {name: string, width: number | null, height: number | null}[]}}
   */
  function splitImageRefs(message) {
    const raw = typeof message === "string" ? message : "";
    const found = [];
    const marked = raw.replace(REF, (_, name, width, height) => {
      found.push({ name, width: size(width), height: size(height) });
      return GAP;
    });
    if (found.length === 0) return { text: raw, images: [] };
    let text = marked.replace(new RegExp(`[ \\t]*${GAP}[ \\t]*`, "g"), " ").trim();
    if (ONLY_IMAGES.test(text)) text = "";
    return { text, images: found };
  }

  const isImage = (type) => typeof type === "string" && type.startsWith("image/");

  /**
   * The images in a paste or a drop: its files, or else its file items.
   * @param {DataTransfer | null} data
   * @returns {File[]}
   */
  function imageFiles(data) {
    if (!data) return [];
    const files = Array.from(data.files || []).filter((file) => isImage(file && file.type));
    if (files.length > 0) return files;
    return Array.from(data.items || [])
      .filter((item) => item && item.kind === "file" && isImage(item.type))
      .map((item) => item.getAsFile())
      .filter(Boolean);
  }

  /** `width` by `height` scaled down, never up, so the longer side is at most `max`. */
  function fitWithin(width, height, max) {
    const scale = Math.min(1, max / Math.max(width || 0, height || 0, 1));
    return {
      width: Math.max(1, Math.round((width || 0) * scale)),
      height: Math.max(1, Math.round((height || 0) * scale)),
    };
  }

  /** The decoded size of a base64 data URL, in bytes. */
  function dataUrlBytes(dataUrl) {
    const base64 = String(dataUrl).split(",")[1] || "";
    const padding = base64.endsWith("==") ? 2 : base64.endsWith("=") ? 1 : 0;
    return Math.floor((base64.length * 3) / 4) - padding;
  }

  // ---- the page ----------------------------------------------------------------------------

  function loadImage(src) {
    return new Promise((resolve, reject) => {
      const img = new Image();
      img.onload = () => resolve(img);
      img.onerror = () => reject(new Error("The image could not be read."));
      img.src = src;
    });
  }

  /**
   * Encodes `src` as the first of ENCODINGS that fits under MAX_UPLOAD_BYTES.
   * @returns {Promise<{dataUrl: string, mime: string, width: number, height: number}>}
   * @throws when no encoding fits or the image cannot be drawn
   */
  async function encodeForUpload(src) {
    const img = await loadImage(src);
    const base = fitWithin(img.naturalWidth || img.width, img.naturalHeight || img.height, MAX_DIMENSION);
    for (const encoding of ENCODINGS) {
      const { width, height } = fitWithin(base.width * encoding.scale, base.height * encoding.scale, MAX_DIMENSION);
      const canvas = document.createElement("canvas");
      canvas.width = width;
      canvas.height = height;
      const context = canvas.getContext("2d");
      if (!context) throw new Error("This browser cannot draw the image to resize it.");
      context.drawImage(img, 0, 0, width, height);
      const dataUrl = canvas.toDataURL(encoding.mime, encoding.quality);
      if (dataUrlBytes(dataUrl) <= MAX_UPLOAD_BYTES) {
        return { dataUrl, mime: encoding.mime, width, height };
      }
    }
    throw new Error("The image is still over 1.75 MB after shrinking it. Crop it and paste again.");
  }

  /** A PNG copy of `src`, which is what the clipboard takes everywhere. */
  async function pngBlob(src) {
    const img = await loadImage(src);
    const canvas = document.createElement("canvas");
    canvas.width = img.naturalWidth || img.width;
    canvas.height = img.naturalHeight || img.height;
    const context = canvas.getContext("2d");
    if (!context) throw new Error("This browser cannot draw the image to copy it.");
    context.drawImage(img, 0, 0);
    return new Promise((resolve, reject) => {
      canvas.toBlob((blob) => (blob ? resolve(blob) : reject(new Error("The image could not be copied."))), "image/png");
    });
  }

  /** Puts the image on the clipboard. Call it from the click itself: the blob is passed as a
      promise so Safari still counts the write as the reader's. */
  async function copyImage(src) {
    if (!navigator.clipboard || typeof ClipboardItem === "undefined") {
      throw new Error("This browser does not let the page copy images.");
    }
    await navigator.clipboard.write([new ClipboardItem({ "image/png": pngBlob(src) })]);
  }

  /** A thumbnail that opens the image when clicked. Its picture is set by the caller. */
  function thumbnail(doc, name, onOpen) {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "entry-att";
    button.setAttribute("aria-label", `Open image ${name}`);
    button.title = name;
    const img = doc.createElement("img");
    img.className = "entry-att-thumb";
    img.alt = name;
    img.decoding = "async";
    button.append(img);
    button.addEventListener("click", () => {
      if (img.currentSrc || img.src) onOpen(img.currentSrc || img.src, name);
    });
    return { button, img };
  }

  /** The full-size viewer: the image, its name, Copy image and Close. Esc or a click outside
      the image closes it. */
  function openViewer(doc, src, name, onCopy) {
    const dialog = doc.createElement("dialog");
    dialog.className = "image-viewer";
    dialog.setAttribute("aria-label", name);
    const figure = doc.createElement("figure");
    const img = doc.createElement("img");
    img.src = src;
    img.alt = name;
    const caption = doc.createElement("figcaption");
    const label = doc.createElement("span");
    label.className = "image-viewer-name";
    label.textContent = name;
    const copy = doc.createElement("button");
    copy.type = "button";
    copy.className = "button secondary tiny";
    copy.textContent = "Copy image";
    copy.addEventListener("click", () => onCopy(src, name));
    const close = doc.createElement("button");
    close.type = "button";
    close.className = "button quiet tiny";
    close.textContent = "Close";
    close.addEventListener("click", () => dialog.close());
    caption.append(label, copy, close);
    figure.append(img, caption);
    dialog.append(figure);
    dialog.addEventListener("click", (event) => {
      if (event.target === dialog) dialog.close();
    });
    dialog.addEventListener("close", () => dialog.remove());
    doc.body.append(dialog);
    dialog.showModal();
    copy.focus();
    return dialog;
  }

  return {
    MAX_UPLOAD_BYTES,
    ENCODINGS,
    splitImageRefs,
    imageFiles,
    fitWithin,
    dataUrlBytes,
    encodeForUpload,
    copyImage,
    thumbnail,
    openViewer,
  };
});

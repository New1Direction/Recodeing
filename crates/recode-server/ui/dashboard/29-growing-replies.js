/* A reply that grows. While an answer is written, the page draws it again up to once a frame. What has not changed
   keeps its elements, so a line that the reader marked stays marked, and a word more costs the same in a long answer
   as in a short one. Tested in tests/growing-reply.test.cjs. */

/** The part of each reply that no later word can change: its text, how many elements it became, and how many there were in all. */
const settledReplies = new WeakMap();

/** How much of `text` no later word can change: all up to the last empty line outside a code block. */
function settledLength(text) {
  let end = 0;
  let at = 0;
  let isCode = false;
  for (const line of text.split("\n").slice(0, -1)) {
    at += line.length + 1;
    if (/^\s*```/.test(line)) isCode = !isCode;
    else if (!isCode && !line.trim()) end = at;
  }
  return end;
}

/** Makes the text node `node` say `now`. Only what follows the beginning that both have is written. */
function writeOver(node, now) {
  const was = node.data;
  let same = 0;
  while (same < was.length && was[same] === now[same]) same += 1;
  if (same < Math.max(was.length, now.length)) node.replaceData(same, was.length - same, now.slice(same));
}

/** Elements that hold nothing but text and other elements: one that has more to say now is filled up, not replaced. */
const GROWING = new Set(["P", "UL", "OL", "LI", "H1", "H2", "H3", "STRONG", "EM"]);

/** The `code` of a code block, or null for anything else. */
const codeOf = (node) => (node.className === "md-code-block" ? node.querySelector("code") : null);
const languageOf = (code) => code.parentNode.dataset.lang;

/** Makes the children of `parent` from number `first` on the same as those of `fresh`. */
function drawOver(parent, first, fresh) {
  let old = parent.childNodes[first] ?? null;
  for (const now of [...fresh.childNodes]) {
    if (!old) {
      parent.append(now);
      continue;
    }
    const next = old.nextSibling;
    if (old.nodeName !== now.nodeName) old.replaceWith(now);
    else if (now.nodeName === "#text") writeOver(old, now.data);
    else if (GROWING.has(now.nodeName)) drawOver(old, 0, now);
    else if (codeOf(old) && codeOf(now) && languageOf(codeOf(old)) === languageOf(codeOf(now))) drawOver(codeOf(old), 0, codeOf(now));
    // A Copy button looks the same whatever it copies.
    else if (now.nodeName === "INPUT" || !old.isEqualNode(now)) old.replaceWith(now);
    old = next;
  }
  while (old) {
    const next = old.nextSibling;
    old.remove();
    old = next;
  }
}

/** Draws `rawText` over what `body` shows of it. False when there is no such element. */
globalThis.recodeGrowReply = (body, rawText) => {
  if (!body?.childNodes) return false;
  const text = displayText(rawText);
  let was = settledReplies.get(body);
  if (!was || !text.startsWith(was.text) || body.childNodes.length !== was.all) was = { text: "", count: 0 };
  const rest = text.slice(was.text.length);
  const settled = rest.slice(0, settledLength(rest));
  // The text is shortened already, so its pieces are drawn whole.
  const fresh = renderMarkdown(settled, Infinity);
  const count = was.count + fresh.childNodes.length;
  fresh.append(renderMarkdown(rest.slice(settled.length), Infinity));
  drawOver(body, was.count, fresh);
  settledReplies.set(body, { text: was.text + settled, count, all: body.childNodes.length });
  return true;
};

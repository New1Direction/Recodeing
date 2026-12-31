"use strict";
// The changed lines of one file, drawn the same wherever they are shown: in Changes, step by step, on the Board and in a
// shared chat. The place that shows them says what can be done with a line and where a comment goes.
(() => {
  const LINES_AT_ONCE = 1_000;
  /** A file that a program made can be one line of a million letters. */
  const LETTERS_OF_A_LINE = 2_000;
  const SORTS = { "+": "add", "-": "del", " ": "ctx" };
  const SIGNS = { add: "+", del: "−", ctx: "" };

  const many = (count, thing) => `${count.toLocaleString("en-US")} ${thing}${count === 1 ? "" : "s"}`;

  function make(tag, className, ...content) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    node.append(...content);
    return node;
  }

  function press(name, className, run, title = "") {
    const button = make("button", className, name);
    button.type = "button";
    if (title) button.title = title;
    if (run) {
      button.addEventListener("click", () => {
        const work = run();
        if (typeof work?.finally !== "function") return;
        button.disabled = true;
        void work.finally(() => { button.disabled = false; });
      });
    }
    return button;
  }

  // ---- what the lines are ----

  /** The lines of a group. `number` is the one in the file as it is now, and `was` the one in the file before: for a line
   *  that is not there, that of the next. */
  function linesOf(hunk) {
    const [, before = 1, countBefore = 1, first = 1, count = 1] = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(hunk.header || "") ?? [];
    // Without a line there, Git names the one before.
    const start = (line, many) => Number(line) + (Number(many) === 0 ? 1 : 0);
    let was = start(before, countBefore);
    let number = start(first, count);
    return (hunk.lines || []).map((raw, at) => {
      const line = { hunk, at, number, was, sort: SORTS[raw[0]] ?? "note", text: raw.slice(1) };
      if (line.sort === "add" || line.sort === "ctx") number += 1;
      if (line.sort === "del" || line.sort === "ctx") was += 1;
      return line;
    });
  }

  /** The lines of a group in pairs, as [before, now]: a removed line stands beside the added one that took its place. */
  function pairsOf(lines) {
    const pairs = [];
    /** Pairs that have nothing on the side of now yet. */
    let open = [];
    let side = "ctx";
    for (const line of lines) {
      // Git's own words are about the line above them.
      if (line.sort !== "note") side = line.sort;
      if (side === "add" && open.length > 0) {
        open.shift()[1] = line;
        continue;
      }
      const pair = [side === "add" ? null : line, side === "del" ? null : line];
      pairs.push(pair);
      if (side === "del") open.push(pair);
      if (side === "ctx") open = [];
    }
    return pairs;
  }

  /** Where a group is, as a person says it. */
  function whereIs(hunk) {
    if (/^@@ -\S+ \+0,0 @@/.test(hunk.header || "")) return "The whole file";
    const all = linesOf(hunk);
    const changed = all.filter((line) => line.sort === "add" || line.sort === "del");
    const added = (changed.length > 0 ? changed.filter((line) => line.sort === "add") : all).map((line) => line.number);
    if (added.length === 0) return `After line ${Math.max(0, (changed[0]?.number ?? 1) - 1)}`;
    const [first, last] = [added[0], added.at(-1)];
    return first === last ? `Line ${first}` : `Lines ${first} to ${last}`;
  }

  /** The number of the first line that changed, or 1. */
  function firstLine(file) {
    const changed = (file.hunks || []).flatMap(linesOf).filter((line) => line.sort === "add" || line.sort === "del");
    return Math.max(1, (changed.find((line) => line.sort === "add") ?? changed[0])?.number ?? 1);
  }

  /** Why there is no line to show. `file.diff` is what Git says instead. */
  function whyNoLines(file) {
    const said = String(file.diff || "").trim();
    const before = /^rename from (.+)$/m.exec(said);
    if (/^Binary files|^GIT binary patch/m.test(said)) return "This is not text, so there are no lines to show.";
    if (before) return `The text is the same. The file was called ${before[1]}.`;
    if (/^(?:old|new) mode/m.test(said)) return "The text is the same. Only its permissions have changed.";
    if (said) return said;
    return file.untracked || file.status === "A" ? "The file is empty." : "There are no lines to show.";
  }

  const isWord = (letter) => /[\p{L}\p{N}_]/u.test(letter ?? "");

  /** Where two lines differ, as [from, to] in each of them. Nothing when they have little in common. */
  function difference(before, after) {
    const shorter = Math.min(before.length, after.length);
    let start = 0;
    while (start < shorter && before[start] === after[start]) start += 1;
    let end = 0;
    while (end < shorter - start && before.at(-1 - end) === after.at(-1 - end)) end += 1;
    // `total` and `totals` are two words, not one with a letter more.
    const cuts = (text) => isWord(text[start - 1]) && isWord(text[start]);
    while (start > 0 && (cuts(before) || cuts(after))) start -= 1;
    const endCuts = (text) => isWord(text.at(-end)) && isWord(text.at(-end - 1));
    while (end > 0 && (endCuts(before) || endCuts(after))) end -= 1;
    const indent = /^\s*/.exec(before)[0].length;
    const same = Math.max(0, start - indent) + end;
    if (same * 3 < Math.max(before.trim().length, after.trim().length)) return null;
    return [[start, before.length - end], [start, after.length - end]];
  }

  /** What to mark in the lines of a group: the first removed line belongs to the first added one, and so on. */
  function marksOf(lines) {
    const marks = new Map();
    for (let at = 0; at < lines.length; at += 1) {
      if (lines[at].sort !== "del" || lines[at - 1]?.sort === "del") continue;
      const removed = [];
      const added = [];
      let next = at;
      for (; lines[next]?.sort === "del" || lines[next]?.sort === "note"; next += 1) if (lines[next].sort === "del") removed.push(lines[next]);
      for (; lines[next]?.sort === "add"; next += 1) added.push(lines[next]);
      for (const [place, old] of removed.slice(0, added.length).entries()) {
        const found = difference(old.text.slice(0, LETTERS_OF_A_LINE), added[place].text.slice(0, LETTERS_OF_A_LINE));
        if (!found) continue;
        marks.set(old, found[0]);
        marks.set(added[place], found[1]);
      }
    }
    return marks;
  }

  // ---- drawing them ----

  /** Puts `text` into `node` in the colours of the code, with the letters `from` to `to` marked. */
  function fill(node, text, path, [from, to] = [0, 0]) {
    const mark = from < to ? make("mark", "") : null;
    let at = 0;
    for (const [color, piece] of globalThis.codeParts?.(text, path) ?? [["", text]]) {
      const cuts = [0, from - at, to - at, piece.length].map((cut) => Math.min(Math.max(cut, 0), piece.length));
      for (const part of [0, 1, 2]) {
        const letters = piece.slice(cuts[part], cuts[part + 1]);
        if (!letters) continue;
        if (part === 1 && !mark.parentNode) node.append(mark);
        (part === 1 ? mark : node).append(color ? make("span", color, letters) : letters);
      }
      at += piece.length;
    }
  }

  /**
   * The changes of `file` as an element.
   * - `comments`: `{ line, text, by, remove }`, each shown under its line. `remove()` makes the place forget it.
   * - `onComment({ line, code, text })`: makes the numbers of the lines buttons for a comment. `code` is the line with its
   *   sign. The place keeps the comment and gives it back as it is to be shown. `onClose()`: its field is gone.
   * - `lineTools(line)` and `hunkTools(hunk)`: what can be done there, each as `[name, title, run]`.
   * - `whole()`: brings the rest of a change that was cut.
   * - `atLeast`: how many lines were in sight before, when a change is drawn again.
   * - `isBeside`: what was there stands beside what is there now, and `sides` are names for the two. This is for looking:
   *   its lines have no comments and no tools of their own.
   */
  function draw(file, { comments = [], onComment = null, onClose = null, lineTools = null, hunkTools = null, whole = null, atLeast = 0, isBeside = false, sides = null } = {}) {
    const view = make("div", "diff");
    const hunks = file.hunks || [];
    function drawComment(comment, isElsewhere) {
      const about = [comment.by, isElsewhere && `on line ${comment.line}`].filter(Boolean).join(" ");
      const box = make("div", "diff-comment", make("p", "", ...(about ? [make("b", "", `${about}: `)] : []), comment.text));
      if (comment.remove) {
        const wrong = make("p", "sheet-wrong");
        wrong.setAttribute("role", "alert");
        wrong.hidden = true;
        box.append(press("Remove", "button quiet tiny", async () => {
          try {
            await comment.remove();
            box.remove();
          } catch (error) {
            wrong.textContent = error.message;
            wrong.hidden = false;
          }
        }), wrong);
      }
      return box;
    }

    if (hunks.length === 0 && !file.truncated) {
      view.append(make("p", "diff-note", whyNoLines(file)), ...comments.map((comment) => drawComment(comment, true)));
      return view;
    }
    const lineAt = new WeakMap();
    const waiting = [...comments];

    /** The field for a comment, under the line that it is about. */
    function write(row, line) {
      view.querySelector(".diff-write")?.remove();
      const field = make("textarea", "field-input");
      field.rows = 2;
      field.maxLength = 2000;
      field.setAttribute("aria-label", `Comment on line ${line.number} of ${file.path}`);
      field.placeholder = "What should be different here?";
      const wrong = make("p", "sheet-wrong");
      wrong.setAttribute("role", "alert");
      wrong.hidden = true;
      const send = press("Comment", "button btn-xs");
      send.type = "submit";
      const close = () => {
        form.remove();
        row.querySelector(".diff-number")?.focus();
        onClose?.();
      };
      const form = make("form", "diff-write", field, wrong, make("div", "diff-write-foot", send, press("Cancel", "button quiet btn-xs", close)));
      form.addEventListener("submit", async (event) => {
        event.preventDefault();
        const text = field.value.trim();
        if (!text || send.disabled) return;
        send.disabled = true;
        wrong.hidden = true;
        try {
          const kept = await onComment({ line: line.number, code: line.hunk.lines[line.at], text });
          if (kept) form.before(drawComment(kept));
          close();
        } catch (error) {
          wrong.textContent = error.message;
          wrong.hidden = false;
        } finally {
          send.disabled = false;
        }
      });
      form.addEventListener("keydown", (event) => {
        if (event.key === "Enter" && !event.shiftKey && event.target === field) {
          event.preventDefault();
          form.dispatchEvent(new Event("submit", { cancelable: true }));
        } else if (event.key === "Escape") {
          // Around it Escape closes the panel.
          event.preventDefault();
          event.stopPropagation();
          close();
        }
      });
      row.after(form);
      field.focus();
    }

    const drawNote = ({ text }) => make("p", "diff-note", /No newline/i.test(text) ? "No line break at the end of the file" : text.trim());

    /** The number of a line, its sign, its text, and how much there is of it beyond that. */
    function cells(line, number, mark) {
      const text = make("code", "diff-text");
      fill(text, line.text.slice(0, LETTERS_OF_A_LINE), file.path, mark);
      const rest = line.text.length - LETTERS_OF_A_LINE;
      return [number, make("span", "diff-sign", SIGNS[line.sort]), text, ...(rest > 0 ? [make("span", "diff-rest", `and ${many(rest, "more letter")}`)] : [])];
    }

    function drawPair([before, now], marks) {
      const half = (line, number) => {
        if (!line) return make("div", "diff-half is-empty");
        if (line.sort === "note") return make("div", "diff-half is-note", drawNote(line));
        return make("div", `diff-half is-${line.sort}`, ...cells(line, make("span", "diff-number", String(number)), marks.get(line)));
      };
      return make("div", "diff-pair", half(before, before?.was), half(now, now?.number));
    }

    function drawLine(line, mark) {
      if (line.sort === "note") return [drawNote(line)];
      const name = line.sort === "del" ? "" : String(line.number);
      const number = onComment ? press(name, "diff-number", () => write(row, line), `Comment on line ${line.number}`) : make("span", "diff-number", name);
      const row = make("div", `diff-row is-${line.sort}`, ...cells(line, number, mark));
      lineAt.set(row, line);
      const here = line.sort === "del" ? [] : waiting.filter((comment) => comment.line === line.number);
      for (const comment of here) waiting.splice(waiting.indexOf(comment), 1);
      return [row, ...here.map((comment) => drawComment(comment))];
    }

    function drawHead(hunk) {
      const around = /^@@ [^@]+ @@ ?(.*)$/.exec(hunk.header || "")?.[1];
      const head = make("div", "diff-head", make("strong", "", whereIs(hunk)));
      if (around) head.append(make("code", "", around));
      const tools = hunkTools?.(hunk) || [];
      if (tools.length > 0) head.append(make("span", "diff-head-tools", ...tools.map(([name, title, run]) => press(name, "button quiet tiny", run, title))));
      return head;
    }

    const isNew = hunks.length === 1 && /^@@ -0,0 /.test(hunks[0].header || "");
    const all = hunks.reduce((sum, hunk) => sum + (isBeside ? pairsOf(linesOf(hunk)) : hunk.lines || []).length, 0);
    /** What is to be drawn, one line after the other, each with what belongs to it. */
    function* parts() {
      for (const hunk of hunks) {
        const lines = linesOf(hunk);
        const marks = marksOf(lines);
        let before = isNew ? [] : [drawHead(hunk)];
        for (const one of isBeside ? pairsOf(lines) : lines) {
          yield [...before, ...(isBeside ? [drawPair(one, marks)] : drawLine(one, marks.get(one)))];
          before = [];
        }
      }
    }
    const next = parts();
    let drawn = 0;

    function drawMore(count) {
      const nodes = [];
      while (drawn < all && count > 0) {
        nodes.push(...next.next().value);
        drawn += 1;
        count -= 1;
      }
      view.dataset.drawn = String(drawn);
      const left = all - drawn;
      if (left > 0) {
        const step = Math.min(left, LINES_AT_ONCE);
        const more = make("div", "diff-more", press(`Show ${many(step, "more line")}`, "button btn-xs", () => {
          more.remove();
          drawMore(step);
        }));
        nodes.push(more);
      } else {
        if (file.truncated) nodes.push(drawCut());
        nodes.push(...waiting.map((comment) => drawComment(comment, true)));
      }
      view.append(...nodes);
    }

    /** The end of a change that is longer than what is here. */
    function drawCut() {
      if (!whole) return make("p", "diff-note", "There is more than can be shown here. Open the file to see all of it.");
      const says = make("span", "", hunks.length > 0 ? "This is only the beginning of what changed." : "The lines are not here yet.");
      const ask = press("Show all of it", "button btn-xs", async () => {
        try {
          await whole();
        } catch (error) {
          says.textContent = error.message;
        }
      });
      return make("div", "diff-more", says, ask);
    }

    if (isBeside) {
      if (sides) view.append(make("div", "diff-sides", ...sides.map((name) => make("strong", "", name))));
      // What is copied is one of the two files, not a line of the one and a line of the other in turn.
      view.addEventListener("pointerdown", (event) => {
        const half = event.target.closest?.(".diff-half");
        if (half) view.dataset.side = half === half.parentNode.firstElementChild ? "before" : "now";
      });
    }
    drawMore(Math.max(LINES_AT_ONCE, atLeast));

    if (!isBeside && (lineTools || onComment)) {
      // One group of buttons for all lines: it goes to the line that is pointed at, or that has the focus.
      const tools = make("span", "diff-tools");
      const show = (event) => {
        const row = event.target.closest?.(".diff-row");
        if (!row || tools.parentNode === row) return;
        const line = lineAt.get(row);
        const here = [...(onComment ? [["Comment", `Comment on line ${line.number}`, () => write(row, line)]] : []), ...(lineTools?.(line) ?? [])];
        tools.replaceChildren(...here.map(([name, title, run]) => press(name, "button quiet tiny", run, title)));
        row.append(tools);
      };
      view.addEventListener("pointerover", show);
      view.addEventListener("focusin", show);
    }
    return view;
  }

  globalThis.RecodeDiff = { draw, firstLine, whereIs };
})();

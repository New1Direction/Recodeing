"use strict";
// The other pages of the Changes panel: the changes step by step, the check for known problems, and the checkpoints. They
// load when one of them is opened for the first time. The panel around them is in changes-view.js.
(() => {
  if (globalThis.RecodeChangesTabs) return;
  const { act, ask, headOf, isGone, isPlain, isWriting, moveByKeys, openButton, openHere, optionsFor, press, putInBox, rowFor, showFile, stateOfAll } = globalThis.RecodeChanges;

  const UNCOMMITTED = "working";
  const note = (text, ...more) => partOf("div", "changes-note", textIn("p", text), ...more);
  /** A button of a feature that is there only with Labs on. */
  const labs = (button) => {
    button.dataset.labs = "";
    return button;
  };

  /** Cursor, Zed or VS Code. Where none of them is found, the file opens here. */
  const editorButton = (file) => press("Open in editor", "button quiet btn-xs", async () => {
    const answer = await globalThis.RecodeStudioHub?.openInEditor(file.path, RecodeDiff.firstLine(file));
    if (!answer?.launched) await openHere(file);
  }, "Opens the file in your own editor, at the first line that changed");

  // ---- step by step ----

  const steps = (() => {
    /** What is on the screen: the changes of `range` as the server gave them when the files were `of`. */
    let range = UNCOMMITTED;
    let walk = null;
    let of = "";
    let at = 0;
    let isOld = false;
    let asked = 0;

    const about = partOf("div", "changes-about");
    const ranges = partOf("div", "changes-ranges");
    const list = partOf("div", "changes-list");
    const main = partOf("div", "changes-main");
    main.tabIndex = -1;
    const place = textIn("strong", "");
    const previous = press("Previous", "button btn-xs", () => turnTo(at - 1));
    const next = press("Next", "button btn-xs", () => turnTo(at + 1));
    const others = labs(press("Ask others", "button quiet btn-xs", () => {
      const { path, anchor_line: line, chapter } = walk.steps[at];
      return globalThis.RecodeMultiplayer.openCommentSheet({ path, line: line || 1, chapter, range });
    }, "Writes a comment that everyone with the link to this chat sees"));
    const turner = partOf("div", "changes-turner", place, others, previous, next);
    let namesShown = "";

    /** Reads the changes in `wanted`. What is on the screen stays until they are here. */
    async function read(wanted, synthesize = false) {
      const turn = (asked += 1);
      const now = stateOfAll();
      const [found, answer] = await Promise.all([
        ask("/api/changes/tour/ranges").catch(() => ({})),
        ask("/api/changes/tour", { range: wanted, synthesize }),
      ]);
      if (turn !== asked) return;
      const path = wanted === range ? walk?.steps[at]?.path : "";
      const same = answer.steps.findIndex((step) => step.path === path);
      // The file that is read stays on the screen. When it is gone, the one that has its place now.
      if (same >= 0) at = same;
      else at = path ? Math.min(at, Math.max(0, answer.steps.length - 1)) : 0;
      [range, walk, of, isOld] = [wanted, answer, now, false];
      drawRanges(found.presets ?? []);
      draw();
    }

    async function show(wanted, synthesize = false) {
      if (!walk) main.replaceChildren(note("Reading the changes…"));
      try {
        await read(wanted, synthesize);
      } catch (error) {
        const again = press("Try again", "button btn-xs", () => show(wanted, synthesize));
        if (synthesize) about.append(note(`There is no summary: ${error.message}`));
        else main.replaceChildren(note(error.message, again));
      }
    }

    function askForCommits() {
      const field = textField({ value: range === UNCOMMITTED ? "" : range, placeholder: "HEAD~3..HEAD", required: true });
      openSheet("Other commits", sheetForm([
        sheetField("Commits", field, "main..HEAD is what this branch adds to main. HEAD~3..HEAD is the last three commits."),
      ], "Show the changes", async () => {
        await read(field.value.trim());
        closeSheet();
      }));
    }

    function drawRanges(presets) {
      const all = presets.map(({ id, label }) => [id, label]);
      if (!all.some(([id]) => id === range)) all.push([range, range === UNCOMMITTED ? "Not committed yet" : range]);
      const names = JSON.stringify(all);
      ranges.hidden = isPlain();
      if (names !== namesShown) {
        namesShown = names;
        const choice = choiceField(all, range);
        choice.setAttribute("aria-label", "Changes to show");
        choice.addEventListener("change", () => show(choice.value));
        ranges.replaceChildren(choice, press("Other commits", "button quiet btn-xs", askForCommits));
      }
      ranges.querySelector("select").value = range;
    }

    function drawAbout() {
      const hasSteps = walk.steps.length > 0;
      const again = press("Read them again", "button btn-xs", () => show(range));
      about.replaceChildren(
        textIn("p", walk.overview || ""),
        ...(walk.summary_error ? [note(`There is no summary: ${walk.summary_error}`)] : []),
        ...(isOld ? [note("The files have changed since.", again)] : []),
        ...(hasSteps ? [partOf("div", "changes-tools",
          press("Summarize", "button btn-xs", () => show(range, true), "The model of this chat writes in a few sentences how the changes fit together. This costs one request."),
          ...(globalThis.RecodeMultiplayer ? [labs(press("Share", "button btn-xs", () => globalThis.RecodeMultiplayer.openShareModal({ range }), "Makes a link to this chat and these changes, for others to comment on"))] : []))] : []),
      );
      about.hidden = !hasSteps && !walk.summary_error;
    }

    function drawList() {
      let chapter = "";
      list.replaceChildren(...walk.steps.flatMap((step, index) => {
        const isFirst = step.chapter !== chapter;
        chapter = step.chapter;
        return [...(isFirst ? [partOf("h3", "changes-group", chapter)] : []), rowFor(step, () => turnTo(index), index + 1)];
      }));
    }

    /** The whole text of a change of which only the beginning came. Only what is not committed can be asked for so. */
    async function readAll(step) {
      const { files } = await ask(`/api/changes?file=${encodeURIComponent(step.path)}`);
      Object.assign(step, files[0]);
      drawStep();
    }

    function drawStep() {
      const step = walk.steps[at];
      const canChange = range === UNCOMMITTED;
      place.textContent = `${at + 1} of ${walk.steps.length}`;
      previous.disabled = at === 0;
      next.disabled = at + 1 >= walk.steps.length;
      others.hidden = !globalThis.RecodeMultiplayer;
      for (const [index, row] of [...list.querySelectorAll(".changes-file")].entries()) {
        if (index === at) row.setAttribute("aria-current", "true");
        else row.removeAttribute("aria-current");
        row.tabIndex = index === at ? 0 : -1;
      }
      const names = [...(step.risks ?? []).map((risk) => partOf("span", "bots-pill tone-wait", risk)), ...(step.symbols ?? []).map((symbol) => textIn("code", symbol))];
      main.replaceChildren(turner, partOf("article", "changes-view",
        partOf("div", "changes-step", textIn("h3", step.headline), textIn("p", step.narrative), ...(names.length > 0 ? [partOf("div", "changes-names", ...names)] : [])),
        headOf(step, ...(isGone(step) ? [] : [openButton(step), editorButton(step)])),
        RecodeDiff.draw(step, {
          ...optionsFor(step, { canChange }),
          whole: canChange && !isPlain() ? () => readAll(step) : null,
          onClose: () => { if (isOld) void show(range); },
        })));
    }

    function draw() {
      drawAbout();
      drawList();
      list.parentNode.hidden = walk.steps.length === 0 && ranges.hidden;
      if (walk.steps.length > 0) drawStep();
      else main.replaceChildren(emptyScreen("Nothing has changed", walk.range === UNCOMMITTED ? "What is different in your files is gone through here one file at a time." : "These commits change no file."));
    }

    function turnTo(index) {
      at = index;
      drawStep();
      main.scrollTop = 0;
    }

    list.addEventListener("keydown", moveByKeys(() => [...list.querySelectorAll(".changes-file")], (row) => row.click()));

    /** The files are not as they were when this was read. A summary was paid for, and a comment is half written: both stay. */
    function changed() {
      if (!walk || range !== UNCOMMITTED || stateOfAll() === of) return;
      if (!walk.synthesized && !isWriting(main)) {
        void show(range);
      } else if (!isOld) {
        isOld = true;
        drawAbout();
      }
    }

    return {
      changed,
      async open(host, { range: wanted = range }) {
        host.replaceChildren(about, partOf("div", "changes-columns", partOf("div", "changes-side", ranges, list), main));
        if (!walk || wanted !== range) {
          await show(wanted);
        } else {
          if (!isWriting(main)) draw();
          changed();
        }
      },
    };
  })();

  // ---- problems ----

  const problems = (() => {
    const SORTS = { bug: ["Problem", "tone-bad"], risk: ["Risk", "tone-wait"], suggestion: ["Note", ""] };
    const main = partOf("div", "changes-main");
    let of = null;
    let path = "";
    let asked = 0;

    function card({ severity, title, detail, path: file, line, fix_prompt: prompt }) {
      const [name, tone] = SORTS[severity] ?? SORTS.suggestion;
      return partOf("article", "rebot-card changes-problem",
        partOf("div", "rebot-card-top", partOf("span", `bots-pill ${tone}`, name), partOf("strong", "rebot-card-title", title)),
        partOf("p", "rebot-card-meta", ...withCode(detail)),
        partOf("div", "rebot-card-actions",
          press(`${file}, line ${line}`, "button quiet btn-xs", () => showFile(file, line), "Shows the line in the changes"),
          press("Ask the agent to fix it", "button btn-xs", () => putInBox(prompt || `Fix this in @${file}:${line}: ${title}`), "Puts the task into the message box. Nothing is sent yet.")));
    }

    /** Looks through the changes, or those of the file `path`. The server compares the new lines with what it knows to go wrong. */
    async function check() {
      const turn = (asked += 1);
      of = stateOfAll();
      if (main.childElementCount === 0) main.replaceChildren(note("Looking at the changes…"));
      try {
        const { summary, findings } = await ask("/api/changes/review", path ? { path } : {});
        if (turn !== asked) return;
        const all = press("Look at all files", "button btn-xs", () => {
          path = "";
          return check();
        });
        main.replaceChildren(
          note(`${path ? `Only ${path}. ` : ""}${summary}`, ...(path ? [all] : [])),
          ...findings.map(card),
          partOf("p", "changes-small", "The lines that were added are compared with a list of known problems. No model is asked, and what is not in the list is not found."),
        );
      } catch (error) {
        if (turn !== asked) return;
        of = null;
        main.replaceChildren(note(error.message, press("Try again", "button btn-xs", check)));
      }
    }

    const changed = () => { if (stateOfAll() !== of) void check(); };
    return {
      changed,
      async open(host, { path: wanted = path }) {
        host.replaceChildren(main);
        if (wanted === path && stateOfAll() === of) return;
        path = wanted;
        await check();
      },
    };
  })();

  // ---- checkpoints ----

  const checkpoints = (() => {
    const list = partOf("div", "changes-saved");
    const name = textField({ maxLength: 120, placeholder: "before the refactor" });
    const form = sheetForm([sheetField("Name", name, "The files are kept as they are now, so that you can go back to them.")], "Save a checkpoint", async () => {
      const isSaved = await act(() => createCheckpoint(name.value.trim()))();
      if (isSaved) name.value = "";
    });
    let shown = "";

    function card(saved) {
      const { id, label, created_unix: created, changed_count: count, left_out: leftOut, unreadable, part, unfinished } = saved;
      const age = formatRelativeAge(Number(created) * 1000);
      const closed = unreadableNames(unreadable);
      const lacks = [
        unfinished ? "Going back stopped half way. This has the files as they were before." : "",
        part ? "Only what that change touched is in it." : "",
        leftOut ? `Not in it: ${countFiles(leftOut)} that look private, are too large or cannot be saved.` : "",
        closed ? `Not in it, because it cannot be read: ${closed}.` : "",
      ].filter(Boolean).join(" ");
      return partOf("article", "rebot-card changes-checkpoint",
        partOf("div", "rebot-card-top", partOf("strong", "rebot-card-title", label),
          partOf("span", "rebot-card-meta", [age && `${age} ago`, Number.isFinite(count) && countFiles(count)].filter(Boolean).join(", "))),
        ...(lacks ? [partOf("p", "rebot-card-meta", ...withCode(lacks))] : []),
        partOf("div", "rebot-card-actions", press("Go back to it", "button btn-xs", act(() => rewindToCheckpoint(id)), "Puts the files back as they were then. This can be undone.")));
    }

    function draw() {
      const all = changesState?.checkpoints;
      const as = JSON.stringify(all ?? null);
      if (as === shown) return;
      shown = as;
      if (!all) list.replaceChildren(note("The checkpoints could not be read, so it is not known which there are."));
      else if (all.length === 0) list.replaceChildren(note("No checkpoint was saved yet."));
      else list.replaceChildren(...all.map(card));
    }

    return {
      changed: draw,
      async open(host) {
        shown = "";
        host.replaceChildren(partOf("div", "changes-main", form, list));
        draw();
      },
    };
  })();

  const pages = { steps, problems, checkpoints };
  globalThis.RecodeChangesTabs = {
    /** Shows one of the pages in `host`. `at` says where to begin: the `range` of the steps, or the `path` to check. */
    open: (which, host, at) => pages[which].open(host, at),
    /** The files are different, or there is another checkpoint. */
    changed: (which) => pages[which].changed(),
  };
})();

"use strict";
// Going back to a step of a chat: the project's files become as they were just before it. The sheet says first what that
// changes, what nobody knows and what it cannot undo. The chat itself stays as it is.
(() => {
  const Words = globalThis.RecodeDebuggerWords;
  const { make, press, text, line } = globalThis.RecodeDebuggerParts;

  /** What going back does to a file, and why one stays as it is unless the person wants otherwise. */
  const DOES = { changed: "Changes back", added: "Comes back", deleted: "Is deleted", permissions: "Gets its permissions back" };
  const STAYS = { touched: "Changed since by something else", unknown: "Nobody has a copy" };
  /** Where a call that could reach further ran. */
  const REACH = {
    network: "could use the network", computer: "ran outside the sandbox", service: "worked outside the project", unknown: "nobody knows where it ran",
  };
  /** How many calls that could reach further are shown. */
  const MOST_CALLS = 8;

  const list = (...rows) => make("ul", "dbg-back-list", ...rows);
  const named = (path, why) => make("li", "", make("code", "", path), " ", why);

  /** What is not known about the files, so that nobody takes them for exact. */
  function unknownOf(gaps) {
    if (!gaps.length) return [];
    const said = ({ text: what, paths, count }) => make("li", "", count > 1 && !paths.length ? `${what} (${count})` : what,
      ...paths.flatMap((path, at) => [at ? ", " : " ", make("code", "", path)]), count > paths.length && paths.length ? ` and ${count - paths.length} more` : "");
    return [make("h3", "", "Not everything is known"), list(...gaps.map(said))];
  }

  /** The calls after the step that could do something that no file can undo. */
  async function beyondOf(thread, { beyond, beyond_count: count }, pick) {
    if (!count) return [];
    const first = beyond.slice(0, MOST_CALLS);
    const events = await Promise.all(first.map(({ event }) => thread.known(event) ?? thread.event(event)));
    const rows = first.flatMap(({ reach }, at) => (events[at] ? [line(events[at], thread.now, pick, REACH[reach])] : []));
    return [
      make("h3", "", "What this cannot undo"),
      text(`${Words.many(count, "call")} after this could reach further than the project's files. What ${count === 1 ? "it" : "they"} did there is not undone.`),
      make("div", "dbg-rows-of", ...rows), ...(count > rows.length ? [text(`The first ${rows.length} of ${count.toLocaleString("en-US")}.`)] : []),
    ];
  }

  /** One file: whether it goes back, and what that changes in it. */
  function fileRow(thread, event, { path, what, state }, changed) {
    const box = make("input", "");
    box.type = "checkbox";
    box.checked = state === "ready";
    box.disabled = state === "unknown";
    box.setAttribute("aria-label", `Put ${path} back`);
    box.addEventListener("change", changed);
    const body = make("div", "dbg-change-body");
    const more = make("details", "dbg-change", make("summary", "", make("code", "", path), make("span", "dbg-row-facts", STAYS[state] ?? DOES[what] ?? "")), body);
    more.addEventListener("toggle", async () => {
      if (!more.open || body.childNodes.length) return;
      body.append(text("Reading"));
      try {
        const [said] = await Promise.all([thread.ask(`/moment/${event.id}/file?path=${encodeURIComponent(path)}`), loadPart("diff-view", { hasStyle: true })]);
        body.replaceChildren(said.file ? globalThis.RecodeDiff.draw(said.file, {}) : text(said.why ?? "Only its permissions change."));
      } catch (error) {
        body.replaceChildren(text(`This could not be read. ${error.message}`));
      }
    });
    return { path, box, node: make("div", "dbg-back-file", box, more) };
  }

  /** What came of it, and the way back. */
  function done(content, { restored, left, checkpoint }) {
    const said = make("p", "", restored ? `${Words.many(restored, "file")} ${restored === 1 ? "is as it was" : "are as they were"} before this step.` : "No file had to change.");
    said.setAttribute("role", "status");
    const undo = press("button", () => {
      undo.disabled = true;
      const say = (what, tone) => {
        said.textContent = what;
        if (tone === "ok") undo.remove();
        else undo.disabled = !tone;
      };
      void rewindToCheckpoint(checkpoint.id, { summary: undoneSummary, say });
    }, "Undo");
    const close = press("button primary", closeSheet, "Done");
    content.replaceChildren(
      said, ...(left.length ? [make("h3", "", "Left as they are"), list(...left.map(({ path, why }) => named(path, why)))] : []),
      make("div", "sheet-actions", ...(checkpoint ? [undo] : []), close),
    );
    close.focus();
    void loadChanges();
  }

  /** Shows what going back to just before `event` would do. `only` is the one file that it is about, or null for all. */
  async function open({ thread }, event, { only = null, pick = () => {} } = {}) {
    const content = make("div", "dbg-back", text("Reading"));
    openSheet(only ? "Put a file back" : "Go back to before this step", content, { wide: true });
    let said;
    let beyond;
    const toStep = (one) => { closeSheet(); pick(one); };
    try {
      said = await thread.ask(`/moment/${event.id}`);
      beyond = only ? [] : await beyondOf(thread, said, toStep);
    } catch (error) {
      content.replaceChildren(text(`This could not be read. ${error.message}`));
      return;
    }
    const step = make("div", "dbg-rows-of", line(event, thread.now, toStep));
    if (said.why_not) return void content.replaceChildren(step, text(said.why_not));

    const isAll = said.changed.length === said.changed_count;
    const wanted = only ? said.changed.filter(({ path }) => path === only) : said.changed;
    // The server names only the first files. It knows the state of another one when it is asked to bring that back.
    if (only && !wanted.length && !isAll) wanted.push({ path: only, what: "changed", state: "ready" });
    if (!wanted.length) {
      content.replaceChildren(step, text(only ? "This file is as it was before this step." : "This chat changed no file after this step that is still different."), ...unknownOf(said.gaps), ...beyond);
      return;
    }

    let anyway = null;
    const canChoose = isAll || Boolean(only);
    const files = wanted.map((file) => fileRow(thread, event, file, () => name()));
    const rows = make("div", "dbg-back-files", ...files.map(({ node }) => node));
    if (canChoose && files.every(({ box }) => box.disabled)) return void content.replaceChildren(step, ...unknownOf(said.gaps), rows, ...beyond);
    if (!canChoose) for (const { box } of files) box.disabled = true;
    const chosen = () => files.filter(({ box }) => box.checked).map(({ path }) => path);

    /** The button says what it does. Another choice also ends what was allowed for the one before. */
    function name(allowed = null) {
      anyway = allowed;
      const count = canChoose ? chosen().length : said.changed_count;
      const send = form.querySelector("button[type=submit]");
      send.textContent = allowed ? "Replace them and go back" : `Put ${Words.many(count, "file")} back`;
      send.disabled = !count;
    }
    async function goBack() {
      // By name, so that no other file goes back which the chat has changed since this was shown.
      const paths = canChoose ? chosen() : null;
      try {
        done(content, await thread.ask(`/moment/${event.id}/restore`, { method: "POST", body: { paths, anyway } }));
      } catch (error) {
        if (error.code === "changed_since") name(error.said.anyway);
        throw error;
      }
    }
    const form = sheetForm([
      text(`${only ? "This file becomes as it was" : "The project's files become as they were"} just before this step. The chat stays as it is. The files are saved as they are now first, so this can be undone.`),
      step, ...unknownOf(said.gaps),
      rows,
      ...(canChoose ? [] : [text(`The first ${files.length} of ${said.changed_count.toLocaleString("en-US")}. All of them go back.`)]),
      ...beyond,
    ], "Go back", goBack);
    name();
    content.replaceChildren(form);
  }

  globalThis.RecodeDebuggerMoment = { open };
})();

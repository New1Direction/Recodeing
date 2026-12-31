"use strict";
// Bringing what a branch made into the folder: what that changes there, what something else has changed since the branch
// began, and the way back.
(() => {
  const Words = globalThis.RecodeDebuggerWords;
  const Data = globalThis.RecodeDebuggerData;
  const { resultOf, doubtsOf } = globalThis.RecodeDebuggerBranches;
  const { make, text, tick, fileTick, outcome } = globalThis.RecodeDebuggerParts;

  /** What happens to a file of the folder. */
  const DOES = { changed: "Changes", added: "Is added", deleted: "Is deleted", permissions: "Gets other permissions" };
  /** What nobody has proved of a branch. */
  const UNPROVEN = { failed: "Its check failed.", unchecked: "Nothing has checked this.", not_done: "It has not come to its end." };
  /** How many names of files stand in a sentence. */
  const MOST_NAMES = 20;

  const files = (count) => Words.many(count, "file");
  const names = (list) => list.slice(0, MOST_NAMES).flatMap(({ path }, at) => [at ? ", " : "", make("code", "", path)]);

  /** Shows what the branch would change in the folder. `changed()` is called when it has been brought in. */
  async function open(group, branch, { changed = () => {} } = {}) {
    const place = `/branches/${encodeURIComponent(group.id)}/${branch.n}`;
    const content = make("div", "dbg-back", text("Reading"));
    openSheet(`Bring ${branch.n} ${branch.name} into the folder`, content, { wide: true });
    let said;
    try {
      said = await Data.call(`${place}/apply`);
    } catch (error) {
      content.replaceChildren(text(`This could not be read. ${error.message}`));
      return;
    }
    if (said.why_not) return void content.replaceChildren(text(said.why_not));
    const wanted = said.files.filter(({ state }) => state !== "same");
    const same = said.files.length - wanted.length;
    const isAll = said.files.length === said.count;
    if (!wanted.length && isAll) return void content.replaceChildren(text("The folder has everything that this branch changed."));

    let anyway = null;
    const rows = wanted.map(({ path, what, state }) => fileTick(
      { path, label: `Bring ${path} in`, isOn: state === "ready", note: state === "touched" ? "Changed since by something else" : DOES[what] ?? "" },
      () => Data.call(`${place}/change?path=${encodeURIComponent(path)}`), () => name(),
      (change) => (change.file || change.unknown ? [] : [text("Only its permissions change.")])));
    if (!isAll) for (const { box } of rows) Object.assign(box, { checked: true, disabled: true });
    const chosen = () => rows.filter(({ box }) => box.checked).map(({ path }) => path);

    const back = said.back_count ? tick(`Put ${said.back_count === 1 ? "it" : "them"} back`) : null;
    if (back) back.box.checked = true;

    /** The button says what it does. Another choice also ends what was allowed for the one before. */
    function name(allowed = null) {
      anyway = allowed;
      const count = isAll ? chosen().length : said.count;
      const send = form.querySelector("button[type=submit]");
      send.textContent = allowed ? "Replace them and bring in" : `Bring in ${files(count)}`;
      send.disabled = !count;
    }
    async function bring() {
      try {
        // By name, so that nothing comes along which was not shown.
        const came = await Data.call(`${place}/apply`, { method: "POST", body: { with_back: Boolean(back?.box.checked), paths: isAll ? chosen() : null, anyway } });
        const { count, paths } = came.differs;
        const rest = count ? [make("p", "", `The folder is not the same as what was checked: ${files(count)} ${count === 1 ? "differs" : "differ"}. `, ...names(paths.map((path) => ({ path }))))] : [];
        const went = came.went_back;
        const also = went ? `, and ${files(went)} ${went === 1 ? "is again as it was" : "are again as they were"} at that step` : "";
        outcome(content, `${files(came.applied)} of the branch ${came.applied === 1 ? "is" : "are"} in the folder now${also}.`, came, ...rest);
        changed();
      } catch (error) {
        if (error.code === "changed_since") name(error.said.anyway);
        throw error;
      }
    }
    const [result] = resultOf(branch);
    const form = sheetForm([
      text("The files of the folder become as this branch made them. The files are saved as they are now first, so this can be undone."),
      ...(UNPROVEN[result] ? [make("p", "dbg-why is-failed", UNPROVEN[result])] : []), ...doubtsOf(branch),
      make("div", "dbg-back-files", ...rows.map(({ node }) => node)),
      ...(isAll ? [] : [text(`The first ${rows.length} of ${said.count.toLocaleString("en-US")}. All of them are brought in.`)]),
      ...(same ? [text(`${same} more ${same === 1 ? "file is" : "files are"} already the same in the folder.`)] : []),
      ...(back ? [make("div", "dbg-bring-back",
        make("p", "", `After that step the chat went on and changed ${files(said.back_count)} that this branch does not have. ${said.back_count === 1 ? "It goes" : "They go"} back, so that the folder is what was checked. `, ...names(said.back)), back.node)] : []),
    ], "Bring in", bring);
    name();
    content.replaceChildren(form);
  }

  globalThis.RecodeDebuggerBring = { open };
})();

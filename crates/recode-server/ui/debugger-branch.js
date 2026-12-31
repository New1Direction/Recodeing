"use strict";
// One branch of a chat in the debugger: what it was told, what came of it, whether a check has passed that, and what can be
// done with it now.
(() => {
  const Time = globalThis.RecodeDebuggerTime;
  const Words = globalThis.RecodeDebuggerWords;
  const Data = globalThis.RecodeDebuggerData;
  const { tagOf, hasEnded, isUnchecked, factsOf, noteOf, doubtsOf, AT_WORK, HALTED } = globalThis.RecodeDebuggerBranches;
  const { make, press, text, fold, section, facts, code, fileChange } = globalThis.RecodeDebuggerParts;

  /** What the check said, or that there was none. */
  function checkOf({ verdict, state }) {
    if (!verdict) return state === "done" ? [text("Nothing has checked what it made. What it says itself is not a proof.")] : [];
    const { state: result, command, exit, wall_ms: took, text: said, why } = verdict;
    const names = { passed: "The check passed", failed: "The check failed" };
    const how = [exit === null ? "" : `exit code ${exit}`, took === null ? "" : Time.duration(took * 1000)].filter(Boolean).join(", ");
    return [section(names[result] ?? "Nobody knows whether it is right", ...(why ? [text(why)] : []), make("p", "dbg-ran", make("code", "", command), how ? ` ${how}` : ""), ...(said ? [code(said)] : []))];
  }

  /** The page of a branch. It is drawn anew only where the branch has changed. */
  function page() {
    const head = make("header", "dbg-head");
    const rest = make("div", "dbg-rest");
    const changes = make("div", "");
    const node = make("div", "", head, rest, changes);
    let drawn = "";
    let isRead = false;

    async function readChanges(group, branch) {
      isRead = true;
      const place = `/branches/${encodeURIComponent(group.id)}/${branch.n}`;
      try {
        const { files, count } = await Data.call(`${place}/changes`);
        if (!count) return changes.replaceChildren(text("It changed no file."));
        const rows = files.map((file) => fileChange(file.path, noteOf(file), () => Data.call(`${place}/change?path=${encodeURIComponent(file.path)}`)));
        changes.replaceChildren(fold(Words.many(count, "changed file"), { key: "Changed files" }, make("div", "dbg-changes", ...rows), count > files.length ? text(`The first ${files.length} of them.`) : null));
      } catch (error) {
        changes.replaceChildren(text(`What it changed could not be read. ${error.message}`));
      }
      return undefined;
    }

    function show(seat, group, branch, does, refused) {
      const now = JSON.stringify([branch, refused]);
      if (now === drawn) return;
      drawn = now;
      const isBusy = AT_WORK.includes(branch.state) || branch.state === "waiting";
      const back = press("dbg-link", does.back, "All branches");
      const hadKeys = head.contains(document.activeElement);
      head.replaceChildren(
        make("nav", "dbg-chain", back),
        make("div", "dbg-head-line", make("h3", "", `${branch.n} ${branch.name}`), tagOf(branch), make("span", "dbg-room"),
          hasEnded(branch) && branch.files?.changed && press("button tiny", does.bring, "Bring into the folder…"),
          does.compare && press("button tiny", does.compare, "Compare…"),
          branch.take && press("button tiny", does.look, "Look at its steps"),
          isBusy && press("button tiny", does.stop, "Stop"),
          (HALTED.includes(branch.state) || branch.state === "failed") && press("button tiny", does.goOn, "Go on…")));
      if (hadKeys) back.focus();
      const wrong = [refused, branch.error].filter(Boolean).map((what) => make("p", "dbg-why is-failed", what));
      rest.replaceChildren(
        ...wrong, ...(isUnchecked(branch) && group.check ? [text("It is done but for the check.")] : []), ...(branch.kept ? [text(`Brought into the folder at ${Time.timeOfDay(branch.kept.at_ms * 1000, 60_000_000)}.`)] : []),
        facts(factsOf(branch).map(([name, value, isNothing, note]) => [name, isNothing === true ? "" : value, note])), ...checkOf(branch), ...doubtsOf(branch),
        section("What it was told", make("div", "dbg-said", make("p", "", branch.instruction))),
        ...(branch.said ? [section("What it says itself", make("div", "dbg-said", make("p", "", branch.said)))] : []),
      );
      if (!hasEnded(branch)) {
        isRead = false;
        changes.replaceChildren();
      } else if (!isRead && branch.files) void readChanges(group, branch);
    }
    return { node, show };
  }

  globalThis.RecodeDebuggerBranch = { page };
})();

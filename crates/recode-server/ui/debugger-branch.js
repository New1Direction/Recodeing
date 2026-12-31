"use strict";
// One branch of a chat in the debugger: what it was told, what came of it, whether a check has passed that, and what can be
// done with it now.
(() => {
  const Time = globalThis.RecodeDebuggerTime;
  const Words = globalThis.RecodeDebuggerWords;
  const Data = globalThis.RecodeDebuggerData;
  const { tagOf, hasEnded, isUnchecked, factsOf, noteOf, doubtsOf, AT_WORK, HALTED } = globalThis.RecodeDebuggerBranches;
  const { make, press, text, place, steady, fold, section, facts, code, fileChange } = globalThis.RecodeDebuggerParts;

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
    const part = steady();
    const back = press("dbg-link", () => does.back(), "All branches");
    const about = make("div", "dbg-head-line");
    const head = make("header", "dbg-head", make("nav", "dbg-chain", back), about);
    const rest = make("div", "dbg-rest");
    const changes = make("div", "");
    const node = make("div", "", head, rest, changes);
    /** What its buttons do now. */
    let does = {};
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

    /** The parts of `branch`, each with what it shows. One that is there for no more than its text is kept by that. */
    function partsOf(group, branch, refused) {
      const said = (name, what) => what && section(name, make("div", "dbg-said", make("p", "", what)));
      return [
        ...[refused, branch.error].map((what) => [what, () => what && make("p", "dbg-why is-failed", what)]),
        [isUnchecked(branch) && group.check, () => isUnchecked(branch) && group.check && text("It is done but for the check.")],
        [branch.kept, () => branch.kept && text(`Brought into the folder at ${Time.timeOfDay(branch.kept.at_ms * 1000, 60_000_000)}.`)],
        [factsOf(branch), () => facts(factsOf(branch).map(([name, value, isNothing, note]) => [name, isNothing === true ? "" : value, note]))],
        [[branch.verdict, branch.state], () => make("div", "", ...checkOf(branch))],
        [branch.files, () => make("div", "", ...doubtsOf(branch))],
        [branch.instruction, () => said("What it was told", branch.instruction)],
        [branch.said, () => said("What it says itself", branch.said)],
      ];
    }

    function show(group, branch, now, refused) {
      does = now;
      const isBusy = AT_WORK.includes(branch.state) || branch.state === "waiting";
      const buttons = [
        ["Bring into the folder…", "bring", hasEnded(branch) && branch.files?.changed],
        ["Compare…", "compare", does.compare],
        ["Look at its steps", "look", branch.take],
        ["Stop", "stop", isBusy],
        ["Go on…", "goOn", HALTED.includes(branch.state) || branch.state === "failed"],
      ].filter(([, , isThere]) => isThere);
      const held = head.contains(document.activeElement);
      const tag = tagOf(branch);
      const all = part("buttons", 0, () => make("div", "dbg-does"));
      place(all, buttons.map(([name, what]) => part(name, 0, () => press("button tiny", () => does[what](), name))));
      place(about, [
        part("name", [branch.n, branch.name], () => make("h3", "", `${branch.n} ${branch.name}`)),
        part("tag", [tag.className, tag.textContent], () => tag), part("room", 0, () => make("span", "dbg-room")), all,
      ]);
      if (held && !head.contains(document.activeElement)) back.focus();
      place(rest, partsOf(group, branch, refused).map(([shows, anew], at) => part(`part ${at}`, shows ?? null, () => anew() || null)).filter(Boolean));
      if (!hasEnded(branch)) {
        isRead = false;
        changes.replaceChildren();
      } else if (!isRead && branch.files) void readChanges(group, branch);
    }
    return { node, show };
  }

  globalThis.RecodeDebuggerBranch = { page };
})();

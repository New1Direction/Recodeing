"use strict";
// `/librarian`: where something is in this project, or what the files of another repository say to a question.
(() => {
  if (globalThis.RecodeLibrarian) return;
  const PLACES = 8;

  /** What asks about another repository: `owner/repo question`, or its address and a question. A file of this project does not. */
  function elsewhere(words) {
    const [, target, query] = /^(\S+)\s+([\s\S]+)$/.exec(words) ?? [];
    if (!target) return null;
    const isName = /^[\w.-]+\/[\w.-]+$/.test(target);
    if (isName && workspaceFilesList.some(({ path }) => path === target || path.startsWith(`${target}/`))) return null;
    return isName || /^(?:https|file):\/\//.test(target) ? { repo: target, query: query.trim() } : null;
  }

  function press(name, className, run) {
    const button = partOf("button", className, name);
    button.type = "button";
    button.addEventListener("click", run);
    return button;
  }

  /** One place that was found. Of this project it opens; one elsewhere can only be read here. */
  function place({ path, line, snippet }, repo) {
    const number = Number(line || 1);
    const name = `${path}, line ${number}`;
    const open = () => {
      switchView("files");
      void openEditorFile(path, false, number);
    };
    const quote = () => {
      const box = ui.prompt;
      box.value = `${repo ? `[${repo} ${path}:${number}]` : `@${path}:${number}`} ${box.value}`;
      box.dispatchEvent(new Event("input", { bubbles: true }));
      box.focus();
    };
    return partOf("li", "agent-report-item",
      partOf("div", "agent-report-head", repo ? textIn("strong", name) : press(name, "button quiet tiny", open), press("Put it in the message box", "button tiny", quote)),
      partOf("pre", "agent-report-code", snippet || ""));
  }

  /** Asks the server `words` and says in the chat what it found, or why it found nothing. */
  async function ask(words) {
    const here = stayHere();
    const other = elsewhere(words);
    const title = other?.repo ?? "This project";
    switchView("session");
    setStatus(other ? `Reading ${other.repo}…` : "Looking through the project…");
    let found = null;
    let wrong = "The dashboard did not answer.";
    try {
      const res = await fetch(other ? "/api/librarian/external" : "/api/agents/librarian", {
        method: "POST",
        credentials: "same-origin",
        headers: apiHeaders(true),
        body: JSON.stringify(other ?? { query: words }),
      });
      const data = await res.json().catch(() => ({}));
      if (res.ok) found = data;
      else wrong = data.message || data.error || "This could not be looked up.";
    } catch {
      // It says so below.
    }
    here(() => {
      if (found) {
        const read = [found.commit && `read at ${found.commit}`, Number.isFinite(found.files_indexed) && countFiles(found.files_indexed)].filter(Boolean).join(", ");
        const row = entry("assistant", title, read, found.summary || "Nothing was found.", "", { forkable: true });
        const places = (found.matches ?? []).slice(0, PLACES).map((one) => place(one, other?.repo));
        if (places.length > 0) row.querySelector(".entry-main").append(partOf("ul", "agent-report-list", ...places));
      } else {
        entry("warning", title, "", wrong);
      }
      setStatus(active ? "Working" : "Ready");
    });
  }

  globalThis.RecodeLibrarian = { ask };
})();

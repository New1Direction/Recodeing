"use strict";
// "Report a mistake" under a reply: a short form for what was wrong, kept with the project's corrections
// (corrections_api.rs). It loads when the button is first used. Nothing is sent to a model until the person types /investigate-mistakes.
(() => {
  const FORM = "correction-form";

  /** `deps`: `{ headers, reply, said }` from the dashboard. The server knows which conversation is open. */
  function open(row, deps) {
    const body = row.querySelector(".entry-body") || row;
    const known = body.querySelector(`.${FORM}`);
    if (known) {
      known.remove();
      return;
    }
    const form = document.createElement("form");
    form.className = FORM;
    Object.assign(form.style, { display: "flex", flexWrap: "wrap", alignItems: "center", gap: "8px", marginTop: "8px" });
    const note = document.createElement("textarea");
    note.className = "rebot-input";
    note.rows = 2;
    note.style.flex = "1 1 100%";
    note.maxLength = 1000;
    note.required = true;
    note.placeholder = "What was wrong with this reply?";
    note.setAttribute("aria-label", note.placeholder);
    const save = document.createElement("button");
    save.type = "submit";
    save.className = "button primary btn-xs";
    save.textContent = "Save";
    const cancel = document.createElement("button");
    cancel.type = "button";
    cancel.className = "button quiet btn-xs";
    cancel.textContent = "Cancel";
    cancel.addEventListener("click", () => form.remove());
    const status = document.createElement("span");
    status.setAttribute("role", "status");
    form.append(note, save, cancel, status);
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      if (!note.value.trim()) return;
      save.disabled = true;
      status.textContent = "";
      try {
        const response = await fetch("/api/corrections", {
          method: "POST",
          credentials: "same-origin",
          headers: deps.headers(),
          body: JSON.stringify({
            note: note.value,
            reply: deps.reply.slice(0, 1000) || undefined,
          }),
        });
        const answer = await response.json().catch(() => ({}));
        if (!response.ok) throw new Error(answer.message || `The dashboard answered ${response.status}.`);
        form.remove();
        deps.said("Mistake saved", answer.total > 1
          ? `${answer.total} saved in this project. Type /investigate-mistakes to look for a pattern.`
          : "Once there are more, /investigate-mistakes looks for a pattern.");
      } catch (error) {
        status.textContent = `Not saved. ${error.message}`;
        save.disabled = false;
      }
    });
    body.append(form);
    note.focus();
  }

  globalThis.RecodeCorrections = { open };
})();

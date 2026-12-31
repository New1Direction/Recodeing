"use strict";
// Comparing two models: both do the same task, each in its own copy of the project. The sheet shows what they made side by
// side, and brings the one that is kept into the project.
(() => {
  const token = () => {
    try { return sessionStorage.getItem("recode-session-token") || ""; } catch { return ""; }
  };

  async function api(method, path, body) {
    const headers = {};
    const tok = token();
    if (tok) headers.Authorization = `Bearer ${tok}`;
    if (body !== undefined) headers["Content-Type"] = "application/json";
    const res = await fetch(path, {
      method,
      credentials: "same-origin",
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw Object.assign(new Error(data.message || data.error || `HTTP ${res.status}`), { data });
    return data;
  }

  function make(tag, cls, text) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text !== undefined && text !== null) el.textContent = String(text);
    return el;
  }

  function btn(label, cls, onClick, title) {
    const b = make("button", cls || "button quiet btn-xs", label);
    b.type = "button";
    if (title) b.title = title;
    if (onClick) b.addEventListener("click", () => onClick(b));
    return b;
  }

  let poll = null;

  const count = (n, one) => `${n} ${one}${n === 1 ? "" : "s"}`;
  const letter = (variant) => variant.side.toUpperCase();
  const isAtWork = (bake) => [bake.variant_a, bake.variant_b].some((variant) => variant.status === "RUNNING");

  /** What came into the project, what did not, and how to undo it. */
  function keptSummary(name, done) {
    const { files_applied: written = 0, files_removed: removed = 0, not_applied: left, safety_checkpoint: copy } = done;
    const came = [written && `${count(written, "file")} written`, removed && `${count(removed, "file")} deleted`].filter(Boolean);
    const notes = [`${name} is in your project now: ${came.join(", ") || "your files had all that it changed already"}.`];
    if (left?.count) {
      const more = left.count - left.names.length;
      notes.push(`Not taken over: ${left.names.join(", ")}${more > 0 ? ` and ${more} more` : ""}.`);
    }
    if (copy) notes.push(`To undo this, go back to the checkpoint "${done.safety_label || copy}".`);
    return notes.join(" ");
  }

  /** `anyway` is what the server's answer called the files that the person changed as well. */
  async function keepVariant(bake, variant, view, anyway) {
    const name = letter(variant);
    try {
      view.say(keptSummary(name, await api("POST", `/api/bakeoff/${encodeURIComponent(bake.id)}/apply`, { winner: variant.side, anyway })));
    } catch (err) {
      if (!err.data?.applied) {
        const isAsked = err.data?.anyway;
        view.say(`${name} was not kept: ${err.message}`, ...(isAsked ? [btn("Replace them", "button btn-xs", async (b) => {
          b.disabled = true;
          await keepVariant(bake, variant, view, isAsked);
        }, "Your versions are saved in a checkpoint first.")] : []));
        return;
      }
      view.say(`${keptSummary(name, err.data)} That it was kept could not be noted: ${err.message}`);
    }
    globalThis.RecodeAppCreator?.reloadPreview?.();
    await refresh(bake.id, view);
  }

  function stateOf(variant) {
    if (variant.status === "RUNNING") return ["At work", "run"];
    if (variant.verified === true) return ["Its check passed", "ok"];
    if (variant.verified === false) return ["Its check failed", "bad"];
    return variant.status === "COMPLETED" ? ["Done", "ok"] : ["Did not finish", "bad"];
  }

  /** What a side made, as it can be seen: the page itself, or what the agent wrote last. */
  function stageOf(bake, variant) {
    if (variant.has_web_preview) {
      // It loads from the preview origin, like every live preview (ui/preview-origin.js).
      const path = `/api/bakeoff/${encodeURIComponent(bake.id)}/preview/${encodeURIComponent(variant.side)}/?t=${bake.created_unix}`;
      const target = globalThis.RecodePreviewOrigin.frameTarget(path, location, { hasSession: Boolean(token()) });
      if (target.error) return make("pre", "rc-bake-log", target.error);
      const frame = make("iframe", "rc-bake-iframe");
      frame.title = `What ${letter(variant)} made`;
      frame.setAttribute("sandbox", target.sandbox);
      frame.src = target.src;
      return frame;
    }
    const files = variant.files_changed || [];
    return make("pre", "rc-bake-log", variant.log_tail || variant.changes_unknown
      || (files.length > 0 ? files.join("\n") : variant.status === "RUNNING" ? "The agent is at work…" : "It changed nothing."));
  }

  function variantCard(bake, variant, view) {
    const [says, tone] = stateOf(variant);
    const facts = [count(variant.files_changed?.length || 0, "file"), `+${variant.insertions || 0} -${variant.deletions || 0}`];
    if (variant.duration_ms) facts.push(`${(variant.duration_ms / 1000).toFixed(1)} s`);
    const keep = btn(`Keep ${letter(variant)}`, "button btn-xs", async (b) => {
      b.disabled = true;
      await keepVariant(bake, variant, view);
      b.disabled = false;
    }, "Brings what it changed into your project");
    keep.disabled = variant.status === "RUNNING";
    const kept = bake.applied_winner === variant.side ? make("span", "rebot-card-meta", "In your project") : keep;
    const elsewhere = make("span", "rebot-card-meta", `It belongs to ${bake.project_path}. Open that folder to keep it.`);
    return partOf("div", "rc-bake-col",
      partOf("div", "rc-bake-col-head",
        partOf("div", "",
          make("strong", null, `${letter(variant)}: ${variant.spec?.label || "a model"}`),
          make("div", "rebot-card-meta", `${variant.changes_unknown ? "Git cannot tell what changed. Seen last: " : ""}${facts.join(", ")}`)),
        make("span", `bots-pill tone-${tone}`, says)),
      partOf("div", "rc-bake-stage", stageOf(bake, variant)),
      partOf("div", "rc-bake-col-foot", bake.is_of_open_project === false ? elsewhere : kept,
        btn("See the changes", "button quiet btn-xs", () => {
          closeSheet();
          void openChangesModal("steps", { range: `HEAD..${variant.branch}` });
        })));
  }

  /** Shows a comparison, and looks again while one of the two is at work. */
  async function refresh(id, view) {
    clearTimeout(poll);
    view.id = id;
    const isShown = () => view.id === id && view.grid.isConnected !== false && document.body.contains(view.grid);
    try {
      const { bakeoff: bake } = await api("GET", `/api/bakeoff/${encodeURIComponent(id)}`);
      if (!isShown() || !bake) return;
      if (view.isStale) view.say();
      view.isStale = false;
      // A preview would begin again each time it is drawn, so only what changed is.
      view.note.textContent = bake.note || "";
      view.note.hidden = !bake.note;
      const now = JSON.stringify([bake.variant_a, bake.variant_b, bake.applied_winner, bake.is_of_open_project], (key, value) => (key === "log_tail" ? undefined : value));
      if (view.drawn !== now) view.grid.replaceChildren(variantCard(bake, bake.variant_a, view), variantCard(bake, bake.variant_b, view));
      view.drawn = now;
      if (!isAtWork(bake)) return;
    } catch (err) {
      if (!isShown()) return;
      view.isStale = true;
      view.say(`The two cannot be read now: ${err.message}`);
    }
    poll = setTimeout(() => void refresh(id, view), 1800);
  }

  /** A model that is connected, or the one of this chat. `other` picks another one than the chat has. */
  function modelField(other) {
    const field = choiceField([]);
    populateRoutingSelect(field, providersState?.models, "", "", "The model of this chat");
    if (!other || !providersState) return field;
    const own = `${providersState.orchestrator_provider}::${providersState.orchestrator_model}`;
    const second = Array.from(field.querySelectorAll("option")).find((option) => option.value && option.value !== own);
    if (second) field.value = second.value;
    return field;
  }

  /** One side as the server wants it. */
  function sideOf(model, more) {
    const chosen = Array.from(model.querySelectorAll("option")).find((option) => option.value === model.value);
    const [provider, ...name] = model.value.split("::");
    return { label: chosen?.textContent || "A model", style_hint: more.value.trim(), ...(model.value ? { provider, model: name.join("::") } : {}) };
  }

  async function openModal(task = "") {
    if (!providersState) await loadProviders();
    const what = textField({ rows: 2, required: true, value: task || document.getElementById("prompt")?.value?.trim() || "", placeholder: "Make the start page load faster" });
    const [a, b] = [modelField(false), modelField(true)];
    const [moreA, moreB] = [textField({ placeholder: "Keep it calm" }), textField({ placeholder: "Make it bold" })];
    const says = make("p", "rc-bake-says");
    says.setAttribute("aria-live", "polite");
    says.hidden = true;
    const view = {
      id: null, drawn: "", isStale: false,
      grid: make("div", "rc-bake-grid"),
      /** What is in neither of the two copies. */
      note: Object.assign(make("p", "rebot-card-meta"), { hidden: true }),
      say(...what) {
        says.replaceChildren(...what);
        says.hidden = what.length === 0;
      },
    };
    const form = sheetForm([
      make("p", null, "Both do the same task, each in its own copy of the project. Then you see what they made, and keep one."),
      sheetField("Task", what),
      partOf("div", "orch-field-pair", sheetField("Model A", a), sheetField("Model B", b)),
      partOf("div", "orch-field-pair", sheetField("Only for A (optional)", moreA), sheetField("Only for B (optional)", moreB)),
    ], "Compare", async () => {
      view.say();
      const { bakeoff } = await api("POST", "/api/bakeoff", { prompt: what.value.trim(), variant_a: sideOf(a, moreA), variant_b: sideOf(b, moreB) });
      await refresh(bakeoff.id, view);
    });
    openSheet("Compare two models", partOf("div", "sheet-form", form, says, view.note, view.grid), { wide: true, onClose: () => clearTimeout(poll) });

    // The newest one of the open project, or else of any, unless one was started meanwhile.
    try {
      const listed = (await api("GET", "/api/bakeoff")).bakeoffs || [];
      const newest = listed.find((bake) => bake.is_of_open_project !== false) || listed[0];
      if (newest && !view.id) await refresh(newest.id, view);
    } catch (err) {
      view.say(`Earlier comparisons cannot be shown: ${err.message}`);
    }
  }

  function mountTopbarButton() {
    const actions = document.querySelector(".topbar .top-actions");
    if (!actions || document.getElementById("rc-bakeoff-trigger")) return;
    const b = btn("Compare two models", "button quiet theme-trigger", () => void openModal(), "Two models do the same task, and you keep one result");
    globalThis.rcSetIconText?.(b, "split", "Compare two models", 13);
    b.id = "rc-bakeoff-trigger";
    actions.insertBefore(b, document.getElementById("app-new-trigger")?.nextSibling || actions.firstChild);
  }

  function boot() {
    mountTopbarButton();
    globalThis.RecodeBakeoff = { openModal };
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else boot();
})();

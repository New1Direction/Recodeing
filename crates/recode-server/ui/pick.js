"use strict";

// Restyle one part of the page: ⌥-click any part of it (or use the palette) to see the rules
// that style it, each with its file and line, and set their values exactly. Changes show at once
// on the rule itself, so what you see is what saving will do. Save writes them:
//   - with live UI on, into that rule in the source file (POST /api/live-ui/css);
//   - otherwise, as your saved styles, kept with your appearance settings.
// "Ask the agent" puts the exact rule, values and your unsaved edits in the message box, for
// when a change is more than values.
//
// Limits: only the properties in pick-css.js's EDITABLE list get controls, and only rules in the
// page's own stylesheets can be picked. A value set on an element by script, or by an
// !important rule elsewhere, wins over the rule; the panel says so instead of hiding it.

(() => {
  const css = globalThis.RecodePickCss;
  if (!css || typeof document === "undefined") return;

  const PATH_PREFIX = "crates/recode-server/ui/";
  const MAX_ASK_DECLARATIONS = 12;
  const LABEL_ROOM_PX = 24; // closer to the top than this, the outline's label goes below it

  const sources = new Map(); // file -> { href, rules, cssom: Map("key|nth" -> CSSStyleRule) }
  const pending = new Map(); // property -> value, for the selected rule, not saved yet
  const history = []; // saved changes, newest last
  let snapshot = null; // { cssom, cssText } of the selected rule before any preview
  let picking = false;
  let target = null;
  let matched = [];
  let selected = null;
  let panel = null;
  let box = null;
  let appliedOverrides = { json: "[]", restore: [] };

  const isLive = () => document.documentElement.dataset.liveUi === "on";
  const fileOf = (href) => new URL(href, location.href).pathname.replace(/^\//, "");

  function element(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function button(label, onClick, className = "button btn-xs") {
    const node = element("button", className, label);
    node.type = "button";
    node.addEventListener("click", onClick);
    return node;
  }

  // ---- the page's stylesheets ---------------------------------------------------------------

  function pageSheets() {
    return [...document.styleSheets]
      .filter((sheet) => sheet.href && new URL(sheet.href).origin === location.origin)
      .map((sheet) => ({ sheet, file: fileOf(sheet.href) }))
      .filter((entry) => css.isEditableFile(entry.file));
  }

  /** CSSOM style rules by selector key and occurrence, the same numbering parseCss gives. */
  function cssomRules(sheet) {
    const byKey = new Map();
    const counts = new Map();
    const walk = (list) => {
      for (const rule of list) {
        if (rule instanceof CSSStyleRule) {
          const key = css.selectorKey(rule.selectorText);
          const nth = counts.get(key) || 0;
          counts.set(key, nth + 1);
          byKey.set(`${key}|${nth}`, rule);
        } else if (rule.cssRules && !(rule instanceof CSSKeyframesRule)) {
          walk(rule.cssRules);
        }
      }
    };
    try {
      walk(sheet.cssRules);
    } catch (error) {
      console.warn("Pick and Set could not read a stylesheet's rules:", error);
    }
    return byKey;
  }

  async function loadSources() {
    const failed = [];
    for (const { sheet, file } of pageSheets()) {
      if (sources.get(file)?.href === sheet.href) continue;
      try {
        const response = await fetch(new URL(sheet.href).pathname + new URL(sheet.href).search, { credentials: "same-origin" });
        if (!response.ok) throw new Error(`HTTP ${response.status}`);
        sources.set(file, { href: sheet.href, rules: css.parseCss(await response.text()), cssom: cssomRules(sheet) });
      } catch (error) {
        failed.push(`${file} (${error.message})`);
      }
    }
    return failed;
  }

  function conditionsHold(conditions) {
    return conditions.every((condition) => {
      const [, kind, rest] = /^@(\w+)\s*(.*)$/.exec(condition) || [];
      try {
        if (kind === "media") return window.matchMedia(rest).matches;
        if (kind === "supports") return CSS.supports(rest);
      } catch {
        return false;
      }
      return true; // @container and @layer: shown, and marked when it is a container query
    });
  }

  function matches(node, selector) {
    try {
      return node.matches(selector);
    } catch {
      return false;
    }
  }

  /** Every rule in the page's stylesheets that styles `node` now, weakest first. */
  function matchRules(node) {
    const found = [];
    // Files in the order the page loads them, which is their order in the cascade.
    pageSheets().forEach(({ file }, fileIndex) => {
      if (!sources.has(file)) return;
      const { rules, cssom } = sources.get(file);
      rules.forEach((rule, ruleIndex) => {
        if (!conditionsHold(rule.conditions)) return;
        const hits = css.splitList(rule.selector).filter((part) => matches(node, part));
        if (!hits.length) return;
        const specificity = css.strongest(hits.map(css.specificity));
        const live = cssom.get(`${css.selectorKey(rule.selector)}|${rule.nth}`) || null;
        const container = rule.conditions.some((condition) => condition.startsWith("@container"));
        found.push({ rule, file, fileIndex, ruleIndex, specificity, cssom: live, container });
      });
    });
    const rank = (entry) => ({ important: false, specificity: entry.specificity, order: [entry.fileIndex, entry.ruleIndex, 0] });
    return found.sort((left, right) => css.cascadeCompare(rank(left), rank(right)));
  }

  /** True when `winner` beats a declaration of the same property in the selected rule. */
  function beatsSelected(winner, property) {
    if (!selected || winner.entry === selected) return false;
    const own = selected.rule.declarations.filter((declaration) => declaration.property === property).pop();
    const mine = { important: Boolean(own?.important), specificity: selected.specificity, order: [selected.fileIndex, selected.ruleIndex, Number.MAX_SAFE_INTEGER] };
    return css.cascadeCompare(winner, mine) > 0;
  }

  /** The declarations that set `property` on the picked element, weakest first. */
  function declarationsOf(property) {
    const list = [];
    for (const entry of matched) {
      entry.rule.declarations.forEach((declaration, index) => {
        if (!css.sets(property, declaration.property)) return;
        list.push({ entry, declaration, important: declaration.important, specificity: entry.specificity, order: [entry.fileIndex, entry.ruleIndex, index] });
      });
    }
    return list.sort(css.cascadeCompare);
  }

  const where = (entry, line = entry.rule.line) => `${entry.file}:${line}`;

  // ---- previews on the selected rule ----------------------------------------------------------

  function showPending() {
    if (!selected?.cssom || !snapshot) return;
    selected.cssom.style.cssText = snapshot.cssText;
    for (const [property, value] of pending) {
      selected.cssom.style.setProperty(property, value, selected.cssom.style.getPropertyPriority(property));
    }
    placeBox();
  }

  function dropPending() {
    if (snapshot?.cssom) snapshot.cssom.style.cssText = snapshot.cssText;
    pending.clear();
    snapshot = null;
  }

  function setPending(property, value) {
    if (!selected?.cssom) return;
    if (!snapshot) snapshot = { cssom: selected.cssom, cssText: selected.cssom.style.cssText };
    if (value === null) pending.delete(property);
    else pending.set(property, value);
    showPending();
  }

  // ---- saved styles (overrides) -------------------------------------------------------------

  /** Puts the saved styles on their rules. Returns the ones whose rule is not in this page. */
  function applyOverrides(list, force = false) {
    const json = JSON.stringify(list || []);
    if (!force && json === appliedOverrides.json) return appliedOverrides.missing || [];
    for (const { rule, cssText } of appliedOverrides.restore) rule.style.cssText = cssText;
    const restore = [];
    const missing = [];
    const sheets = new Map(pageSheets().map((entry) => [entry.file, entry.sheet]));
    const cssomByFile = new Map();
    for (const entry of list || []) {
      const sheet = sheets.get(entry.file);
      if (sheet && !cssomByFile.has(entry.file)) cssomByFile.set(entry.file, cssomRules(sheet));
      const rule = cssomByFile.get(entry.file)?.get(`${css.selectorKey(entry.selector)}|${entry.nth}`);
      if (!rule || !CSS.supports(entry.property, entry.value)) {
        missing.push(entry);
        continue;
      }
      if (!restore.some((saved) => saved.rule === rule)) restore.push({ rule, cssText: rule.style.cssText });
      rule.style.setProperty(entry.property, entry.value, rule.style.getPropertyPriority(entry.property));
    }
    appliedOverrides = { json, restore, missing };
    return missing;
  }

  const studio = () => globalThis.RecodeMaterialStudio?.current || null;
  const savedStyles = () => studio()?.getState().styleOverrides || [];

  function setSavedStyles(next) {
    const controller = studio();
    if (!controller) return false;
    return controller.setState({ ...controller.getState(), styleOverrides: next });
  }

  // ---- saving ---------------------------------------------------------------------------------

  async function postEdit(file, rule, changes) {
    const response = await fetch("/api/live-ui/css", {
      method: "POST",
      credentials: "same-origin",
      headers: globalThis.apiHeaders ? globalThis.apiHeaders(true) : { "content-type": "application/json" },
      body: JSON.stringify({ file, line: rule.line, selector: rule.selector, changes }),
    });
    const data = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(data.message || data.error || `HTTP ${response.status}`);
    return data;
  }

  /** Swaps a stylesheet for a fresh copy from the server and waits for it. */
  function reloadSheet(file) {
    const link = [...document.querySelectorAll('link[rel="stylesheet"]')].find((node) => fileOf(node.href) === file);
    if (!link) return Promise.resolve();
    return new Promise((resolve) => {
      const fresh = link.cloneNode();
      fresh.href = `/${file}?v=${Date.now()}`;
      fresh.addEventListener("load", () => {
        link.remove();
        resolve();
      });
      fresh.addEventListener("error", () => {
        fresh.remove();
        resolve();
      });
      link.after(fresh);
    });
  }

  async function refreshAfterSave(file, ruleRef) {
    snapshot = null; // the previews lived on the old copy of the sheet
    pending.clear();
    await reloadSheet(file);
    sources.delete(file);
    applyOverrides(savedStyles(), true);
    await inspect(target, ruleRef);
  }

  async function saveToSource() {
    const entry = selected;
    const changes = [...pending].map(([property, value]) => ({ property, expected: ownValue(entry, property), value }));
    say(`Saving to ${where(entry)}…`);
    try {
      await postEdit(entry.file, entry.rule, changes);
    } catch (error) {
      say(`Not saved. ${error.message}`, "error");
      return;
    }
    history.push({ kind: "source", file: entry.file, rule: entry.rule, changes });
    await refreshAfterSave(entry.file, refOf(entry));
    say(`Saved to ${PATH_PREFIX}${entry.file}.`);
  }

  function saveAsMine() {
    const entry = selected;
    const before = savedStyles();
    const added = [...pending].map(([property, value]) => ({ file: entry.file, selector: entry.rule.selector, nth: entry.rule.nth, property, value }));
    dropPending();
    if (!setSavedStyles([...before, ...added])) {
      say("Not saved. There are no appearance settings here to keep it in.", "error");
      return;
    }
    history.push({ kind: "mine", before });
    render();
    say("Saved as your style. It is kept with your appearance settings.");
  }

  async function undo() {
    const last = history.pop();
    if (!last) return;
    if (last.kind === "mine") {
      setSavedStyles(last.before);
      render();
      say("Undone.");
      return;
    }
    const inverse = [...last.changes].reverse().map((change) => ({ property: change.property, expected: change.value, value: change.expected }));
    // Lines move when other rules change, so the rule is found again by selector and order.
    const key = css.selectorKey(last.rule.selector);
    const current = sources.get(last.file)?.rules.find((rule) => css.selectorKey(rule.selector) === key && rule.nth === last.rule.nth) || last.rule;
    try {
      await postEdit(last.file, current, inverse);
    } catch (error) {
      history.push(last);
      say(`Not undone. ${error.message}`, "error");
      return;
    }
    await refreshAfterSave(last.file, { file: last.file, key: css.selectorKey(last.rule.selector), nth: last.rule.nth });
    say(`Undone in ${PATH_PREFIX}${last.file}.`);
  }

  function removeSaved(entry) {
    dropPending();
    const before = savedStyles();
    const key = css.overrideKey(entry);
    setSavedStyles(before.filter((saved) => css.overrideKey(saved) !== key));
    history.push({ kind: "mine", before });
    render();
  }

  // ---- asking the agent, with the exact target ----------------------------------------------

  function ownValue(entry, property) {
    const own = entry.rule.declarations.filter((declaration) => declaration.property === property).pop();
    return own ? own.value : null;
  }

  function askText() {
    const entry = selected;
    const shown = entry.rule.declarations.slice(0, MAX_ASK_DECLARATIONS).map((d) => `${d.property}: ${d.value}${d.important ? " !important" : ""}`);
    const count = countOf(entry);
    const lines = [
      `In ${PATH_PREFIX}${entry.file}, the rule at line ${entry.rule.line}: \`${entry.rule.selector}\``,
      `It styles ${count === null ? "an unknown number of" : count} element${count === 1 ? "" : "s"}; I picked \`${css.describe(target)}\`.`,
      `Its declarations: ${shown.join("; ") || "none"}.`,
    ];
    if (pending.size) lines.push(`My unsaved edits: ${[...pending].map(([p, v]) => `${p} → ${v}`).join("; ")}.`);
    lines.push("What I want: ");
    return lines.join("\n");
  }

  function ask() {
    const prompt = document.getElementById("prompt");
    if (!prompt) return;
    globalThis.switchView?.("session");
    const text = askText();
    prompt.value = prompt.value.trim() ? `${text}\n\n${prompt.value}` : text;
    prompt.dispatchEvent(new Event("input", { bubbles: true }));
    prompt.focus();
    prompt.setSelectionRange(text.length, text.length);
    say("The rule and its values are in the message box. Write what you want, then send it.");
  }

  // ---- picking ------------------------------------------------------------------------------

  const inPanel = (node) => Boolean(panel && node instanceof Node && panel.contains(node));

  function placeBox(node = target) {
    if (!box) {
      box = element("div", "pick-box");
      box.append(element("span", "pick-box-label"));
      document.body.append(box);
    }
    if (!node || !node.isConnected) {
      box.hidden = true;
      return;
    }
    const rect = node.getBoundingClientRect();
    box.hidden = false;
    Object.assign(box.style, { left: `${rect.left}px`, top: `${rect.top}px`, width: `${rect.width}px`, height: `${rect.height}px` });
    box.firstChild.textContent = `${css.describe(node)}  ${Math.round(rect.width)}×${Math.round(rect.height)}`;
    box.classList.toggle("is-label-below", rect.top < LABEL_ROOM_PX);
    box.classList.toggle("is-hovering", picking);
  }

  function onPointerMove(event) {
    if (picking && !inPanel(event.target)) placeBox(event.target);
  }

  function swallow(event) {
    const altPick = event.altKey && event.button === 0 && !inPanel(event.target);
    if (!picking && !altPick) return;
    if (inPanel(event.target)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    if (event.type === "click") {
      picking = false;
      document.documentElement.classList.remove("is-picking");
      void inspect(event.target);
    }
  }

  function onKey(event) {
    if (event.key !== "Escape") return;
    if (picking) {
      picking = false;
      document.documentElement.classList.remove("is-picking");
      placeBox();
      event.preventDefault();
      event.stopPropagation();
    } else if (panel && !panel.hidden && (inPanel(document.activeElement) || !document.activeElement || document.activeElement === document.body)) {
      close();
      event.preventDefault();
      event.stopPropagation();
    }
  }

  function start() {
    picking = true;
    document.documentElement.classList.add("is-picking");
    say("Click the part of the page that you want to change. Esc ends it.");
  }

  function close() {
    dropPending();
    picking = false;
    document.documentElement.classList.remove("is-picking");
    target = null;
    if (panel) panel.hidden = true;
    if (box) box.hidden = true;
  }

  const refOf = (entry) => ({ file: entry.file, key: css.selectorKey(entry.rule.selector), nth: entry.rule.nth });

  async function inspect(node, ruleRef = null) {
    if (!(node instanceof Element)) return;
    if (pending.size && selected) say(`What you changed in ${where(selected)} was not saved, and is gone.`);
    dropPending();
    target = node;
    ensurePanel();
    panel.hidden = false;
    const failed = await loadSources();
    matched = matchRules(node);
    const wanted = ruleRef && matched.find((entry) => entry.file === ruleRef.file && css.selectorKey(entry.rule.selector) === ruleRef.key && entry.rule.nth === ruleRef.nth);
    selected = wanted || matched.filter((entry) => entry.cssom).pop() || matched[matched.length - 1] || null;
    render();
    placeBox();
    if (failed.length) say(`${failed.join(", ")} could not be read, so its rules are not shown.`, "error");
  }

  // ---- the panel ----------------------------------------------------------------------------

  let refs = {};

  function say(message, tone) {
    ensurePanel();
    refs.status.textContent = message;
    refs.status.dataset.tone = tone || "";
  }

  function countOf(entry) {
    try {
      return document.querySelectorAll(entry.rule.selector).length;
    } catch {
      return null;
    }
  }

  function ensurePanel() {
    if (panel) return;
    panel = element("aside", "pick-panel");
    panel.setAttribute("role", "dialog");
    panel.setAttribute("aria-label", "Restyle one part of the page");
    panel.hidden = true;
    const head = element("header", "pick-head");
    const title = element("strong", "", "Restyle one part of the page");
    refs.target = element("code", "pick-target");
    const parent = button("One level up", () => target?.parentElement && target.parentElement !== document.documentElement && void inspect(target.parentElement));
    parent.title = "The part that this one is in";
    const again = button("Pick another", start);
    again.title = "Or hold ⌥ and click it";
    const shut = button("✕", close, "button icon-btn");
    shut.setAttribute("aria-label", "Close");
    head.append(title, refs.target, parent, again, shut);

    const ruleRow = element("label", "pick-rule-row");
    refs.rule = element("select", "pick-rule");
    refs.rule.addEventListener("change", () => {
      if (pending.size) say(`What you changed in ${where(selected)} was not saved, and is gone.`);
      dropPending();
      selected = matched[Number(refs.rule.value)] || null;
      render();
    });
    ruleRow.append(element("span", "", "Rule"), refs.rule);
    refs.ruleNote = element("p", "pick-rule-note");
    refs.rows = element("div", "pick-rows");

    const foot = element("footer", "pick-foot");
    refs.save = button("Save", () => (isLive() ? void saveToSource() : saveAsMine()), "button primary btn-xs");
    refs.revert = button("Drop changes", () => {
      dropPending();
      render();
      say("What was not saved is gone.");
    });
    refs.undo = button("Undo last save", () => void undo());
    refs.ask = button("Ask the agent", ask);
    refs.ask.title = "Puts this rule, its values and what you changed into the message box";
    foot.append(refs.save, refs.revert, refs.undo, refs.ask);
    refs.status = element("p", "pick-status");
    refs.status.setAttribute("aria-live", "polite");
    refs.saved = element("details", "pick-saved");
    refs.savedSummary = element("summary");
    refs.savedList = element("ul");
    refs.saved.append(refs.savedSummary, refs.savedList);
    panel.append(head, ruleRow, refs.ruleNote, refs.rows, foot, refs.status, refs.saved);
    document.body.append(panel);
  }

  function ruleLabel(entry) {
    const count = countOf(entry);
    return `${where(entry)}  ${entry.rule.selector}${count === null ? "" : `  (${count})`}`;
  }

  function noteFor(property, own) {
    const computed = target?.isConnected ? getComputedStyle(target).getPropertyValue(property).trim() : "";
    const winner = declarationsOf(property).pop();
    const parts = [];
    if (own !== null) parts.push("in this rule");
    else parts.push(`now ${computed || "unknown"}${winner ? ` from ${where(winner.entry, winner.declaration.line)}` : ", from the parts around it or by default"}`);
    if (winner && (own !== null || pending.has(property)) && beatsSelected(winner, property)) {
      parts.push(`has no effect: ${where(winner.entry, winner.declaration.line)} wins`);
    }
    if (target?.style.getPropertyValue(property)) parts.push("a script sets it on this part");
    const saved = savedStyles().find((entry) => entry.property === property && entry.file === selected.file && css.selectorKey(entry.selector) === css.selectorKey(selected.rule.selector) && entry.nth === selected.rule.nth);
    if (saved) parts.push(`you saved ${saved.value}`);
    if (pending.has(property)) parts.push("not saved yet");
    const warn = parts.some((part) => part.startsWith("has no effect") || part.startsWith("a script"));
    return { text: parts.join(", "), warn, computed };
  }

  function valueChanged(property, input) {
    const value = input.value.trim();
    const own = ownValue(selected, property);
    if (!value || value === own) {
      input.removeAttribute("aria-invalid");
      setPending(property, null);
      refreshNotes();
      return;
    }
    const ok = css.isSafeValue(value) && CSS.supports(property, value);
    input.setAttribute("aria-invalid", ok ? "false" : "true");
    if (!ok) {
      say(`"${value}" is not a value for ${property}.`, "error");
      return;
    }
    setPending(property, value);
    refreshNotes();
  }

  function stepFor(kind, event) {
    if (kind === "weight") return 100;
    if (kind === "opacity") return event.shiftKey ? 0.1 : 0.01;
    if (event.shiftKey) return 10;
    return event.altKey ? 0.1 : 1;
  }

  function row({ property, kind }) {
    const own = ownValue(selected, property);
    const line = element("div", "pick-row");
    line.dataset.property = property;
    const id = `pick-${property}`;
    const name = element("label", "pick-name", property);
    name.htmlFor = id;
    const input = element("input", "pick-value");
    input.id = id;
    input.spellcheck = false;
    input.autocomplete = "off";
    input.value = pending.get(property) ?? own ?? "";
    const note = element("span", "pick-note");
    const info = noteFor(property, own);
    input.placeholder = info.computed;
    const controls = element("div", "pick-controls");
    if (kind === "color") {
      const swatch = element("input", "pick-swatch");
      swatch.type = "color";
      swatch.value = css.toHex(info.computed) || "#000000";
      swatch.setAttribute("aria-label", `${property} colour`);
      swatch.addEventListener("input", () => {
        input.value = swatch.value;
        valueChanged(property, input);
      });
      // A typed colour moves the swatch too, when it is one the swatch can show.
      input.addEventListener("input", () => {
        const hex = css.toHex(input.value);
        if (hex) swatch.value = hex;
      });
      controls.append(swatch);
    }
    if (kind === "opacity") {
      const slider = element("input", "pick-slider");
      slider.type = "range";
      Object.assign(slider, { min: "0", max: "1", step: "0.01" });
      slider.value = String(Number(info.computed) || 1);
      slider.setAttribute("aria-label", "opacity");
      slider.addEventListener("input", () => {
        input.value = slider.value;
        valueChanged(property, input);
      });
      controls.append(slider);
    }
    input.addEventListener("input", () => valueChanged(property, input));
    input.addEventListener("keydown", (event) => {
      if ((event.key !== "ArrowUp" && event.key !== "ArrowDown") || kind === "color") return;
      const base = input.value.trim() || info.computed;
      const caret = input.value.trim() ? input.selectionStart ?? base.length : base.length;
      const next = css.nudge(base, caret, (event.key === "ArrowUp" ? 1 : -1) * stepFor(kind, event));
      if (!next) return;
      event.preventDefault();
      input.value = next.value;
      input.setSelectionRange(next.caret, next.caret);
      valueChanged(property, input);
    });
    controls.append(input);
    note.textContent = info.text;
    note.classList.toggle("is-warning", info.warn);
    line.append(name, controls, note);
    return line;
  }

  function refreshNotes() {
    for (const line of refs.rows.querySelectorAll(".pick-row")) {
      const property = line.dataset.property;
      const info = noteFor(property, ownValue(selected, property));
      const note = line.querySelector(".pick-note");
      note.textContent = info.text;
      note.classList.toggle("is-warning", info.warn);
    }
    syncButtons();
  }

  function syncButtons() {
    const canEdit = Boolean(selected?.cssom);
    refs.save.disabled = !canEdit || pending.size === 0;
    refs.save.textContent = isLive() && selected ? `Save to ${where(selected)}` : "Save as my style";
    refs.revert.disabled = pending.size === 0;
    refs.undo.disabled = history.length === 0;
    refs.ask.disabled = !selected;
  }

  function renderSaved() {
    const saved = savedStyles();
    const missing = applyOverrides(saved);
    refs.saved.hidden = saved.length === 0;
    refs.savedSummary.textContent = `Your saved styles (${saved.length})`;
    refs.savedList.replaceChildren(
      ...saved.map((entry) => {
        const item = element("li");
        const gone = missing.includes(entry);
        item.append(
          element("code", "", `${entry.file} ${entry.selector} { ${entry.property}: ${entry.value} }`),
          gone ? element("span", "pick-note is-warning", "this version has no such rule") : "",
          button("Remove", () => removeSaved(entry)),
        );
        return item;
      }),
    );
  }

  function render() {
    ensurePanel();
    refs.target.textContent = target ? css.describe(target) : "";
    refs.target.title = refs.target.textContent;
    refs.rule.replaceChildren(...matched.map((entry, index) => new Option(ruleLabel(entry), String(index))));
    refs.rule.disabled = matched.length === 0;
    if (selected) refs.rule.value = String(matched.indexOf(selected));
    if (!selected) {
      refs.ruleNote.textContent = "No rule of the page is about this part. Go one level up, or ask the agent.";
      refs.rows.replaceChildren();
    } else {
      const notes = [];
      if (!selected.cssom) notes.push("The browser did not keep this rule, so it cannot be changed here.");
      if (selected.container) notes.push("This rule may not apply at every size (it is in a container query).");
      refs.ruleNote.textContent = notes.join(" ") || `${isLive() ? "Live UI is on, so this is saved into the source file." : "This is saved as your own style, with your appearance settings."}`;
      refs.rows.replaceChildren(...css.EDITABLE.map(row));
      for (const input of refs.rows.querySelectorAll("input")) input.disabled = !selected.cssom;
    }
    renderSaved();
    syncButtons();
  }

  // ---- wiring -------------------------------------------------------------------------------

  for (const type of ["pointerdown", "mousedown", "mouseup", "click"]) window.addEventListener(type, swallow, true);
  window.addEventListener("pointermove", onPointerMove, true);
  window.addEventListener("keydown", onKey, true);
  // The outline follows the picked element; nothing is done while Pick and Set is not in use.
  const follow = () => {
    if (target || picking) placeBox();
  };
  window.addEventListener("scroll", follow, true);
  window.addEventListener("resize", follow);

  globalThis.RecodePick = {
    start,
    close,
    inspect,
    /** Called with every appearance state the page shows. */
    render: (state) => {
      const list = state?.styleOverrides || [];
      if (JSON.stringify(list) === appliedOverrides.json) return;
      dropPending(); // a preview sits on top of the saved styles it was taken with
      applyOverrides(list);
      if (panel && !panel.hidden) render();
    },
  };
})();

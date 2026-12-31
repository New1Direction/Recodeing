// A sheet: a question that needs more room than a menu. Every part of the page opens its sheets here, so all of them look
// alike, close in the same ways, and say in the same place what went wrong.

let openedSheet = null;

function partOf(tag, className, ...content) {
  const part = document.createElement(tag);
  part.className = className;
  part.append(...content);
  return part;
}

/** Opens `content` under `title`, in place of a sheet that is open. `wide` has room for two things side by side. */
function openSheet(title, content, { wide = false, onClose = null } = {}) {
  closeSheet();
  const closing = partOf("button", "button icon-btn", "✕");
  closing.type = "button";
  closing.title = "Close";
  closing.setAttribute("aria-label", "Close");
  closing.addEventListener("click", closeSheet);
  const card = partOf("section", wide ? "sheet-card is-wide" : "sheet-card", partOf("div", "sheet-head", textIn("h2", title), closing), content);
  card.setAttribute("role", "dialog");
  card.setAttribute("aria-modal", "true");
  card.setAttribute("aria-label", title);
  card.tabIndex = -1;
  const sheet = partOf("div", "sheet", card);
  // Marking the text of a field may end beside the sheet: only a press that begins there closes it.
  let isBeside = false;
  sheet.addEventListener("pointerdown", (event) => { isBeside = event.target === sheet; });
  sheet.addEventListener("click", (event) => { if (isBeside && event.target === sheet) closeSheet(); });
  openedSheet = { sheet, onClose, cameFrom: document.activeElement };
  document.body.append(sheet);
  reachBehind(false);
  card.focus();
  startInSheet();
}

/** Nothing behind a sheet can be reached, also not with the Tab key: the page, and the changes beside it. */
function reachBehind(canBe) {
  for (const behind of [appShell, ui["changes-modal"]]) if (behind) behind.inert = !canBe;
}

/** The first field is ready to write in, unless the person went on already. A sheet that loads its fields asks again. */
function startInSheet() {
  const card = openedSheet?.sheet.firstElementChild;
  if (card && document.activeElement === card) card.querySelector("input, textarea, select")?.focus();
}

function closeSheet() {
  if (!openedSheet) return;
  const { sheet, onClose, cameFrom } = openedSheet;
  openedSheet = null;
  const hadFocus = sheet.contains(document.activeElement);
  sheet.remove();
  reachBehind(true);
  if (hadFocus) cameFrom?.focus?.();
  onClose?.();
}

/** A field to write in: one line, or a box of `rows` lines. */
function textField({ rows = 0, ...more } = {}) {
  const field = partOf(rows > 0 ? "textarea" : "input", "field-input");
  return Object.assign(field, rows > 0 ? { rows } : { type: "text" }, more);
}

/** A field with a few choices, each with its value and its name. */
function choiceField(choices, chosen = choices[0]?.[0]) {
  const field = partOf("select", "field-input", ...choices.map(([value, name]) => Object.assign(textIn("option", name), { value })));
  field.value = chosen;
  return field;
}

/** A field under its name and, when it needs one, above a sentence about it. */
function sheetField(name, field, note = "") {
  const label = partOf("label", "orch-field", textIn("span", name), field);
  if (note) label.append(textIn("small", note));
  return label;
}

/** Fields with one main button. It waits while `work` runs, and what went wrong stands above it. */
function sheetForm(fields, action, work) {
  const wrong = partOf("p", "sheet-wrong");
  wrong.setAttribute("role", "alert");
  wrong.hidden = true;
  const send = partOf("button", "button primary", action);
  send.type = "submit";
  send.setAttribute("type", "submit");
  const form = partOf("form", "sheet-form", ...fields, wrong, partOf("div", "sheet-actions", send));
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (send.disabled) return;
    send.disabled = true;
    wrong.hidden = true;
    try {
      await work();
    } catch (error) {
      wrong.textContent = error.message;
      wrong.hidden = false;
    } finally {
      send.disabled = false;
    }
  });
  return form;
}

/** A button that copies `text` and says for a moment that it did. */
function copyButton(name, text, className = "button btn-xs") {
  const button = partOf("button", className, name);
  button.type = "button";
  button.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(text);
      button.textContent = "Copied";
    } catch {
      button.textContent = "Could not copy";
    }
    setTimeout(() => { button.textContent = name; }, 1500);
  });
  return button;
}

"use strict";
// History: the past chats, a search in what was said in them, and their export. This file is loaded when one of these is
// asked for the first time.
(() => {
  if (globalThis.RecodeHistory) return;

  const $ = (id) => document.getElementById(id);
  const words = $("history-words");
  const everywhere = $("history-everywhere");
  const list = $("history-list");
  const LICENSES = [["commercial-lab", "Commercial"], ["cc-by-4.0", "CC BY 4.0"], ["mit", "MIT"], ["apache-2.0", "Apache 2.0"], ["custom", "My own"]];
  const OFTEN = [["0", "Never"], ["1", "Every day"], ["3", "Every 3 days"], ["7", "Every week"]];
  let asked = 0;

  async function api(method, path, body) {
    const init = { method, credentials: "same-origin", headers: apiHeaders(method !== "GET") };
    if (body !== undefined) init.body = JSON.stringify(body);
    const res = await fetch(path, init).catch(() => null);
    const data = await res?.json().catch(() => ({}));
    if (!res) throw new Error("The dashboard did not answer.");
    if (!res.ok) throw new Error(data.message || data.error || `It did not work (HTTP ${res.status}).`);
    return data;
  }

  const plural = (count, name) => `${count} ${name}${count === 1 ? "" : "s"}`;
  const ago = (ms) => (ms ? `${formatRelativeAge(ms)} ago` : "");

  function say(text) {
    $("history-note").textContent = text;
    $("history-note").hidden = !text;
  }

  // ---- the list -------------------------------------------------------------------------------------

  /** Asks for what the search says now. An answer that a newer one has overtaken is not shown. */
  async function load() {
    const mine = (asked += 1);
    const text = words.value.trim();
    const query = new URLSearchParams();
    if (text) query.set("q", text);
    if (everywhere.checked) query.set("everywhere", "true");
    try {
      const { takes = [] } = await api("GET", String(query) ? `/api/takes?${query}` : "/api/takes");
      if (mine !== asked) return;
      say("");
      list.replaceChildren(...(takes.length > 0 ? takes.map((take) => row(take, text)) : [partOf("li", "", nothing(text))]));
    } catch (error) {
      if (mine === asked) say(error.message);
    }
  }

  function nothing(text) {
    if (text) return emptyScreen("Nothing found", everywhere.checked ? "Fewer words find more." : "Fewer words find more, and “All folders” looks in your other projects too.");
    const start = partOf("button", "button primary", "New chat");
    start.type = "button";
    start.addEventListener("click", startNewSession);
    return emptyScreen("No chats yet", "Every chat is kept here, and you can go on with it at any time.", start);
  }

  function row(take, text) {
    const name = partOf("span", "history-name", textIn("strong", safe(take.title || take.preview || "A chat")));
    if (take.verified_pass) name.append(partOf("span", "bots-pill tone-ok", "Checks passed"));
    else if (take.rl_grade === "verified_fail") name.append(partOf("span", "bots-pill tone-bad", "Checks failed"));
    const folder = take.folder ? `In ${take.folder.split("/").pop() || take.folder}` : "";
    const model = friendlyModelName(String(take.model || "").split("/").pop());
    const about = [folder, ago(take.updated_ms), model, plural(Number(take.message_count || 0), "message")];
    const open = partOf("button", "history-open", name, partOf("span", "history-about", safe(about.filter(Boolean).join(", "))));
    open.type = "button";
    if (take.folder) open.title = safe(take.folder);
    if (take.excerpt) open.append(marked(safe(take.excerpt), text));
    open.addEventListener("click", () => void openTake(take));
    return partOf("li", "", open);
  }

  /** `excerpt` with what was looked for marked. */
  function marked(excerpt, text) {
    const line = partOf("span", "history-excerpt");
    let from = 0;
    for (const hit of excerpt.matchAll(finder(text))) {
      if (!hit[0]) continue;
      line.append(excerpt.slice(from, hit.index), textIn("mark", hit[0]));
      from = hit.index + hit[0].length;
    }
    line.append(excerpt.slice(from));
    return line;
  }

  function finder(text) {
    const pattern = /^\/(.+)\/$/.exec(text)?.[1];
    const parts = (text.match(/"[^"]+"|[^\s"]+/g) ?? []).map((part) => part.replaceAll('"', "").replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
    try {
      return new RegExp(pattern ?? (parts.join("|") || "$^"), "gi");
    } catch {
      // The dashboard reads some patterns that a browser does not. Then nothing is marked.
      return /$^/g;
    }
  }

  async function openTake(take) {
    if (take.folder && !(await globalThis.recodeSwitchWorkspace(take.folder))) return;
    globalThis.recodeResumeTake(take.id);
  }

  let typed = 0;
  words.addEventListener("input", () => {
    clearTimeout(typed);
    typed = setTimeout(load, 150);
  });
  everywhere.addEventListener("change", load);

  /** Opens History with `text` looked for. */
  function find(text) {
    words.value = text;
    switchView("sessions");
    words.focus();
  }

  // ---- the export -----------------------------------------------------------------------------------

  const ONLY_NEW = "new";

  /** The sheet for an export. `now` makes one at once: of what is new, or of all. */
  async function openExport({ now = null } = {}) {
    const body = partOf("div", "sheet-form", textIn("p", "Loading…"));
    openSheet("Export chats", body);
    try {
      draw(body, await api("GET", "/api/traces/vault"));
      startInSheet();
    } catch (error) {
      body.replaceChildren(partOf("p", "sheet-wrong", error.message));
      return;
    }
    if (now) await make(body, now === ONLY_NEW).catch((error) => tell(body, error.message));
  }

  function tell(body, text) {
    const wrong = body.querySelector("[role=alert]");
    wrong.textContent = text;
    wrong.hidden = !text;
  }

  async function make(body, isOnlyNew) {
    const { exported, bundle, status } = await api("POST", "/api/traces/vault/export", { only_new: isOnlyNew });
    const said = exported
      ? `Saved ${plural(Number(bundle.trace_count || 0), "chat")} in ${bundle.filename}, ${size(bundle.size_bytes)}.`
      : "Nothing is new since the last export. Choose all chats to export them again.";
    draw(body, status ?? await api("GET", "/api/traces/vault"), said);
  }

  function draw(body, { config, stats, bundles, vault_dir: folder }, said = "") {
    const { total_takes: all = 0, pending_takes: fresh = 0 } = stats;
    const which = choiceField([
      ...(fresh > 0 ? [[ONLY_NEW, `The ${fresh === 1 ? "one that is new or has" : `${fresh} that are new or have`} changed`]] : []),
      ["all", `All ${all}`],
    ]);
    const kept = async (change, back) => {
      tell(body, "");
      try {
        await api("POST", "/api/traces/vault/config", change);
      } catch (error) {
        back();
        tell(body, error.message);
      }
    };
    const tick = (name, isOn) => {
      const box = Object.assign(document.createElement("input"), { type: "checkbox", checked: config[isOn] !== false });
      box.addEventListener("change", () => void kept({ [isOn]: box.checked }, () => { box.checked = !box.checked; }));
      return partOf("label", "tick", box, textIn("span", name));
    };
    const choice = (choices, chosen, change) => {
      const field = choiceField(choices, chosen);
      let before = chosen;
      field.addEventListener("change", async () => {
        const wished = field.value;
        await kept(change(wished), () => { field.value = before; });
        if (field.value === wished) before = wished;
      });
      return field;
    };
    const license = choice(LICENSES, config.license, (value) => ({ license: value }));
    const often = choice(OFTEN, config.enabled ? String(config.cadence_days) : "0", (value) =>
      (value === "0" ? { enabled: false } : { enabled: true, cadence_days: Number(value) }));
    const form = sheetForm([
      textIn("p", "Packs your chats into a .zip file, with keys and tokens taken out. A password in plain words can get through, so read an export before you give it away."),
      sheetField("Which chats", which),
      tick("Leave out folders and your user name", "anonymize_paths"),
      tick("Leave out email and IP addresses", "scrub_pii"),
      partOf("div", "orch-field-pair", sheetField("License written in it", license), sheetField("Export by itself", often, "What is new, the first time right away.")),
    ], "Export", () => make(body, which.value === ONLY_NEW));
    const status = textIn("p", said);
    status.setAttribute("role", "status");
    status.hidden = !said;
    form.querySelector(".sheet-actions").before(status);
    body.replaceChildren(form, ...earlier(bundles ?? [], folder, body));
  }

  function earlier(bundles, folder, body) {
    const rows = bundles.map((bundle) => {
      const about = [bundle.trace_count == null ? "" : plural(Number(bundle.trace_count), "chat"), size(bundle.size_bytes), ago(bundle.created_ms)];
      const get = partOf("button", "button btn-xs", "Download");
      get.type = "button";
      get.addEventListener("click", () => download(bundle.filename).catch((error) => tell(body, error.message)));
      return partOf("li", "history-export", partOf("span", "", textIn("strong", bundle.filename), textIn("small", about.filter(Boolean).join(", "))), get);
    });
    return [
      textIn("h3", "Earlier exports"),
      ...(rows.length > 0 ? [partOf("ul", "history-exports", ...rows)] : [textIn("p", "None yet.")]),
      partOf("p", "", "They are kept in ", textIn("code", folder), "."),
    ];
  }

  function size(bytes) {
    const count = Number(bytes) || 0;
    if (count < 1024) return `${count} B`;
    if (count < 1024 * 1024) return `${(count / 1024).toFixed(1)} KB`;
    return `${(count / (1024 * 1024)).toFixed(2)} MB`;
  }

  async function download(name) {
    const res = await fetch(`/api/traces/vault/download/${encodeURIComponent(name)}`, { credentials: "same-origin", headers: apiHeaders(false) }).catch(() => null);
    if (!res?.ok) throw new Error("The file could not be read.");
    const link = document.createElement("a");
    link.href = URL.createObjectURL(await res.blob());
    link.download = name;
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 1000);
  }

  /** Whether an export is made by itself. */
  const byItself = (isOn) => api("POST", "/api/traces/vault/config", { enabled: isOn });

  globalThis.RecodeHistory = { load, find, openExport, byItself };
})();

"use strict";
// Standing checks: a check of a page or of a command that stays with the project and says after each turn whether it still
// holds. The server calls one a pin (pins_api.rs).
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
    if (!res.ok) throw new Error(data.message || data.error || `HTTP ${res.status}`);
    return data;
  }

  function make(tag, cls, text) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text !== undefined && text !== null) el.textContent = String(text);
    return el;
  }

  function btn(label, cls, onClick, title) {
    const b = make("button", cls, label);
    b.type = "button";
    if (title) b.title = title;
    if (onClick) b.addEventListener("click", () => onClick(b));
    return b;
  }

  function sendRegressionToChat(failures) {
    if (!Array.isArray(failures) || failures.length === 0) return;
    const lines = failures.map((f, i) => `${i + 1}. ${f.title} (${f.target}): ${f.detail || "failed"}`);
    void submitPromptText(`Fix the following pinned behavioral regression(s) while keeping all existing features intact:\n\n${lines.join("\n")}`);
  }

  async function pinCurrentState(title = "") {
    return api("POST", "/api/pins", {
      auto_capture: true,
      title: title || undefined,
      target: "index.html",
    });
  }

  async function verifyAll() {
    return api("POST", "/api/pins/verify", {});
  }

  async function openModal() {
    const box = partOf("div", "sheet-form", make("p", null, "Loading…"));
    openSheet("Standing checks", box);
    const list = make("div", "sheet-form");
    if (!await drawList(list)) return box.replaceChildren(list);
    box.replaceChildren(addForm(list), list);
    startInSheet();
  }

  function addForm(list) {
    const kind = choiceField([["web_dom", "A page keeps its text"], ["shell_cmd", "A command runs without an error"]]);
    const page = textField({ value: "index.html" });
    const text = textField({ value: "", placeholder: "Opening hours" });
    const command = textField({ value: "", placeholder: "npm test" });
    const aboutPage = partOf("div", "orch-field-pair", sheetField("Page", page, "A file of this folder."), sheetField("It must have the text", text, "Empty, it is what the page has now."));
    const aboutCommand = sheetField("Command", command, "It runs on this computer each time, for 15 seconds at most.");
    const isPage = () => kind.value === "web_dom";
    const show = () => { aboutPage.hidden = !isPage(); aboutCommand.hidden = isPage(); };
    kind.addEventListener("change", show);
    show();
    return sheetForm([
      make("p", null, "A check stays with this project. After each turn of the agent you see whether it still holds."),
      sheetField("What should hold", kind), aboutPage, aboutCommand,
    ], "Add check", async () => {
      const target = (isPage() ? page : command).value.trim();
      if (!target) throw new Error(isPage() ? "Name the page." : "Write the command.");
      const needle = isPage() ? text.value.trim() : "";
      await api("POST", "/api/pins", {
        auto_capture: isPage() && !needle,
        kind: kind.value,
        target,
        must_contain: needle ? [needle] : undefined,
      });
      text.value = "";
      command.value = "";
      await drawList(list);
    });
  }

  /** Fills `list` with the checks there are. Says whether they could be read. */
  async function drawList(list) {
    try {
      const { pins } = await api("GET", "/api/pins");
      const checks = Array.isArray(pins) ? pins : [];
      const wrong = Object.assign(make("p", "sheet-wrong"), { hidden: true });
      wrong.setAttribute("role", "status");
      // Another press waits, and what went wrong is said above the checks.
      const act = (work) => async (b) => {
        b.disabled = true;
        wrong.hidden = true;
        try {
          await work();
          await drawList(list);
        } catch (error) {
          wrong.textContent = error.message;
          wrong.hidden = false;
        } finally {
          b.disabled = false;
        }
      };
      if (checks.length === 0) {
        list.replaceChildren(make("p", null, "There are no checks yet. Add one when something works: you will know when a later change breaks it."));
        return true;
      }
      list.replaceChildren(
        partOf("div", "sheet-actions", btn("Check all now", "button btn-xs", act(verifyAll))), wrong,
        partOf("div", "rebot-list", ...checks.map((one) => checkCard(one, act))));
      return true;
    } catch (error) {
      list.replaceChildren(make("p", "sheet-wrong", error.message));
      return false;
    }
  }

  function checkCard(one, act) {
    // The title that the server makes up only repeats what is looked at.
    const name = one.title && !one.title.includes(one.target) ? one.title : one.kind === "shell_cmd" ? one.target : `The page ${one.target}`;
    const [state, tone] = one.last_passed === true ? ["Holds", " tone-ok"] : one.last_passed === false ? ["Broken", " tone-bad"] : ["Not looked at yet", ""];
    const has = one.must_contain?.length ? `It must have: ${one.must_contain.join(", ")}` : one.target;
    const acts = make("div", "rebot-card-actions");
    if (one.last_passed === false) {
      acts.append(btn("Fix", "button btn-xs", () => {
        closeSheet();
        sendRegressionToChat([{ title: one.title, target: one.target, detail: one.last_detail }]);
      }, "Asks the agent in this chat"));
    }
    acts.append(btn("Remove", "button btn-xs", act(() => api("DELETE", `/api/pins/${encodeURIComponent(one.id)}`))));
    return partOf("article", "rebot-card",
      partOf("div", "rebot-card-top", make("div", "rebot-card-title", name), make("span", `bots-pill${tone}`, state)),
      make("div", "rebot-card-meta", one.last_detail || has), acts);
  }

  globalThis.RecodePins = {
    openModal,
    pinCurrentState,
    verifyAll,
    sendRegressionToChat,
  };
})();

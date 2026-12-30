"use strict";
// The card under an answer that changed files: what it changed, whether something checked it, and what to do next. Also
// the answer to "how does the page look", and the sheet with what Recodeing remembers of the project.
(() => {
  const FILES_NAMED = 6;

  /** The headers say which chat a request is about: the one on the screen, unless others are given. */
  async function api(method, path, body, headers = apiHeaders(body !== undefined)) {
    const res = await fetch(path, {
      method,
      credentials: "same-origin",
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.message || data.error || `The answer was ${res.status}.`);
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

  // A name that ends with "/" is a folder nobody could look at.
  const isFolder = (name) => name.endsWith("/");

  /** What an undo does not bring back: `names` has no copy, as `why` says, and `others` is left alone. */
  function notPutBack(names, others = [], why = "Not put back, because there is no copy") {
    const said = (names, before) => (names.length ? [`${before}: ${names.join(", ")}`] : []);
    return [
      ...said(names.filter((name) => !isFolder(name)), why),
      ...said(names.filter(isFolder), "Could not be looked at, so what changed there is not known"),
      ...said(others, "Changed by another chat, so left as it is"),
    ].join(". ");
  }

  const count = (n, one) => `${n} ${one}${n === 1 ? "" : "s"}`;

  /** Whether something that can fail was run, and how it went. */
  function checkedAs({ rlGrade = "unverified", checksPassed = 0, checksFailed = 0 }) {
    if (rlGrade === "verified_pass") return [`${count(Number(checksPassed), "check")} passed`, "ok"];
    if (rlGrade === "verified_fail" || checksFailed > 0) return [`${count(Number(checksFailed) || 1, "check")} failed`, "bad"];
    return ["Not checked", "wait"];
  }

  /** `changed` is what this answer changed, and `missed` what of that has no copy. `changes` is the state of the project. */
  function buildReceiptCard({ files: changed = [], missed = [] }, changes, verification, pins) {
    const state = new Map((changes?.files || []).map((file) => [file.path, file]));
    const [says, tone] = checkedAs(verification || {});
    const isPage = changed.some((name) => /\.(html?|css|m?js|tsx|jsx)$/i.test(name));
    const wrong = make("p", "wr-stays");
    wrong.setAttribute("role", "status");
    const all = changed.length + missed.filter((name) => !isFolder(name)).length;
    const card = partOf("section", "wr-card", partOf("div", "wr-top",
      make("strong", null, all > 0 ? `${count(all, "file")} changed` : "No file changed"),
      make("span", `bots-pill tone-${tone}`, says)));

    if (changed.length > 0) {
      const rows = changed.slice(0, FILES_NAMED).map((name) => {
        const row = make("button", "wr-file", name);
        row.type = "button";
        const lines = state.get(name);
        if (lines) row.append(make("span", null, `+${lines.added || 0} -${lines.removed || 0}`));
        row.addEventListener("click", () => showChange(name));
        return row;
      });
      if (changed.length > FILES_NAMED) rows.push(make("span", "wr-delta", `and ${count(changed.length - FILES_NAMED, "more file")}`));
      card.append(partOf("div", "wr-files", ...rows));
    }
    if (missed.length > 0) card.append(make("p", "wr-facts", notPutBack(missed, [], "An undo cannot bring this back")));
    const ran = (verification?.verifyCommands || []).slice(0, 3).map((one) => `${String(one.command).slice(0, 60)}${one.ok ? "" : ", which failed"}`);
    if (ran.length > 0) card.append(make("p", "wr-facts", `Checked with ${ran.join("; ")}`));
    if (pins?.total > 0) {
      card.append(make("p", "wr-facts", pins.failed > 0 ? `${pins.failed} of ${pins.total} things that you keep working are broken now` : `All ${pins.total} things that you keep working still do`));
    }

    /** A button that waits while `work` runs. What went wrong stands on the card. */
    const action = (name, work, title) => btn(name, "button btn-xs", async (b) => {
      b.disabled = true;
      wrong.textContent = "";
      try {
        await work(b);
      } catch (error) {
        wrong.textContent = error.message;
      } finally { b.disabled = false; }
    }, title);

    const first = partOf("div", "wr-actions");
    if (changed.length > 0) {
      // The turn that this card took back, while it can be redone.
      let undone = null;
      first.append(btn("See the changes", "button btn-xs", () => showChange(changed[0])), action("Undo", async (b) => {
        if (undone) {
          await api("POST", "/api/undo/redo", undone);
          undone = null;
        } else {
          const done = await api("POST", "/api/undo/apply", {});
          undone = { id: done?.outcome?.id };
          wrong.textContent = notPutBack(done?.outcome?.missed || [], done?.left || []);
        }
        b.textContent = undone ? "Redo" : "Undo";
        globalThis.RecodeAppCreator?.reloadPreview?.();
      }, "Takes back what this answer changed in your files"));
    }
    if (pins?.failed > 0) first.append(btn("Repair it", "button btn-xs", () => globalThis.RecodePins?.sendRegressionToChat?.(pins.failures || [])));
    card.append(first, wrong);

    const more = [
      btn("Step by step", "button quiet btn-xs", () => globalThis.RecodeFileTour?.open?.("working"), "Goes through the changes one file at a time"),
      action("Save a checkpoint", async (b) => {
        await api("POST", "/api/changes/checkpoint", { label: "After an answer" });
        b.textContent = "Checkpoint saved";
      }, "Keeps the files as they are now, to go back to"),
      action("Look at the page", async (b) => {
        // The chat it was asked in, whichever is on the screen by then.
        const thread = b.closest(".timeline") ?? undefined;
        appendVisualAuditEntry(await api("POST", "/api/visual/audit", {}), thread);
      }, "Takes a picture of the page in Chrome, and looks for faults"),
      ...(isPage ? [
        btn("Show the app", "button quiet btn-xs", () => globalThis.RecodeAppCreator?.openPreview?.("/app-preview/"), "Opens the page beside the chat"),
        action("Keep it working", async (b) => {
          await globalThis.RecodePins?.pinCurrentState?.();
          b.textContent = "It is checked from now on";
        }, "Checks after each answer that the page still has what it has now"),
      ] : []),
      btn("Publish", "button quiet btn-xs", () => globalThis.RecodeShip?.openModal?.(isPage ? "app" : "pr"), "Puts the page online, or makes a pull request"),
      btn("What Recodeing remembers", "button quiet btn-xs", () => void openLessonsModal(), "What was learned about this project, and when a long chat is shortened"),
    ];
    const rest = partOf("div", "wr-actions", ...more);
    rest.hidden = true;
    const toggle = btn("More", "button quiet btn-xs", (b) => {
      rest.hidden = !rest.hidden;
      b.textContent = rest.hidden ? "More" : "Less";
      b.setAttribute("aria-expanded", String(!rest.hidden));
    });
    toggle.setAttribute("aria-expanded", "false");
    first.append(toggle);
    first.after(rest);
    return card;
  }

  function appendVisualAuditEntry(audit, timeline = document.getElementById("timeline")) {
    if (!timeline) return;
    document.getElementById("welcome-hero")?.setAttribute("hidden", "");
    const title = make("strong", null, "How the page looks");
    globalThis.rcSetIconText?.(title, "eye", "How the page looks", 14);
    const head = partOf("div", "ft-lib-head", title);
    if (!audit.browser_captured) head.append(make("span", "rebot-card-meta", "Without a picture: only its code was read"));
    const entry = partOf("article", "entry assistant ft-lib-entry", head, make("p", "ft-lib-summary", audit.summary || ""));
    if (audit.screenshot_path && globalThis.RecodeChatMedia?.createMediaCard) {
      entry.append(globalThis.RecodeChatMedia.createMediaCard({
        kind: "image",
        path: audit.screenshot_path,
        caption: `${audit.target || "The page"}, ${audit.viewport || "desktop"}`,
      }));
    }
    timeline.append(entry);
    entry.scrollIntoView?.({ behavior: "smooth", block: "end" });
  }

  async function openLessonsModal() {
    const body = make("div", "sheet-form");
    openSheet("What Recodeing remembers", body);
    await drawMemory(body);
  }

  // The lessons and the setting are in two files, so one that cannot be read does not hide the other.
  async function drawMemory(body) {
    body.replaceChildren(make("p", null, "Loading…"));
    const asked = (path) => api("GET", path).catch((failed) => ({ failed }));
    const [lessons, bounce] = await Promise.all([asked("/api/memory/lessons"), asked("/api/memory/bounce")]);
    const unread = ({ message }) => make("p", "sheet-wrong", message);
    body.replaceChildren(
      make("h3", null, "Learned about this project"),
      ...(lessons.failed ? [unread(lessons.failed)] : [lessonList(body, lessons.lessons), addLessonForm(body)]),
      make("h3", null, "Long chats"),
      bounce.failed ? unread(bounce.failed) : longChatForm(bounce.bounce),
    );
    startInSheet();
  }

  function lessonList(body, held) {
    const lessons = Array.isArray(held) ? held : [];
    if (lessons.length === 0) return make("p", null, "Nothing yet. The agent writes down what it had to find out, and every new chat begins with it.");
    return partOf("div", "rebot-list", ...lessons.map((item) => {
      const wrong = make("p", "sheet-wrong");
      wrong.hidden = true;
      const remove = btn("Forget", "button quiet btn-xs", async () => {
        try {
          await api("DELETE", `/api/memory/lessons/${encodeURIComponent(item.id)}`);
          await drawMemory(body);
        } catch (error) {
          wrong.textContent = error.message;
          wrong.hidden = false;
        }
      });
      return partOf("div", "rebot-card", partOf("div", "rebot-card-top", make("strong", null, item.topic), remove), make("div", "rebot-card-meta", item.lesson), wrong);
    }));
  }

  function addLessonForm(body) {
    const topic = textField({ placeholder: "Tests", required: true });
    const lesson = textField({ placeholder: "Run them with --locked", required: true });
    return sheetForm([partOf("div", "orch-field-pair", sheetField("About", topic), sheetField("What to remember", lesson))], "Remember", async () => {
      await api("POST", "/api/memory/lessons", { topic: topic.value.trim(), lesson: lesson.value.trim() });
      await drawMemory(body);
    });
  }

  function longChatForm(saved) {
    const { threshold_percent: at = 85, mode = "deterministic" } = saved || {};
    const percent = choiceField([...new Set([65, 80, 85, 90, at])].sort((a, b) => a - b).map((one) => [String(one), `When it is ${one}% full`]), String(at));
    const how = choiceField([["deterministic", "By fixed rules, free"], ["llm", "By the model, one request"]], mode);
    const saidSo = make("p", null, "Saved. It counts from the next message on.");
    saidSo.hidden = true;
    const form = sheetForm([
      make("p", null, "Before a chat is too long for the model, its older part is shortened. Your goals and what was learned stay."),
      partOf("div", "orch-field-pair", sheetField("Shorten it", percent), sheetField("How", how)), saidSo,
    ], "Save", async () => {
      saidSo.hidden = true;
      await api("POST", "/api/memory/bounce", { enabled: true, threshold_percent: Number(percent.value), mode: how.value });
      saidSo.hidden = false;
    });
    // The sheet's main button is the one for a new lesson.
    form.querySelector("button").classList.remove("primary");
    return form;
  }

  function watchTurnCompletions() {
    // The threads whose agent is at work. Each open chat has a thread of its own.
    const busy = new WeakSet();
    document.addEventListener("recode-status", async ({ detail: { label, thread } }) => {
      const txt = String(label || "").trim().toLowerCase();
      const busyNow = txt.includes("running") || txt.includes("thinking") || txt.includes("working") || txt.includes("streaming");
      if (busyNow) {
        busy.add(thread);
        return;
      }
      if (!busy.has(thread) || !txt.includes("ready")) return;
      busy.delete(thread);
      globalThis.RecodeAppCreator?.reloadPreview?.();

      const entries = thread.querySelectorAll(".entry.assistant");
      const last = entries[entries.length - 1];
      if (!last || last.querySelector(".wr-card")) return;
      try {
        const ver = globalThis.recodeReceipt?.summarizeVerification?.() || null;
        // The answer may have ended in a chat that is not on the screen: now, its headers are the ones at hand.
        const [changes, undo, pins] = await Promise.all([
          // Only for how many lines, so the card does not depend on it.
          api("GET", "/api/changes").catch(() => null),
          api("GET", "/api/undo", undefined, apiHeaders()),
          globalThis.RecodePins?.verifyAll?.().catch(() => null),
        ]);
        const newest = undo.newest || {};
        const did = [newest.files?.length, newest.missed?.length, ver?.checksPassed, ver?.checksFailed];
        if (did.some((number) => number > 0)) last.append(buildReceiptCard(newest, changes, ver, pins));
      } catch {}
    });
  }

  function boot() {
    watchTurnCompletions();
    globalThis.RecodeWorkReceipt = {
      buildReceiptCard,
      appendVisualAuditEntry,
      openLessonsModal,
    };
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else boot();
})();

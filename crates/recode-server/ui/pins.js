"use strict";
// 1-Click Executable Behavioral Pins UI (`pins.js`).
// Turns working UI states and shell checks into zero-boilerplate continuous regression guards.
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
    const b = make("button", cls || "button quiet btn-xs", label);
    b.type = "button";
    if (title) b.title = title;
    if (onClick) b.addEventListener("click", () => onClick(b));
    return b;
  }

  function sendRegressionToChat(failures) {
    if (!Array.isArray(failures) || failures.length === 0) return;
    const lines = failures.map((f, i) => `${i + 1}. ${f.title} (${f.target}): ${f.detail || "failed"}`);
    const promptBox = document.getElementById("prompt");
    const composer = document.getElementById("composer");
    if (!promptBox) return;
    promptBox.value = `Fix the following pinned behavioral regression(s) while keeping all existing features intact:\n\n${lines.join("\n")}`;
    promptBox.dispatchEvent(new Event("input", { bubbles: true }));
    const busy = !document.getElementById("send-later")?.hidden || document.getElementById("send")?.disabled;
    if (composer && !busy) composer.requestSubmit();
    else promptBox.focus();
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

  function setIco(el, iconName, label, size = 13) {
    if (typeof globalThis.rcSetIconText === "function") {
      return globalThis.rcSetIconText(el, iconName, label, size);
    }
    el.textContent = label;
    return el;
  }

  let modalEl = null;
  function closeModal() {
    if (modalEl) { modalEl.remove(); modalEl = null; }
  }

  async function renderPinsBody(body) {
    body.replaceChildren(make("div", "rebot-empty", "Loading pinned behavioral guards…"));
    try {
      const data = await api("GET", "/api/pins");
      const pins = Array.isArray(data.pins) ? data.pins : [];
      body.replaceChildren();

      const topActions = make("div", "ft-nav-btns");
      const autoPinBtn = btn("Auto-Pin Current UI (index.html)", "button primary btn-xs", async (b) => {
          b.disabled = true;
          try {
            await pinCurrentState();
            await renderPinsBody(body);
          } catch (err) {
            b.textContent = err.message;
          } finally { b.disabled = false; }
        });
      setIco(autoPinBtn, "pin", "Auto-Pin Current UI (index.html)", 13);
      const reverifyBtn = btn("Re-Verify All Pins", "button secondary btn-xs", async (b) => {
          b.disabled = true;
          try {
            await verifyAll();
            await renderPinsBody(body);
          } finally { b.disabled = false; }
        });
      setIco(reverifyBtn, "refresh", "Re-Verify All Pins", 13);
      topActions.append(autoPinBtn, reverifyBtn);
      body.append(topActions);

      const customForm = make("form", "orb-form-row");
      const kindSel = make("select", "rebot-input");
      kindSel.style.maxWidth = "155px";
      for (const [v, label] of [
        ["web_dom", "DOM Landmark"],
        ["shell_cmd", "Shell Check"],
      ]) {
        const o = make("option", null, label);
        o.value = v;
        kindSel.append(o);
      }
      const targetIn = make("input", "rebot-input");
      targetIn.placeholder = "index.html or test command (e.g. npm test)";
      const needleIn = make("input", "rebot-input");
      needleIn.placeholder = "Required text/selector (for DOM)";
      const addBtn = btn("+ Add Pin", "button quiet btn-xs", null);
      addBtn.type = "submit";
      customForm.append(kindSel, targetIn, needleIn, addBtn);
      customForm.addEventListener("submit", async (ev) => {
        ev.preventDefault();
        if (!targetIn.value.trim()) return;
        await api("POST", "/api/pins", {
          auto_capture: kindSel.value === "web_dom" && !needleIn.value.trim(),
          kind: kindSel.value,
          target: targetIn.value.trim(),
          must_contain: needleIn.value.trim() ? [needleIn.value.trim()] : undefined,
        });
        await renderPinsBody(body);
      });
      body.append(customForm);

      if (pins.length === 0) {
        body.append(
          make(
            "div",
            "rebot-empty",
            "No behavioral pins yet. Click 'Auto-Pin Current UI' whenever a feature works so future edits never silently break it.",
          ),
        );
        return;
      }

      const list = make("div", "rebot-list");
      for (const p of pins) {
        const c = make("div", "rebot-card");
        const top = make("div", "rebot-card-top");
        const ok = p.last_passed !== false;
        const badge = make(
          "span",
          `wr-pill ${ok ? "is-ok" : "is-bad"}`,
          p.last_passed === true ? "✓ Intact" : p.last_passed === false ? "✕ Regressed" : "Pinned",
        );
        const right = make("div", "ft-nav-btns");
        if (p.last_passed === false) {
          const fixB = btn("Fix in Chat", "button primary btn-xs", () => {
              closeModal();
              sendRegressionToChat([{ title: p.title, target: p.target, detail: p.last_detail }]);
            });
          setIco(fixB, "wrench", "Fix in Chat", 13);
          right.append(fixB);
        }
        right.append(
          btn("Remove", "button quiet btn-xs", async () => {
            await api("DELETE", `/api/pins/${encodeURIComponent(p.id)}`);
            await renderPinsBody(body);
          }),
        );
        const titleEl = make("strong", null);
        setIco(titleEl, "pin", p.title, 13);
        top.append(titleEl, badge, right);
        const detailText = p.last_detail
          || (p.must_contain?.length ? `Landmarks: ${p.must_contain.join(", ")}` : p.target);
        c.append(top, make("div", "rebot-card-meta", detailText));
        list.append(c);
      }
      body.append(list);
    } catch (err) {
      body.replaceChildren(make("div", "rebot-empty", err.message));
    }
  }

  function openModal() {
    closeModal();
    const wrap = make("div", "rebot-sheet");
    const card = make("div", "rebot-sheet-card orb-modal-card");
    const head = make("div", "rebot-sheet-head");
    const hTitle = make("h3", null);
    setIco(hTitle, "pin", "Behavioral Pins (Zero-Code Regression Guards)", 16);
    head.append(
      hTitle,
      btn("Close", "button quiet btn-xs", closeModal, "Close"),
    );
    const body = make("div", "orb-modal-body");
    card.append(head, body);
    wrap.append(card);
    wrap.addEventListener("click", (ev) => { if (ev.target === wrap) closeModal(); });
    document.body.append(wrap);
    modalEl = wrap;
    void renderPinsBody(body);
  }

  globalThis.RecodePins = {
    openModal,
    pinCurrentState,
    verifyAll,
    sendRegressionToChat,
  };
})();

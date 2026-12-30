"use strict";
// In a preview link (/portal/{id}/*) and in an always-on app (/box/{slug}/*): a person who may see it presses a part of the
// page and writes what should change. The bot that made it gets the comment, with the part and the size of the screen.
(() => {
  if (window.__recodePortalOverlayLoaded) return;
  window.__recodePortalOverlayLoaded = true;

  const script = document.currentScript || document.querySelector('script[src="/portal-overlay.js"]');
  if (!script) return;
  const cfg = {
    kind: script.dataset.kind || "portal",
    targetId: script.dataset.targetId || "",
    botId: script.dataset.botId || "",
    name: script.dataset.name || "Preview",
    prefix: script.dataset.prefix || "",
  };
  if (!cfg.botId) return;

  const host = document.createElement("div");
  host.id = "recode-portal-overlay-host";
  host.style.cssText = "position:fixed;inset:0;pointer-events:none;z-index:2147483646;";
  const shadow = host.attachShadow({ mode: "open" });

  const style = document.createElement("style");
  style.textContent = [
    ":host{font-family:-apple-system,BlinkMacSystemFont,'SF Pro Text',system-ui,sans-serif}",
    ".bar{position:fixed;right:14px;bottom:calc(14px + env(safe-area-inset-bottom,0px));display:flex;gap:8px;align-items:center;pointer-events:auto}",
    ".pill{border:1px solid rgba(255,255,255,.16);background:rgba(13,15,21,.9);color:#f3f4f6;border-radius:999px;padding:9px 15px;font-size:13px;font-weight:600;cursor:pointer;box-shadow:0 10px 28px rgba(0,0,0,.42);backdrop-filter:blur(16px);-webkit-backdrop-filter:blur(16px);text-decoration:none}",
    ".pill.active{background:#4ade80;border-color:#86efac;color:#07190e}",
    ".ring{position:fixed;pointer-events:none;border:2px solid #4ade80;background:rgba(74,222,128,.14);border-radius:8px;box-shadow:0 0 0 3px rgba(74,222,128,.22);display:none;transition:all 60ms ease}",
    ".sheet{position:fixed;left:12px;right:12px;bottom:calc(68px + env(safe-area-inset-bottom,0px));max-width:440px;margin:0 auto;background:rgba(15,17,24,.97);color:#f3f4f6;border:1px solid rgba(255,255,255,.14);border-radius:18px;padding:15px;box-shadow:0 20px 56px rgba(0,0,0,.58);backdrop-filter:blur(22px);-webkit-backdrop-filter:blur(22px);pointer-events:auto;display:none}",
    ".meta{font-size:12px;color:#86efac;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;word-break:break-all;margin-bottom:8px}",
    ".txt{width:100%;box-sizing:border-box;min-height:74px;border-radius:12px;border:1px solid rgba(255,255,255,.14);background:rgba(255,255,255,.05);color:#fff;padding:11px;font-size:16px;resize:vertical;outline:none}",
    ".row{display:flex;gap:8px;justify-content:flex-end;margin-top:10px;align-items:center}",
    ".status{font-size:12px;color:#86efac;margin-right:auto;font-weight:600}",
    ".status.err{color:#fca5a5}",
    ".btn{border:1px solid rgba(255,255,255,.14);background:rgba(255,255,255,.08);color:#fff;border-radius:11px;padding:9px 13px;font-size:13px;font-weight:600;cursor:pointer}",
    ".btn.primary{background:#4ade80;border-color:#4ade80;color:#07190e}",
  ].join("");

  const ring = document.createElement("div");
  ring.className = "ring";
  const bar = document.createElement("div");
  bar.className = "bar";
  const backLink = document.createElement("a");
  backLink.className = "pill";
  backLink.href = "/";
  backLink.textContent = "Recodeing";
  const pickBtn = document.createElement("button");
  pickBtn.type = "button";
  pickBtn.className = "pill";
  pickBtn.textContent = "Comment";
  bar.append(backLink, pickBtn);

  const sheet = document.createElement("div");
  sheet.className = "sheet";
  const meta = document.createElement("div");
  meta.className = "meta";
  const input = document.createElement("textarea");
  input.className = "txt";
  input.placeholder = "Make this button green";
  input.setAttribute("aria-label", "What should change here");
  const row = document.createElement("div");
  row.className = "row";
  const statusEl = document.createElement("span");
  statusEl.className = "status";
  const voiceBtn = document.createElement("button");
  voiceBtn.type = "button";
  voiceBtn.className = "btn";
  voiceBtn.textContent = "Speak";
  const cancelBtn = document.createElement("button");
  cancelBtn.type = "button";
  cancelBtn.className = "btn";
  cancelBtn.textContent = "Cancel";
  const sendBtn = document.createElement("button");
  sendBtn.type = "button";
  sendBtn.className = "btn primary";
  sendBtn.textContent = "Send comment";
  row.append(statusEl, voiceBtn, cancelBtn, sendBtn);
  sheet.append(meta, input, row);
  shadow.append(style, ring, sheet, bar);

  const say = (text, isWrong = false) => {
    statusEl.textContent = text;
    statusEl.className = isWrong ? "status err" : "status";
  };

  let picking = false;
  let picked = null;

  function cssSelector(el) {
    if (!el || el.nodeType !== 1) return "";
    if (el.id) return `#${CSS.escape(el.id)}`;
    const parts = [];
    let cur = el;
    for (let depth = 0; cur && cur.nodeType === 1 && depth < 5; depth += 1) {
      let seg = cur.tagName.toLowerCase();
      if (cur.id) {
        parts.unshift(`#${CSS.escape(cur.id)}`);
        break;
      }
      const cls = Array.from(cur.classList || []).slice(0, 2);
      if (cls.length) seg += "." + cls.map((c) => CSS.escape(c)).join(".");
      const parent = cur.parentElement;
      if (parent) {
        const same = Array.from(parent.children).filter((n) => n.tagName === cur.tagName);
        if (same.length > 1) seg += `:nth-of-type(${same.indexOf(cur) + 1})`;
      }
      parts.unshift(seg);
      cur = parent;
    }
    return parts.join(" > ");
  }

  function showRing(el) {
    if (!el || el === host || host.contains(el)) {
      ring.style.display = "none";
      return;
    }
    const r = el.getBoundingClientRect();
    ring.style.display = "block";
    ring.style.left = `${Math.max(0, r.left)}px`;
    ring.style.top = `${Math.max(0, r.top)}px`;
    ring.style.width = `${Math.max(4, r.width)}px`;
    ring.style.height = `${Math.max(4, r.height)}px`;
  }

  function setPicking(on) {
    picking = on;
    pickBtn.classList.toggle("active", on);
    pickBtn.textContent = on ? "Press a part of the page" : "Comment";
    if (!on) ring.style.display = "none";
  }

  function openSheet(el) {
    const tag = (el.tagName || "element").toLowerCase();
    const sel = cssSelector(el);
    const snippet = String(el.innerText || el.getAttribute("aria-label") || el.getAttribute("placeholder") || "")
      .replace(/\s+/g, " ")
      .trim()
      .slice(0, 100);
    picked = { tag, selector: sel, text: snippet };
    meta.textContent = `${snippet ? `"${snippet}", ` : ""}${sel}`;
    say("");
    sheet.style.display = "block";
    input.focus();
  }

  pickBtn.addEventListener("click", () => {
    sheet.style.display = "none";
    setPicking(!picking);
  });

  cancelBtn.addEventListener("click", () => {
    sheet.style.display = "none";
    setPicking(false);
  });

  document.addEventListener("pointermove", (ev) => {
    if (!picking) return;
    showRing(ev.target);
  }, true);

  document.addEventListener("click", (ev) => {
    if (!picking) return;
    if (ev.target === host || host.contains(ev.target)) return;
    ev.preventDefault();
    ev.stopPropagation();
    setPicking(false);
    showRing(ev.target);
    openSheet(ev.target);
  }, true);

  const SpeechRec = window.SpeechRecognition || window.webkitSpeechRecognition;
  if (!SpeechRec) {
    voiceBtn.style.display = "none";
  } else {
    voiceBtn.addEventListener("click", () => {
      const rec = new SpeechRec();
      rec.lang = navigator.language || "en-US";
      rec.interimResults = false;
      voiceBtn.textContent = "Listening…";
      rec.onresult = (e) => {
        const heard = e.results?.[0]?.[0]?.transcript || "";
        if (heard) input.value = (input.value ? `${input.value} ` : "") + heard;
      };
      rec.onend = () => { voiceBtn.textContent = "Speak"; };
      rec.onerror = ({ error }) => {
        voiceBtn.textContent = "Speak";
        say(error === "not-allowed" ? "This page may not use the microphone." : "Nothing was heard.", true);
      };
      try { rec.start(); } catch { voiceBtn.textContent = "Speak"; }
    });
  }

  sendBtn.addEventListener("click", async () => {
    const comment = input.value.trim();
    if (!picked) return;
    if (!comment) return say("Write what should change first.", true);
    sendBtn.disabled = true;
    say("Sending…");
    try {
      const res = await fetch(`/api/bots/${encodeURIComponent(cfg.botId)}/portal-feedback`, {
        method: "POST",
        credentials: "same-origin",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          kind: cfg.kind,
          target_id: cfg.targetId,
          name: cfg.name,
          path: location.pathname + location.search,
          viewport: `${window.innerWidth}x${window.innerHeight}`,
          selector: picked.selector,
          tag: picked.tag,
          text: picked.text,
          comment,
        }),
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) throw new Error(data.message || data.error || `HTTP ${res.status}`);
      input.value = "";
      say("Sent. The bot gets it.");
      setTimeout(() => {
        sheet.style.display = "none";
        ring.style.display = "none";
      }, 900);
    } catch (err) {
      say(`Not sent. ${err.message}`, true);
    } finally {
      sendBtn.disabled = false;
    }
  });

  (document.body || document.documentElement).append(host);
})();

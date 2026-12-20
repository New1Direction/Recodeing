"use strict";
// `📱 2-Second QR Phone Pairing` Studio Modal & Mac Inbox Poller (`phone-pair.js`).
// Pure DOM construction only. Renders crisp local SVG QR codes (`/api/phone-pair/qr.svg`),
// switches between Tailscale MagicDNS and Same Wi-Fi LAN endpoints, lists paired phones
// with 1-click per-device revocation or full bridge shutdown, and delivers phone prompts
// straight into the Mac `#composer`.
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

  let modalEl = null;
  let badgeEl = null;
  let activeState = null;
  let selectedUrl = "";
  let phonePollTimer = null;

  function setIco(el, iconName, label, size = 13) {
    if (typeof globalThis.rcSetIconText === "function") {
      return globalThis.rcSetIconText(el, iconName, label, size);
    }
    el.textContent = label;
    return el;
  }

  function syncTopBadge(count) {
    const actions = document.querySelector(".topbar .top-actions");
    if (!actions) return;
    if (!badgeEl) {
      badgeEl = make("button", "button quiet theme-trigger");
      badgeEl.type = "button";
      badgeEl.id = "rc-phone-pair-badge";
      badgeEl.dataset.labs = "";
      badgeEl.hidden = true;
      badgeEl.title = "Manage paired phones & QR bridge";
      badgeEl.addEventListener("click", () => openModal());
      const anchor = document.getElementById("rc-studio-hub-wrap")?.nextSibling || actions.firstChild;
      actions.insertBefore(badgeEl, anchor);
    }
    if (count > 0) {
      badgeEl.hidden = false;
      setIco(badgeEl, "phone", `${count} phone${count === 1 ? "" : "s"}`, 13);
    } else {
      badgeEl.hidden = true;
    }
  }

  function deliverPhonePrompt(item) {
    const promptEl = document.getElementById("prompt");
    const composerForm = document.getElementById("composer");
    if (!promptEl || !item || !item.prompt) return;
    promptEl.value = item.prompt;
    promptEl.dispatchEvent(new Event("input", { bubbles: true }));
    if (item.auto_send) {
      if (composerForm && typeof composerForm.requestSubmit === "function") {
        composerForm.requestSubmit();
      } else {
        const sendBtn = document.getElementById("send");
        sendBtn?.click();
      }
    }
  }

  function ensurePhonePolling() {
    if (!phonePollTimer) {
      phonePollTimer = setInterval(pollBackground, 3000);
    }
  }

  function stopPhonePolling() {
    if (phonePollTimer) {
      clearInterval(phonePollTimer);
      phonePollTimer = null;
    }
  }

  async function pollBackground() {
    if (!token() || document.hidden) return;
    try {
      const st = await api("GET", "/api/phone-pair");
      activeState = st;
      const devices = Array.isArray(st.paired_devices) ? st.paired_devices : [];
      syncTopBadge(devices.length);
      if (st.active && Number(st.pending_prompts || 0) > 0) {
        const drained = await api("GET", "/api/phone-pair/inbox");
        for (const item of drained.prompts || []) {
          deliverPhonePrompt(item);
        }
      }
      const modalOpen = Boolean(modalEl && !modalEl.hidden);
      if (modalOpen) {
        renderModalBody(st);
      }
      if (st.active || devices.length > 0 || modalOpen) {
        ensurePhonePolling();
      } else {
        stopPhonePolling();
      }
    } catch {
      stopPhonePolling();
    }
  }

  function qrImgSrc(pairUrl) {
    const tok = token();
    const qs = new URLSearchParams({ url: pairUrl });
    if (tok) qs.set("token", tok);
    return `/api/phone-pair/qr.svg?${qs.toString()}`;
  }

  function renderModalBody(st) {
    const body = modalEl?.querySelector(".rc-phone-modal-body");
    if (!body) return;
    body.replaceChildren();

    const candidates = Array.isArray(st.candidates) ? st.candidates : [];
    if (!selectedUrl || !candidates.some((c) => c.pair_url === selectedUrl)) {
      selectedUrl = st.selected_url || (candidates[0]?.pair_url ?? "");
    }

    if (st.active && st.ticket_active && selectedUrl) {
      if (candidates.length > 1) {
        const tabs = make("div", "rc-phone-tabs");
        tabs.style.display = "flex";
        tabs.style.gap = "8px";
        tabs.style.marginBottom = "12px";
        tabs.style.flexWrap = "wrap";
        for (const cand of candidates) {
          const tab = make(
            "button",
            cand.pair_url === selectedUrl ? "button primary" : "button quiet",
            cand.label,
          );
          tab.type = "button";
          tab.addEventListener("click", () => {
            selectedUrl = cand.pair_url;
            renderModalBody(st);
          });
          tabs.append(tab);
        }
        body.append(tabs);
      }

      const qrWrap = make("div", "rc-phone-qr-card");
      qrWrap.style.display = "flex";
      qrWrap.style.flexDirection = "column";
      qrWrap.style.alignItems = "center";
      qrWrap.style.gap = "10px";
      qrWrap.style.padding = "16px";
      qrWrap.style.borderRadius = "14px";
      qrWrap.style.background = "rgba(255,255,255,0.03)";
      qrWrap.style.border = "1px solid rgba(255,255,255,0.09)";

      const img = make("img", "rc-phone-qr-img");
      img.width = 240;
      img.height = 240;
      img.alt = "Scan with iPhone or Android camera to pair";
      img.src = (st.qr_data_urls && st.qr_data_urls[selectedUrl]) || st.qr_data_url || qrImgSrc(selectedUrl);
      img.style.borderRadius = "12px";

      const urlCode = make("code", "rc-phone-url", selectedUrl);
      urlCode.style.fontSize = "12px";
      urlCode.style.wordBreak = "break-all";
      urlCode.style.opacity = "0.85";

      const btnRow = make("div");
      btnRow.style.display = "flex";
      btnRow.style.gap = "8px";
      const copyBtn = make("button", "button quiet", "Copy Link");
      copyBtn.type = "button";
      copyBtn.addEventListener("click", async () => {
        try {
          await navigator.clipboard.writeText(selectedUrl);
          copyBtn.textContent = "Copied ✓";
          setTimeout(() => { copyBtn.textContent = "Copy Link"; }, 1600);
        } catch {}
      });
      const refreshBtn = make("button", "button quiet", "↻ New Single-Use QR");
      refreshBtn.type = "button";
      refreshBtn.addEventListener("click", () => startNewQr());
      btnRow.append(copyBtn, refreshBtn);

      const hint = make(
        "p",
        null,
        "Point your iPhone or Android camera at the QR code. Single-use ticket expires in 5 minutes; your dashboard stays loopback-isolated and every phone session is revocable.",
      );
      hint.style.margin = "4px 0 0";
      hint.style.fontSize = "12.5px";
      hint.style.opacity = "0.75";
      hint.style.textAlign = "center";

      qrWrap.append(img, urlCode, btnRow, hint);
      body.append(qrWrap);
    } else {
      const expiredCard = make("div");
      expiredCard.style.padding = "16px";
      expiredCard.style.textAlign = "center";
      const msg = make(
        "p",
        null,
        st.active
          ? "The single-use QR ticket was scanned or expired. Generate another QR to pair an additional phone."
          : "Phone Bridge is closed (0 LAN ports open).",
      );
      const genBtn = make("button", "button primary", "Generate 2-Second Pairing QR");
      setIco(genBtn, "phone", "Generate 2-Second Pairing QR", 14);
      genBtn.type = "button";
      genBtn.addEventListener("click", () => startNewQr());
      expiredCard.append(msg, genBtn);
      body.append(expiredCard);
    }

    const devices = Array.isArray(st.paired_devices) ? st.paired_devices : [];
    const devSec = make("div");
    devSec.style.marginTop = "16px";
    const devHead = make("div");
    devHead.style.display = "flex";
    devHead.style.justifyContent = "space-between";
    devHead.style.alignItems = "center";
    devHead.append(make("strong", null, `Paired Phones (${devices.length})`));
    if (st.active) {
      const stopBtn = make("button", "button quiet", "Stop Bridge & Revoke All");
      stopBtn.type = "button";
      stopBtn.addEventListener("click", async () => {
        await api("DELETE", "/api/phone-pair");
        selectedUrl = "";
        await pollBackground();
      });
      devHead.append(stopBtn);
    }
    devSec.append(devHead);

    if (devices.length === 0) {
      const none = make("p", null, "No phones paired right now.");
      none.style.fontSize = "13px";
      none.style.opacity = "0.7";
      devSec.append(none);
    } else {
      for (const dev of devices) {
        const row = make("div");
        row.style.display = "flex";
        row.style.justifyContent = "space-between";
        row.style.alignItems = "center";
        row.style.padding = "8px 10px";
        row.style.marginTop = "6px";
        row.style.borderRadius = "10px";
        row.style.background = "rgba(255,255,255,0.04)";
        const devLabel = make("span", null);
        setIco(devLabel, "phone", `${dev.label} · ${dev.remote_ip}`, 13);
        row.append(devLabel);
        const rev = make("button", "button quiet", "Revoke");
        rev.type = "button";
        rev.addEventListener("click", async () => {
          await api("DELETE", `/api/phone-pair/devices/${encodeURIComponent(dev.id)}`);
          await pollBackground();
        });
        row.append(rev);
        devSec.append(row);
      }
    }
    body.append(devSec);
  }

  async function startNewQr() {
    const st = await api("POST", "/api/phone-pair", {});
    activeState = st;
    selectedUrl = st.selected_url || "";
    syncTopBadge((st.paired_devices || []).length);
    renderModalBody(st);
  }

  function ensureModal() {
    if (modalEl) return modalEl;
    modalEl = make("div", "rc-studio-modal-backdrop");
    modalEl.id = "rc-phone-pair-modal";
    modalEl.hidden = true;
    modalEl.style.position = "fixed";
    modalEl.style.inset = "0";
    modalEl.style.zIndex = "9500";
    modalEl.style.background = "rgba(5, 6, 10, 0.72)";
    modalEl.style.display = "flex";
    modalEl.style.alignItems = "center";
    modalEl.style.justifyContent = "center";
    modalEl.style.padding = "16px";

    const card = make("div", "rc-phone-modal-card");
    card.style.width = "min(460px, 100%)";
    card.style.maxHeight = "90vh";
    card.style.overflow = "auto";
    card.style.background = "#14151c";
    card.style.border = "1px solid rgba(255,255,255,0.12)";
    card.style.borderRadius = "16px";
    card.style.padding = "18px";
    card.style.boxShadow = "0 24px 64px rgba(0,0,0,0.6)";

    const header = make("div");
    header.style.display = "flex";
    header.style.justifyContent = "space-between";
    header.style.alignItems = "center";
    header.style.marginBottom = "12px";
    const hTitle = make("strong", null);
    setIco(hTitle, "phone", "2-Second QR Phone Pairing", 15);
    header.append(hTitle);
    const closeBtn = make("button", "button quiet", "Close");
    closeBtn.type = "button";
    closeBtn.addEventListener("click", () => {
      modalEl.hidden = true;
      modalEl.style.display = "none";
    });
    header.append(closeBtn);

    const body = make("div", "rc-phone-modal-body");
    card.append(header, body);
    modalEl.append(card);
    modalEl.addEventListener("click", (ev) => {
      if (ev.target === modalEl) {
        modalEl.hidden = true;
        modalEl.style.display = "none";
      }
    });
    document.body.append(modalEl);
    return modalEl;
  }

  async function openModal() {
    const el = ensureModal();
    el.hidden = false;
    el.style.display = "flex";
    ensurePhonePolling();
    const body = el.querySelector(".rc-phone-modal-body");
    if (body) body.replaceChildren(make("p", null, "Generating single-use QR pairing ticket…"));
    try {
      await startNewQr();
    } catch (err) {
      if (body) body.replaceChildren(make("p", null, `Could not start Phone Bridge: ${err.message}`));
    }
  }

  function boot() {
    globalThis.RecodePhonePair = { openModal, refresh: pollBackground };
    setTimeout(pollBackground, 800);
  }

  // A labs feature: it starts when the labs switch is on (labs.js).
  const start = () => (globalThis.RecodeLabs ? globalThis.RecodeLabs.whenOn(boot) : boot());
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", start, { once: true });
  } else {
    start();
  }
})();

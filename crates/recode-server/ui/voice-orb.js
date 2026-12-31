"use strict";
// Voice, sharing and notifications: one sheet with a page for each. What is said goes into the open chat, links let others
// read this chat or write in it, and the last page is for the windows of this Mac that an agent may see.
(() => {
  if (window.RecodeRoamVoice) return;

  // The page "Voice" while it is in sight: its button and its two texts.
  let view = null;
  let orbState = "idle"; // idle | hearing | thinking | speaking
  let recognition = null;
  let wakeLock = null;
  let currentAudio = null;
  let currentAudioUrl = null;

  function token() {
    try { return sessionStorage.getItem("recode-session-token") || ""; } catch { return ""; }
  }

  function authHeaders(isWrite) {
    const h = {};
    const t = token();
    if (t) h["Authorization"] = `Bearer ${t}`;
    if (isWrite) h["Content-Type"] = "application/json";
    return h;
  }

  async function api(path, method = "GET", body = null) {
    const opts = { method, credentials: "same-origin", headers: authHeaders(method !== "GET") };
    if (body !== null) opts.body = JSON.stringify(body);
    const res = await fetch(path, opts);
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.message || data.error || `HTTP ${res.status}`);
    return data;
  }

  function ensureStylesheet() {
    if (document.querySelector('link[href="/voice-orb.css"]')) return;
    const link = document.createElement("link");
    link.rel = "stylesheet";
    link.href = "/voice-orb.css";
    document.head.appendChild(link);
  }

  async function registerLivePwa() {
    if (!("serviceWorker" in navigator)) return;
    const isSecure = location.protocol === "https:" || location.hostname === "127.0.0.1" || location.hostname === "localhost";
    if (!isSecure) return;
    try {
      await navigator.serviceWorker.register("/sw.js", { scope: "/" });
    } catch {}
  }

  /** A text that another app shared with this one is added to what is in the message box, once. */
  function handleShareTargetParams() {
    const params = new URLSearchParams(location.search);
    const names = ["shared_title", "shared_text", "shared_url"];
    const shared = names.map((name) => params.get(name)).filter(Boolean).join("\n");
    const box = document.getElementById("prompt");
    if (!shared || !box) return;
    box.value = [box.value, shared].filter((part) => part.trim()).join("\n\n");
    box.dispatchEvent(new Event("input", { bubbles: true }));
    for (const name of names) params.delete(name);
    const rest = params.toString();
    history.replaceState(history.state, "", `${location.pathname}${rest ? `?${rest}` : ""}${location.hash}`);
  }

  // ---- talk ---------------------------------------------------------------------------------------------------------

  /** What a press does in each state, and what stands below the button. */
  const STATES = {
    idle: ["Talk", "Press the circle and say what should be done. It is sent to this chat."],
    hearing: ["Stop listening", "Listening. Press again when you are done."],
    thinking: ["Sending", "Sending…"],
    speaking: ["Interrupt", "Reading aloud. Press to answer."],
  };

  function setOrbState(next, said = "") {
    orbState = next;
    if (!view) return;
    const [name, about] = STATES[next];
    view.orb.className = `rc-voice-orb is-${next}`;
    view.orb.setAttribute("aria-label", name);
    view.orb.title = name;
    view.label.textContent = said || about;
  }

  function stopSpeaking() {
    if (currentAudio) {
      try { currentAudio.pause(); } catch {}
      currentAudio = null;
    }
    if (currentAudioUrl) {
      try { URL.revokeObjectURL(currentAudioUrl); } catch {}
      currentAudioUrl = null;
    }
    try { window.speechSynthesis?.cancel(); } catch {}
  }

  function base64ToBytes(b64) {
    const raw = atob(b64);
    const out = new Uint8Array(raw.length);
    for (let i = 0; i < raw.length; i++) out[i] = raw.charCodeAt(i);
    return out;
  }

  function urlBase64ToUint8Array(b64url) {
    const pad = "=".repeat((4 - (b64url.length % 4)) % 4);
    const b64 = (b64url + pad).replace(/-/g, "+").replace(/_/g, "/");
    return base64ToBytes(b64);
  }

  async function acquireWakeLock() {
    try {
      if (navigator.wakeLock && !wakeLock) {
        wakeLock = await navigator.wakeLock.request("screen");
      }
    } catch {}
  }

  function releaseWakeLock() {
    if (wakeLock) {
      try { void wakeLock.release(); } catch {}
      wakeLock = null;
    }
  }

  function unlockAudio() {
    try {
      const AC = window.AudioContext || window.webkitAudioContext;
      if (AC) {
        const ctx = new AC();
        if (ctx.state === "suspended") void ctx.resume();
        void ctx.close();
      }
    } catch {}
  }

  async function speakText(text) {
    if (!text) return;
    stopSpeaking();
    setOrbState("speaking");
    try {
      const res = await api("/api/voice/speak", "POST", { text });
      if (!res.fallback && res.audio_base64) {
        const blob = new Blob([base64ToBytes(res.audio_base64)], { type: res.mime || "audio/mp4" });
        const url = URL.createObjectURL(blob);
        currentAudioUrl = url;
        const audio = new Audio(url);
        currentAudio = audio;
        const finish = () => {
          if (currentAudioUrl === url) {
            try { URL.revokeObjectURL(url); } catch {}
            currentAudioUrl = null;
          }
          setOrbState("idle");
        };
        audio.onended = finish;
        audio.onerror = finish;
        await audio.play();
        return;
      }
    } catch {}
    if ("speechSynthesis" in window) {
      const utter = new SpeechSynthesisUtterance(text);
      utter.onend = () => setOrbState("idle");
      utter.onerror = () => setOrbState("idle");
      window.speechSynthesis.speak(utter);
    } else {
      setOrbState("idle");
    }
  }

  const NOT_HEARD = {
    "not-allowed": "This page may not use the microphone. Allow it in the settings of the browser.",
    "service-not-allowed": "This page may not use the microphone. Allow it in the settings of the browser.",
    "audio-capture": "There is no microphone.",
    "no-speech": "Nothing was heard. Press the circle to try again.",
    network: "The speech service of the browser does not answer.",
  };

  async function toggleVoiceListen() {
    unlockAudio();
    // A press while something is read aloud ends that, and listens.
    if (orbState === "speaking") stopSpeaking();
    if (orbState === "hearing" && recognition) {
      try { recognition.stop(); } catch {}
      return;
    }
    if (orbState === "thinking") return;
    const SR = window.SpeechRecognition || window.webkitSpeechRecognition;
    if (!SR) return setOrbState("idle", "This browser cannot listen. Write in the message box instead.");
    const rec = new SR();
    rec.lang = navigator.language || "en-US";
    rec.interimResults = true;
    rec.continuous = false;
    let [finalText, wrong] = ["", ""];
    rec.onresult = (ev) => {
      let interim = "";
      for (let i = ev.resultIndex; i < ev.results.length; i++) {
        const chunk = ev.results[i][0]?.transcript || "";
        if (ev.results[i].isFinal) finalText += `${chunk} `;
        else interim += chunk;
      }
      if (view) view.transcript.textContent = (finalText + interim).trim();
    };
    rec.onerror = ({ error }) => { wrong = NOT_HEARD[error] || "It stopped listening. Press the circle to try again."; };
    rec.onend = async () => {
      recognition = null;
      releaseWakeLock();
      const text = finalText.trim();
      if (!text) return setOrbState("idle", wrong);
      setOrbState("thinking");
      // What is being written in the box stays there. What cannot be sent goes into the box, too.
      const isSent = await submitPromptText(text);
      setOrbState("idle", isSent === false ? "Not sent. It is in the message box." : "Sent to the chat.");
    };
    if (view) view.transcript.textContent = "";
    try {
      rec.start();
    } catch (error) {
      return setOrbState("idle", `It cannot listen. ${error.message}`);
    }
    recognition = rec;
    setOrbState("hearing");
    void acquireWakeLock();
  }

  /** The sheet is closed: nobody listens on, and what was said until then is not sent. */
  function endTalk() {
    view = null;
    if (recognition) {
      recognition.onend = recognition.onerror = recognition.onresult = null;
      try { recognition.abort(); } catch {}
      recognition = null;
    }
    releaseWakeLock();
    stopSpeaking();
    orbState = "idle";
  }

  // ---- the sheet ----------------------------------------------------------------------------------------------------

  function btn(label, cls, onClick, title) {
    const b = partOf("button", cls, label);
    b.type = "button";
    if (title) b.title = title;
    b.addEventListener("click", () => onClick(b));
    return b;
  }

  const line = (text) => partOf("p", "", text);
  function placeForErrors() {
    const wrong = partOf("p", "sheet-wrong");
    wrong.setAttribute("role", "alert");
    wrong.hidden = true;
    return wrong;
  }
  /** Does `work` and says in `wrong` what went wrong. The button `b` waits meanwhile. */
  async function attempt(wrong, work, b = null) {
    if (b) b.disabled = true;
    wrong.hidden = true;
    try {
      await work();
    } catch (error) {
      wrong.textContent = error.message;
      wrong.hidden = false;
    } finally {
      if (b) b.disabled = false;
    }
  }

  function talkPage() {
    const orb = btn("", "rc-voice-orb is-idle", toggleVoiceListen);
    orb.id = "rc-voice-orb";
    const [label, transcript] = [line(""), line("")];
    label.setAttribute("role", "status");
    transcript.id = "rc-voice-transcript";
    view = { orb, label, transcript };
    setOrbState("idle");
    return partOf("div", "sheet-form",
      partOf("div", "rc-voice-stage", orb, label, transcript),
      line("Your browser turns what you say into text. Some browsers send the sound to their maker for that."));
  }

  const ROLES = {
    viewer: ["Read", "may read"],
    participant: ["Read and write messages", "may write messages"],
    editor: ["Write messages, pause and stop the agent", "may write messages, pause and stop the agent"],
  };

  function sharePage() {
    const name = Object.assign(textField({ value: "", placeholder: "Reviewer" }), { id: "rc-share-label" });
    const role = Object.assign(choiceField(Object.entries(ROLES).map(([id, [choice]]) => [id, choice])), { id: "rc-share-role" });
    const made = partOf("div", "sheet-form");
    made.hidden = true;
    const list = partOf("div", "rebot-list");
    const form = sheetForm([
      line("A link lets somebody else into this chat for 24 hours. It opens wherever this page can be reached."),
      sheetField("Name of the link", name),
      sheetField("Who has it may", role, "Whoever may write can have the agent change files and run commands, as far as your settings allow."),
      made,
    ], "Make link", async () => {
      const { share_url: url } = await api("/api/shares", "POST", { label: name.value.trim() || "Collaborator", role: role.value, scope: "session", ttl_secs: 86400 });
      made.replaceChildren(
        partOf("div", "field-with-button", partOf("code", "sheet-address", url), copyButton("Copy link", url)),
        line("It is shown only now. Give it only to people who may use it."));
      made.hidden = false;
      await showLinks();
    });
    const wrong = form.querySelector("[role=alert]");

    async function showLinks() {
      const { shares } = await api("/api/shares");
      const links = (shares || []).filter((one) => !one.revoked);
      list.replaceChildren(...links.map((one) => partOf("article", "rebot-card",
        partOf("div", "rebot-card-top", partOf("div", "rebot-card-title", one.label),
          btn("Stop sharing", "button btn-xs", (b) => attempt(wrong, async () => {
            await api(`/api/shares/${encodeURIComponent(one.id)}`, "DELETE");
            await showLinks();
          }, b), "The link stops working at once")),
        partOf("div", "rebot-card-meta", `Who has it ${(ROLES[one.role] ?? ["", `is ${one.role}`])[1]}${one.expires_ms ? `, until ${new Date(one.expires_ms).toLocaleString([], { dateStyle: "medium", timeStyle: "short" })}` : ""}.`))));
      if (links.length === 0) list.replaceChildren(line("There are no links now."));
    }
    void attempt(wrong, showLinks);
    return partOf("div", "sheet-form", form, partOf("h3", "", "Links"), list);
  }

  /** Lets the server know this browser, for messages that come while the page is closed. It keeps the address, and sends
   *  none yet (push_api.rs): what this page promises does not depend on it. */
  async function subscribeToPushes() {
    await registerLivePwa();
    if (!("serviceWorker" in navigator) || !("PushManager" in window)) return;
    const reg = await navigator.serviceWorker.ready;
    const cfg = await api("/api/push/config");
    if (!cfg.vapid_public_key) return;
    const sub = await reg.pushManager.getSubscription() || await reg.pushManager.subscribe({
      userVisibleOnly: true,
      applicationServerKey: urlBase64ToUint8Array(cfg.vapid_public_key),
    });
    const { endpoint, keys } = sub.toJSON() ?? {};
    if (!endpoint || !keys?.p256dh || !keys?.auth) return;
    await api("/api/push/subscribe", "POST", { label: navigator.platform || "Browser PWA", endpoint, keys: { p256dh: keys.p256dh, auth: keys.auth } });
  }

  function notificationsPage() {
    const [state, wrong] = [line(""), placeForErrors()];
    state.setAttribute("role", "status");
    const turnOn = btn("Turn on notifications", "button primary", (b) => attempt(wrong, async () => {
      if (await Notification.requestPermission() !== "granted") throw new Error("The browser does not allow notifications of this page. Allow them in its settings.");
      desktopNotifyEnabled = true;
      document.getElementById("notify-toggle-btn")?.setAttribute("aria-pressed", "true");
      show();
      void subscribeToPushes().catch(() => {});
    }, b));
    const actions = partOf("div", "sheet-actions", turnOn);
    const show = () => {
      const [can, isOn] = ["Notification" in window && window.Notification, desktopNotifyEnabled && window.Notification?.permission === "granted"];
      actions.hidden = !can || isOn;
      state.textContent = !can ? "This browser cannot show notifications." : isOn ? "Notifications are on while this page is open." : "This browser can show a notification when an agent is done, while this page is open.";
    };
    show();
    const alerts = partOf("div", "sheet-actions", btn("Alerts on your phone", "button", () => globalThis.RecodeCloudOnboard.openPhoneAlerts()));
    alerts.hidden = !globalThis.RecodeCloudOnboard;
    return partOf("div", "sheet-form", state, wrong, actions, line("Alerts on your phone come while this page is closed, too."), alerts);
  }

  function windowsPage() {
    const [state, wrong] = [line("Loading…"), placeForErrors()];
    let now = null;
    const change = btn("", "button", (b) => attempt(wrong, async () => {
      await api("/api/computer-use/toggle", "POST", { enabled: !now.enabled, allowed_apps: now.allowed_apps || [] });
      await show();
    }, b));
    change.id = "rc-cu-toggle";
    const actions = partOf("div", "sheet-actions", change);
    actions.hidden = true;
    async function show() {
      now = await api("/api/computer-use/status");
      const [open, apps] = [(now.windows || []).length, now.allowed_apps || []];
      const allowed = `${apps.length > 0 ? `It is allowed, for windows of ${apps.join(", ")}.` : "It is allowed."} ${open} ${open === 1 ? "window is" : "windows are"} open now.`;
      state.textContent = !now.supported_platform ? "This works only on a Mac."
        : now.env_override ? `${allowed} RECODE_COMPUTER_USE=1 is set where Recodeing was started, so it cannot be changed here.`
          : now.enabled ? allowed : "It is not allowed.";
      change.textContent = now.enabled ? "Do not allow it" : "Allow it";
      actions.hidden = !now.supported_platform || now.env_override;
    }
    void attempt(wrong, show).then(() => { if (!now) state.hidden = true; });
    return partOf("div", "sheet-form",
      line("An agent can take pictures of the windows of this Mac, also of those behind others. It cannot press or write in them."),
      state, wrong, actions);
  }

  const PAGES = [["Voice", talkPage], ["Sharing", sharePage], ["Notifications", notificationsPage], ["Windows", windowsPage]];

  function open() {
    ensureStylesheet();
    const [tabs, room] = [partOf("div", "rebot-mode-seg sheet-pages"), partOf("div", "")];
    const show = (chosen) => {
      endTalk();
      const at = PAGES.findIndex(([name]) => name === chosen);
      [...tabs.children].forEach((tab, i) => {
        tab.classList.toggle("is-active", i === at);
        tab.setAttribute("aria-pressed", String(i === at));
      });
      room.replaceChildren(PAGES[at][1]());
    };
    tabs.append(...PAGES.map(([name]) => btn(name, "rebot-mode-opt", () => show(name))));
    openSheet("Voice, sharing and notifications", partOf("div", "sheet-form", tabs, room), { onClose: endTalk });
    show("Voice");
  }

  function init() {
    ensureStylesheet();
    void registerLivePwa();
    handleShareTargetParams();
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }

  window.RecodeRoamVoice = {
    async open() { open(); },
    toggleVoiceListen,
    speakText,
  };
})();

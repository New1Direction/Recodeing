"use strict";
// The page that a connected phone gets (`/mobile`, phone_bridge.rs; its styles are there): how the project stands, the app
// to try, a check of the standing checks, and a task for the open chat or for a remote agent.
(() => {
  function make(tag, cls, text) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text !== undefined && text !== null) el.textContent = String(text);
    return el;
  }

  async function api(method, path, body) {
    const headers = {};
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

  /** How the project stands. What the computer could not read is "unknown", never zero. */
  function pulseLine(p) {
    const counted = (n, one, many = `${one}s`) => (n == null ? `${many} unknown` : `${n} ${n === 1 ? one : many}`);
    return [
      p.project_name || "project unknown",
      p.branch || "branch unknown",
      p.changed_files == null ? "changed files unknown" : counted(p.changed_files, "file changed", "files changed"),
      counted(p.orbs_count, "remote agent"),
      counted(p.pins_count, "standing check"),
      counted(p.runtime_errors, "error in the app", "errors in the app"),
    ].join(", ");
  }

  /** What to say about the standing checks, as `/api/pins/verify` answered. */
  function pinsLine({ ok, total, passed }) {
    const text = total === 0
      ? "There are no standing checks yet. Add them on your computer."
      : `${passed} of ${total} standing checks hold.`;
    return { good: ok === true, text };
  }

  function mount() {
    const root = document.getElementById("remote-root");
    if (!root) return;

    const button = (name, cls) => Object.assign(make("button", cls, name), { type: "button" });
    const link = (name, cls, href) => Object.assign(make("a", cls, name), { href });
    const status = make("span", "pill", "Connecting…");
    const pulse = make("p", "stat", "Loading…");
    const app = link("Open the app", "btn primary", "/app-preview/");
    const shared = Object.assign(link("Open the shared chat", "btn", ""), { hidden: true });
    const check = button("Check all now", "btn");
    const task = make("textarea");
    task.placeholder = "Make the button green";
    task.setAttribute("aria-label", "Your task");
    const toChat = button("Send to the chat", "btn primary");
    const toAgent = button("Start remote agent", "btn");
    const said = make("p", "stat");
    said.setAttribute("role", "status");
    const say = (text, tone = "") => {
      said.className = `stat ${tone}`.trim();
      said.textContent = text;
    };

    async function refreshPulse() {
      try {
        const now = await api("GET", "/remote-api/pulse");
        status.className = "pill";
        status.textContent = now.device_label || "Connected";
        pulse.className = "stat";
        pulse.textContent = pulseLine(now);
        app.textContent = now.has_web_app ? "Open the app" : "Open the project's page";
        shared.hidden = !now.shared_room?.token;
        if (!shared.hidden) shared.href = `/shared/${encodeURIComponent(now.shared_room.token)}`;
      } catch (error) {
        status.className = "pill err";
        status.textContent = "Not connected";
        pulse.className = "stat err";
        pulse.textContent = error.message;
      }
    }

    async function send(mode) {
      const prompt = task.value.trim();
      if (!prompt) return say("Write what should be done first.", "err");
      toChat.disabled = toAgent.disabled = true;
      try {
        await api("POST", "/remote-api/prompt", { prompt, mode, auto_send: true });
        task.value = "";
        say(mode === "orb" ? "Your computer starts the remote agent. You see there how it goes." : "Sent. It goes into the chat that is open on your computer.", "ok");
        await refreshPulse();
      } catch (error) {
        say(`Not sent. ${error.message}`, "err");
      } finally {
        toChat.disabled = toAgent.disabled = false;
      }
    }
    toChat.addEventListener("click", () => send("mac_chat"));
    toAgent.addEventListener("click", () => send("orb"));

    check.addEventListener("click", async () => {
      check.disabled = true;
      say("Checking…");
      try {
        const answer = await api("POST", "/remote-api/pins-verify", {});
        if (answer.error) throw new Error(answer.message || answer.error);
        const { good, text } = pinsLine(answer);
        say(text, good ? "ok" : "err");
      } catch (error) {
        say(`The checks did not run. ${error.message}`, "err");
      } finally {
        check.disabled = false;
      }
    });

    const part = (tag, cls, ...content) => {
      const el = make(tag, cls);
      el.append(...content);
      return el;
    };
    root.replaceChildren(
      part("header", "top", make("strong", null, "Recodeing"), status),
      part("section", "card", make("h2", null, "On your computer"), pulse, part("div", "row", app, check, shared)),
      part("section", "card", make("h2", null, "Your task"), task, make("p", "stat", "The chat on your computer gets it, or a remote agent of its own."), part("div", "row", toChat, toAgent), said));
    refreshPulse();
    setInterval(refreshPulse, 4000);
  }

  globalThis.RecodePhoneRemote = { pulseLine, pinsLine };

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", mount, { once: true });
  } else {
    mount();
  }
})();

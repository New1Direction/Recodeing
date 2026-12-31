"use strict";
// The sheets for what runs beside the agent: a link to a page of a dev server, an app that stays on, and a Mac for builds.
// Home and the Bots screen open them with `openCloudSheet`, which loads this file for the first one. `bot` looks after what
// is made; without one the assistant of the project does. `done` runs after the sheet has done its work and closed.
(() => {
  async function api(method, path, body) {
    const res = await fetch(path, { method, credentials: "same-origin", headers: apiHeaders(true), body: JSON.stringify(body) });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.message || data.error || `The answer was ${res.status}.`);
    return data;
  }

  async function keeper(chosen) {
    const { bot } = chosen ? { bot: { id: chosen } } : await api("POST", "/api/bots/cloud/ensure-bot", {});
    if (!bot?.id) throw new Error("The assistant of this project could not be set up.");
    return encodeURIComponent(bot.id);
  }

  const finish = async (said, done) => {
    closeSheet();
    globalThis.RecodeAgentReady?.showOutcome?.(said);
    await done?.();
  };

  function previewLink({ ports = [], bot, done } = {}) {
    const name = textField({ required: true, placeholder: "Checkout" });
    const port = textField({ type: "number", min: "1024", max: "65535", required: true, placeholder: "3000" });
    const found = ports.map((one) => {
      const pick = partOf("button", "button quiet btn-xs", `Use ${one.port}`);
      pick.type = "button";
      pick.addEventListener("click", () => {
        port.value = String(one.port);
        name.value ||= `Port ${one.port}`;
      });
      return pick;
    });
    openSheet("New preview link", sheetForm([
      sheetField("Name", name),
      sheetField("Port of your dev server", port, "The page that runs there can then be opened on a phone, and commented on."),
      ...(found.length ? [partOf("div", "sheet-row", ...found)] : []),
    ], "Make the link", async () => {
      await api("POST", `/api/bots/${await keeper(bot)}/portals`, { name: name.value.trim(), target_port: Number(port.value) });
      await finish("The preview link is ready", done);
    }));
  }

  function alwaysOnApp({ bot, done } = {}) {
    const name = textField({ required: true, placeholder: "Team page" });
    const slug = textField({ required: true, placeholder: "team" });
    const command = textField({ required: true, placeholder: "npm start -- --port $PORT" });
    const folder = textField({ placeholder: "The project's folder" });
    openSheet("New always-on app", sheetForm([
      partOf("div", "orch-field-pair", sheetField("Name", name), sheetField("Address", slug, "It opens at /box/, followed by this.")),
      sheetField("Command that starts it", command, "It has to listen on the port in $PORT."),
      sheetField("Folder to start it in (optional)", folder),
    ], "Start the app", async () => {
      await api("POST", `/api/bots/${await keeper(bot)}/boxes`, {
        name: name.value.trim(), slug: slug.value.trim(), command: command.value.trim(), workdir: folder.value.trim() || undefined, auto_start: true,
      });
      await finish("The app starts", done);
    }));
  }

  /** `listen` puts a microphone beside the button, where the browser has one. */
  function changeApp({ app, listen, done }) {
    const words = textField({ rows: 3, required: true });
    const form = sheetForm([sheetField("What should be different", words)], "Send", async () => {
      const instruction = words.value.trim();
      if (!instruction) return;
      await api("POST", `/api/bots/cloud/boxes/${encodeURIComponent(app.slug)}/edit`, { instruction });
      await finish("Sent to its agent", done);
    });
    listen?.(form.querySelector(".sheet-actions"), words);
    openSheet(`Change ${app.name}`, form);
  }

  async function buildMac() {
    const body = partOf("div", "sheet-form", textIn("p", "Loading…"));
    openSheet("Connect a Mac for builds", body);
    try {
      const { command = "" } = await api("POST", "/api/bots/cloud/satellites/token", { name: "mac-mini", ttl_secs: 1800 });
      body.replaceChildren(
        textIn("p", "Run this on the Mac that is to build for macOS and iOS. It has to be on the same Tailscale network. It works once, within 30 minutes."),
        partOf("pre", "sheet-code", textIn("code", command)),
        partOf("div", "sheet-actions", copyButton("Copy the command", command, "button primary")),
      );
    } catch (error) {
      body.replaceChildren(partOf("p", "sheet-wrong", error.message));
    }
  }

  globalThis.RecodeCloudSheets = { previewLink, alwaysOnApp, changeApp, buildMac };
})();

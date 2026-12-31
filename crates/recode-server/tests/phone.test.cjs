"use strict";

// A phone that steers this computer: the sheet that connects it, the tasks that it sends into the open chat, and the
// small page that it gets.
const test = require("node:test");
const assert = require("node:assert/strict");
const { openWith, refused, words } = require("./at_the_page.cjs");
const { messages } = require("./whole_page.cjs");
const { oddWords } = require("./writing.cjs");

const PAIRED = {
  active: true, ticket_active: true, selected_url: "http://192.0.2.2:1/pair/t", pending_prompts: 0,
  candidates: [{ kind: "lan", label: "Same Wi-Fi (LAN)", pair_url: "http://192.0.2.2:1/pair/t" }, { kind: "loopback", label: "This Mac (Simulator / Local)", pair_url: "http://127.0.0.1:1/pair/t" }],
  paired_devices: [{ id: "phone_1", label: "iPhone", remote_ip: "192.0.2.9", last_seen_unix: 1 }],
};

/** A page whose clock also repeats things, with `file` started in it. */
async function withClock(file, answers, before = () => {}) {
  const page = await openWith([], answers);
  page.page.setInterval = (run, ms) => {
    const again = () => { run(); page.page.setTimeout(again, ms); };
    page.page.setTimeout(again, ms);
    return 1;
  };
  before(page);
  page.load(file);
  await page.settle();
  return page;
}

/** The page of the computer. `now` is what the server says about phones; a test changes it. */
async function computer(answers = {}, now = { ...PAIRED }) {
  const page = await withClock("phone-pair.js", { "GET /api/phone-pair": () => ({ ...now }), "POST /api/phone-pair": () => ({ ...now }), ...answers });
  await page.pass(1000);
  return { ...page, now, connect: async () => { await page.page.RecodePhonePair.openModal(); await page.settle(); } };
}

test("a task of the phone goes into the open chat, and what is being written here stays", async () => {
  const inbox = [{ prompt: "Make it green", auto_send: true }];
  const { now, type, pass, line, $ } = await computer({ "GET /api/phone-pair/inbox": () => ({ prompts: inbox.splice(0) }) });
  type("and then the prices");
  now.pending_prompts = 1;
  await pass(3100);
  assert.deepEqual(messages(line()), ["Make it green"]);
  assert.equal($("prompt").value, "and then the prices");
});

test("a task of the phone is for the agent, also when it begins like a command of this computer", async () => {
  const inbox = [{ prompt: "!touch made-by-phone", auto_send: true }, { prompt: "/clear", auto_send: true }];
  const { now, pass, line, asked } = await computer({ "GET /api/phone-pair/inbox": () => ({ prompts: inbox.splice(0) }) });
  now.pending_prompts = 2;
  await pass(3100);
  assert.deepEqual(messages(line()), ["!touch made-by-phone", "/clear"]);
  assert.deepEqual(asked.filter((one) => /exec|shell|console/.test(one.what)), []);
});

test("a task of the phone comes in while nobody looks at the page, and after a look that failed", async () => {
  let isDown = false;
  const inbox = [{ prompt: "Make it green", auto_send: true }];
  const { document, pass, line } = await computer({
    "GET /api/phone-pair": () => (isDown ? { code: 500, message: "busy" } : { ...PAIRED, pending_prompts: inbox.length }),
    "GET /api/phone-pair/inbox": () => ({ prompts: inbox.splice(0) }),
  });
  assert.equal(messages(line()).length, 1);
  inbox.push({ prompt: "Make it red", auto_send: true });
  document.hidden = true;
  isDown = true;
  await pass(3100);
  assert.equal(messages(line()).length, 1, "this look failed");
  isDown = false;
  await pass(3100);
  assert.equal(messages(line()).length, 2);
});

test("each press in the sheet that fails says why", async () => {
  const { connect, press, wrong, page } = await computer({ "DELETE /api/phone-pair": refused("It is in use."), "DELETE /api/phone-pair/devices/phone_1": refused("It is gone.") });
  await connect();
  for (const [name, message] of [["Turn off", "It is in use."], ["Disconnect", "It is gone."]]) {
    await press(name);
    assert.equal(wrong(), message);
  }
  page.closeSheet();
  const without = await computer({ "POST /api/phone-pair": refused("There is no network.") });
  await without.connect();
  assert.equal(without.wrong(), "There is no network.");
  assert.ok(without.named("Make a code"), "it can be tried again");
});

test("the sheet stays as it is until something changes", async () => {
  const { connect, press, named, now, pass, sheet } = await computer();
  await connect();
  await press("This computer");
  assert.match(words(sheet()), /http:\/\/127\.0\.0\.1:1\/pair\/t/);
  const button = named("New code");
  now.paired_devices = [{ ...PAIRED.paired_devices[0], last_seen_unix: 2 }];
  await pass(3100);
  assert.equal(named("New code"), button, "it would lose the focus otherwise");
  Object.assign(now, { ticket_active: false, paired_devices: [...PAIRED.paired_devices, { id: "phone_2", label: "Android", remote_ip: "192.0.2.10" }] });
  await pass(3100);
  assert.match(words(sheet()), /The code was used, or its time is up\..*iPhone.*Android/);
  assert.deepEqual(oddWords(sheet()), []);
});

// ---- the page of the phone --------------------------------------------------------------------------

const PULSE = { device_label: "iPhone", project_name: "app", branch: "main", changed_files: 1, orbs_count: 1, pins_count: 2, runtime_errors: 0, has_web_app: true, shared_room: { token: "room" } };

async function onPhone(answers = {}) {
  let root;
  const page = await withClock("phone-remote.js", { "GET /remote-api/pulse": () => PULSE, ...answers }, ({ document }) => {
    root = Object.assign(document.createElement("div"), { id: "remote-root" });
    document.body.append(root);
  });
  return { ...page, root, read: () => words(root), tap: (name) => page.press(name, root), box: root.querySelector("textarea") };
}

test("the phone's page says how it stands in plain words", async () => {
  const { root, read } = await onPhone();
  assert.match(read(), /app, main, 1 file changed, 1 remote agent, 2 standing checks, 0 errors in the app/);
  assert.deepEqual(oddWords(root), []);
});

test("a task is sent from the phone, and an empty or refused one says so", async () => {
  const { tap, box, sent, read, root } = await onPhone({ "POST /remote-api/prompt": ({ body }) => (body.mode === "orb" ? { code: 503, message: "No worker is free." } : { ok: true }) });
  await tap("Send to the chat");
  assert.match(read(), /Write what should be done first\./);
  box.value = "Make it green";
  await tap("Start remote agent");
  assert.match(read(), /Not sent\. No worker is free\./);
  assert.equal(box.value, "Make it green");
  await tap("Send to the chat");
  assert.deepEqual(sent("POST /remote-api/prompt"), ["orb", "mac_chat"].map((mode) => ({ prompt: "Make it green", mode, auto_send: true })));
  assert.match(read(), /Sent\. It goes into the chat that is open on your computer\./);
  assert.deepEqual(oddWords(root), []);
});

test("a lost connection is said until it is back, and takes nothing else away", async () => {
  let down = false;
  const { tap, box, pass, read, root } = await onPhone({ "GET /remote-api/pulse": () => (down ? { code: 502, message: "Your computer does not answer." } : PULSE), "POST /remote-api/prompt": () => ({ ok: true }) });
  box.value = "Make it green";
  await tap("Send to the chat");
  down = true;
  await pass(4100);
  assert.match(read(), /Not connected.*Your computer does not answer\..*Sent\./);
  assert.deepEqual(oddWords(root), []);
  down = false;
  await pass(4100);
  assert.doesNotMatch(read(), /does not answer/);
});

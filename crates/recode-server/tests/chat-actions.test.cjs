"use strict";

// What is begun in one chat ends in it, whichever chat is on the screen by the time the dashboard answers. Above all a
// message: it goes to the agent of the chat in which it was sent, or to none.
const test = require("node:test");
const assert = require("node:assert/strict");
const {
  atWork, dashboard, entryOf, messages, openPage, piece, reply, say, show, system, takes, withSecond,
} = require("./whole_page.cjs");
const { IN_GIT } = require("./changes_page.cjs");
const { Event } = require("./small_dom.cjs");

/** An answer of the dashboard that comes when the test gives it. */
function held() {
  let give;
  const answer = new Promise((resolve) => { give = resolve; });
  return { answer: () => answer, give };
}

const ended = [system("turn_finished", { stop_reason: "end_turn" }), system("idle")];
const buttons = (page, words) => page.document.querySelectorAll("button").filter((one) => one.textContent.trim() === words);

/** A chat whose agent has answered its first message. */
async function atRest(answers, answer = "Done.") {
  const { page, a } = await atWork("Fix the limiter", { answers });
  a.keep(reply(answer), ...ended);
  await page.pass(50);
  return { page, a };
}

/** A new chat is on the screen, with a draft in its box. */
async function openAnother(page) {
  page.$("rail-new-chat-btn").click();
  await page.settle();
  const b = page.line().open({ chat: "chat-1" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  page.type("a draft");
  await page.pass(50);
  return b;
}

/** `begin` asks the dashboard for `where` in the first chat. The answer comes when a second chat is on the screen, and
    nothing there changes. */
async function endsInItsChat({ where, answer, begin, answers = {}, text }) {
  const later = held();
  const { page, a } = await atRest({ ...answers, [where]: later.answer }, text);
  await begin(page, a);
  await page.settle();
  assert.equal(page.asked.filter((one) => one.what === where).length, 1, `${where} was asked`);
  const b = await openAnother(page);
  const before = page.screen();
  later.give(answer);
  await page.pass(200);
  assert.ok(page.screen() === before, `the answer to ${where} changed the other chat`);
  assert.equal(page.$("prompt").value, "a draft");
  assert.deepEqual(b.got, [], "the other agent got nothing");
  for (const one of page.asked.filter(({ what }) => what === where)) assert.equal(one.headers["x-recode-chat"], "chat-a", where);
  return { page, a, b };
}

test("a plan that was approved goes to the agent that made it", async () => {
  const partner = {
    orchestrator_provider: "anthropic", orchestrator_model: "claude-opus-5-5",
    subagent_provider: "gemini", subagent_model: "gemini-4-neon", models: [],
  };
  const answers = { "POST /api/orchestrator/models": () => ({ ...partner, available_models: [] }) };
  for (const [words, where] of [
    ["Approve & Execute", "POST /api/orchestrator"],
    ["Execute on gemini-4-neon", "POST /api/orchestrator/models"],
    ["Execute thoroughly", "POST /api/orchestrator"],
  ]) {
    const { page, a } = await endsInItsChat({
      where,
      answer: where.endsWith("models") ? answers[where]() : {},
      answers: { ...answers, "POST /api/orchestrator": () => ({}) },
      begin: async (page, a) => {
        page.of(`renderProvidersModal(${JSON.stringify(partner)})`);
        page.of('renderOrchestratorUi("plan")');
        await say(page, "Plan it");
        takes(a);
        a.keep(reply("I change the limiter.", "msg_2"), ...ended);
        await page.pass(50);
        const [button] = buttons(page, words);
        assert.ok(button, words);
        button.click();
      },
    });
    assert.equal(messages(a).length, 3, `${words}: ${messages(a)}`);
    assert.match(messages(a).at(-1), /^Approved\. /);
    assert.equal(page.of("activeOrchestrator"), "smart", "the other chat keeps its mode");
    show(page, "Fix the limiter");
    assert.ok(page.thread().includes("Approved."), words);
    assert.equal(page.of("activeOrchestrator"), words === "Execute thoroughly" ? "deep" : "smart", words);
  }
});

test("helpers that were asked in a chat answer there", async () => {
  for (const [command, where, answer, words] of [
    ["/oracle why", "POST /api/agents/oracle", { summary: "Because of the window." }, "Because of the window."],
    ["/librarian limiter", "POST /api/agents/librarian", { summary: "It is in src/limit.mjs.", matches: [] }, "It is in src/limit.mjs."],
    ["/oracle why", "POST /api/agents/oracle", { code: 500, message: "No model." }, "No model."],
    ["/librarian limiter", "POST /api/agents/librarian", { code: 500, message: "No index." }, "No index."],
  ]) {
    const { page } = await endsInItsChat({
      where, answer,
      begin: (page) => {
        page.loadsParts("librarian");
        return say(page, command);
      },
    });
    show(page, "Fix the limiter");
    assert.ok(page.thread().includes(words), `${command}: ${words}`);
    assert.equal(page.$("state").textContent, "Ready");
  }
});

test("a change of the settings is said in the chat that has them now", async () => {
  for (const [command, where, answer, words] of [
    ["/mode thorough", "POST /api/orchestrator", {}, "Mode updated"],
    ["/perm dev", "POST /api/permissions", { gate_mode: "dev", label: "Dev" }, "Permissions updated"],
  ]) {
    const later = held();
    const { page, b } = await (async () => {
      const { page } = await atRest({ [where]: later.answer });
      await say(page, command);
      await page.settle();
      return { page, b: await openAnother(page) };
    })();
    later.give(answer);
    await page.pass(200);
    assert.ok(!page.thread().includes(words), `${command} is not said in the other chat`);
    assert.deepEqual(b.got, []);
    show(page, "Fix the limiter");
    if (page.asked.some((one) => one.what === where)) assert.ok(page.thread().includes(words), command);
    else assert.fail(`${where} was not asked: ${page.asked.map((one) => one.what)}`);
  }
});

test("a mix of models is that of the chat for which it was chosen, and does not end its turn", async () => {
  const later = held();
  const { page, a } = await atWork("Fix the limiter", { answers: { "POST /api/orchestrator/models": later.answer } });
  page.of("void applyOrchestratorModels()");
  await page.settle();
  const b = await openAnother(page);
  const model = page.$("model").textContent;
  later.give({ orchestrator_provider: "anthropic", orchestrator_model: "claude-sonnet-5-6", available_models: [], models: [] });
  await page.pass(200);
  assert.equal(page.$("model").textContent, model);
  assert.equal(page.$("state").textContent, "Ready");
  show(page, "Fix the limiter");
  assert.match(page.$("model").textContent, /claude-sonnet-5-6/);
  // The dashboard says when a turn ended because of it. Until then the agent is at work.
  assert.equal(page.$("cut").disabled, false);
  assert.equal(a.readyState, 1);
  assert.deepEqual(b.got, []);
});

test("a fork replaces the chat that was forked", async () => {
  const forked = { take: { id: "take-2" }, start_missing: false, messages: [
    { type: "user", message: { content: [{ type: "text", text: "Fix the limiter" }] } }, reply("Done in the copy."),
  ] };
  const { page } = await endsInItsChat({ where: "POST /api/takes/fork", answer: forked, begin: (page) => say(page, "/fork try again") });
  show(page, "Fix the limiter");
  assert.ok(page.thread().includes("Done in the copy."));
  assert.equal(page.$("prompt").value, "try again");
  assert.equal(page.of("takeId"), "take-2");
});

test("a picture goes into the box of the chat in which it was picked", async () => {
  const { page } = await atRest({});
  const read = held();
  page.page.blobToDataUrl = read.answer;
  page.of("chatImages").encodeForUpload = async (dataUrl) => ({ dataUrl, mime: "image/png", width: 2, height: 1 });
  page.of('attachImageFile({ type: "image/png", name: "screen.png" })');
  await openAnother(page);
  const before = page.$("composer-attachments").textContent;
  read.give("data:image/png;base64,AA==");
  await page.pass(50);
  assert.equal(page.$("composer-attachments").textContent, before);
  assert.equal(page.of("pendingAttachments").length, 0);
  show(page, "Fix the limiter");
  assert.ok(page.$("composer-attachments").textContent.includes("screen.png"));
});

test("a loop goes on in its chat", async () => {
  const { page, a } = await atRest({});
  await say(page, "/ralph every test passes");
  takes(a);
  a.say(piece("Round one"));
  await page.pass(50);
  assert.equal(page.$("composer-ralph-pill").hidden, false);
  const b = await openAnother(page);
  assert.equal(page.$("composer-ralph-pill").hidden, true);
  const before = page.screen();
  a.keep(reply("One test fails.", "msg_2"), ...ended);
  await page.pass(200);
  assert.ok(page.screen() === before, "the next round changed the other chat");
  assert.match(messages(a).at(-1), /iteration 2 of 5/);
  takes(a);
  a.keep(reply("All pass.\nRALPH_DONE", "msg_3"), ...ended);
  await page.pass(200);
  assert.ok(!page.thread().includes("Ralph loop"));
  assert.deepEqual(b.got, []);
  assert.equal(messages(a).length, 3);
  show(page, "Fix the limiter");
  assert.ok(page.thread().includes("Ralph loop complete"));
});

test("a loop ends when its agent is stopped on another page", async () => {
  const { page, a } = await atRest({});
  await say(page, "/ralph every test passes");
  takes(a);
  a.keep(dashboard("stopping"), system("turn_finished", { stop_reason: "cancelled" }), system("idle"));
  await page.pass(200);
  assert.equal(messages(a).length, 2, "no other round begins");
  assert.match(page.thread(), /Ralph loop stopped/);
  assert.equal(page.$("composer-ralph-pill").hidden, true);
});

test("a loop ends when a turn of it fails", async () => {
  const { page, a } = await atRest({});
  await say(page, "/ralph every test passes");
  takes(a);
  a.keep(system("turn_failed", { error: "The model is busy." }), dashboard("closed", { message: "Session ended." }));
  await page.pass(200);
  assert.match(page.thread(), /Ralph loop stopped/);
  assert.equal(page.$("composer-ralph-pill").hidden, true);
  await say(page, "Only the docs, please");
  takes(a);
  a.keep(reply("Done.", "msg_2"), ...ended);
  await page.pass(200);
  assert.match(messages(a).at(-1), /Only the docs/, "no other round begins");
});

test("keep rolling is set for the chat in which it was chosen", async () => {
  const until = { command: "npm test", minutes: 30 };
  const { page } = await endsInItsChat({
    where: "POST /api/orchestrator",
    answer: { until },
    begin: (page) => void page.of(`pendingAction = sendKeepRolling(${JSON.stringify(until)})`),
  });
  assert.equal(page.$("keep-rolling-btn").textContent, "Keep rolling");
  show(page, "Fix the limiter");
  assert.equal(page.$("keep-rolling-btn").textContent, "Rolling");
});

test("what a tool recorded stands in the chat of its agent", async () => {
  const later = held();
  const { page, a } = await atWork("Test it", { answers: { "POST /api/media/recent": later.answer } });
  const call = { tool_use_id: "call_1", name: "execute_command", input: { command: "npx playwright test" } };
  a.keep(
    system("tool_started", call),
    { type: "user", tool: { name: call.name }, message: { content: [{ type: "tool_result", tool_use_id: "call_1", content: "1 passed" }] } },
  );
  await page.settle();
  assert.ok(page.asked.some((one) => one.what === "POST /api/media/recent"));
  await openAnother(page);
  const before = page.screen();
  later.give({ items: [{ path: "test-results/home.png", kind: "image" }] });
  await page.pass(200);
  assert.ok(page.screen() === before, "the picture is not in the other chat");
  show(page, "Test it");
  assert.ok(page.thread().includes("home.png"), page.thread());
});

test("a team that was sent for in a chat reports to its agent", async () => {
  const later = held();
  const { page, a } = await atRest({});
  page.page.RecodeSwarms = { init() {}, launchFromChat: later.answer };
  page.page.ensureSwarmsLoaded = async () => page.page.RecodeSwarms;
  page.load("project-tools.js");
  await say(page, "/swarm build the page");
  const b = await openAnother(page);
  page.$("at-palette").hidden = false;
  later.give({ coordinatorPrompt: "You lead the team." });
  await page.pass(200);
  assert.deepEqual(b.got, []);
  assert.equal(page.$("at-palette").hidden, false, "the files offered for the other draft stay");
  assert.equal(messages(a).at(-1), "You lead the team.");
  assert.equal(page.$("prompt").value, "a draft");
});

test("the receipt and the steps of a plan stand under the reply of their own chat", async () => {
  const { page, a } = await atWork("Plan it", {
    answers: { "GET /api/changes": () => ({ files: [{ path: "src/limit.mjs", added: 4, removed: 4 }] }), "GET /api/undo": () => ({ newest: { files: ["src/limit.mjs"] } }) },
  });
  page.load("plan-card.js");
  page.load("work-receipt.js");
  a.say(system("notice", { level: "info", text: "Model response for step 1 is arriving." }));
  await openAnother(page);
  const before = page.screen();
  a.keep(reply("# Plan\n\n1. Change the limiter\n2. Run the tests\n3. Look at the diff"), ...ended);
  await page.pass(500);
  assert.ok(page.screen() === before, "they are not in the other chat");
  show(page, "Plan it");
  await page.pass(500);
  const receipts = page.rows(".wr-card").filter((one) => one.textContent.includes("src/limit.mjs+4 -4"));
  assert.equal(receipts.length, 1, "the receipt");
  assert.equal(page.rows(".rc-plan-card").length, 1, "the steps");
});

test("Undo and Redo on a receipt are for a turn of the chat on the screen", async () => {
  const { page, a } = await atWork("Fix it", {
    answers: {
      "GET /api/undo": () => ({ newest: { files: ["src/limit.mjs"] } }),
      "POST /api/undo/apply": () => ({
        ok: true, left: ["notes.md"], outcome: { id: "turn-1", files_changed: ["src/limit.mjs"], missed: ["big.bin"] },
      }),
      "POST /api/undo/redo": () => ({ ok: true, outcome: { id: "turn-1" } }),
    },
  });
  page.load("work-receipt.js");
  a.say(system("notice", { level: "info", text: "Model response for step 1 is arriving." }));
  await openAnother(page);
  a.keep(reply("The window slides now."), ...ended);
  await page.pass(500);
  show(page, "Fix it");
  await page.pass(500);
  buttons(page, "Undo")[0].click();
  await page.pass(50);
  const [stays] = page.rows(".wr-stays");
  assert.match(stays.textContent, /there is no copy: big\.bin\. Changed by another chat, .*: notes\.md$/);
  buttons(page, "Redo")[0].click();
  await page.pass(50);
  assert.equal(stays.textContent, "");
  const asked = page.asked.filter((one) => one.what.startsWith("POST /api/undo"));
  assert.deepEqual(asked.map((one) => [one.what, one.headers["x-recode-chat"], { ...one.body }]), [
    ["POST /api/undo/apply", "chat-a", {}],
    ["POST /api/undo/redo", "chat-a", { id: "turn-1" }],
  ]);
});

test("the steps of a plan go to the agent of their own chat, however soon the reader leaves it", async () => {
  const { page, a } = await atWork("Plan it");
  page.load("plan-card.js");
  a.say(system("notice", { level: "info", text: "Model response for step 1 is arriving." }));
  const b = await openAnother(page);
  a.keep(reply("# Plan\n\n1. Change the limiter\n2. Run the tests\n3. Look at the diff"), ...ended);
  await page.pass(500);
  show(page, "Plan it");
  buttons(page, "Build these steps")[0].click();
  show(page, "New chat");
  await page.pass(500);
  assert.deepEqual(messages(b), [], "the other agent got nothing");
  assert.equal(page.$("prompt").value, "a draft");
  assert.equal(messages(a).filter((one) => one.includes("Change the limiter")).length, 1);
});

test("the page names the models of the chat on the screen", async () => {
  const lead = (provider, model, helper) => ({
    orchestrator_provider: provider, orchestrator_model: model, subagent_provider: helper && "gemini", subagent_model: helper,
    models: [], providers: [], available_models: [
      { provider: "anthropic", model: "claude-opus-5-5" }, { provider: "anthropic", model: "claude-sonnet-5-6" },
    ],
  });
  const mixes = { "chat-a": lead("anthropic", "claude-opus-5-5"), "chat-1": lead("anthropic", "claude-sonnet-5-6", "gemini-4-neon") };
  const { page } = await atRest({
    "GET /api/providers": ({ headers }) => mixes[headers["x-recode-chat"]],
    "POST /api/orchestrator/models": ({ headers }) => mixes[headers["x-recode-chat"]],
  });
  const says = () => [page.$("model-select").value, page.$("insp-orch-models").textContent];
  const first = ["0", "Lead: claude-opus-5-5, helpers: the same"];
  const second = ["1", "Lead: claude-sonnet-5-6, helpers: gemini-4-neon"];
  assert.deepEqual(says(), first);
  await openAnother(page);
  assert.deepEqual(says(), first, "a new chat has the models of the one it was opened from");
  page.of("void applyOrchestratorModels()");
  await page.pass(50);
  assert.deepEqual(says(), second);
  show(page, "Fix the limiter");
  assert.deepEqual(says(), first);
  // The list of models was asked for in this chat, and comes when the other one is on the screen.
  page.of("void loadProviders(true)");
  show(page, "New chat");
  await page.pass(50);
  assert.deepEqual(says(), second);
  assert.equal(page.of("providersState").orchestrator_model, "claude-sonnet-5-6", "and so do the lists where they are chosen");
});

test("the output of a running command stands above the box of its own chat", async () => {
  const run = (command, seq) => ({
    active: true, running: true, command, run_seq: seq, elapsed_ms: 900, lines: [{ seq: 1, stream: "stdout", text: `${command} says` }],
  });
  const runs = { "chat-a": run("npm test", 1), "chat-1": null };
  const answer = ({ headers }) => runs[headers["x-recode-chat"]] ?? { active: false };
  const { page } = await atWork("Test it", {
    answers: { "GET /api/tools/stream?after_seq=0": answer, "GET /api/tools/stream?after_seq=1": answer },
  });
  page.load("live-steer.js");
  const dock = () => page.$("rc-live-steer-dock");
  const look = async () => {
    page.changed(page.$("state"));
    assert.ok(!dock() || dock().hidden || dock().textContent.includes("npm test") === (page.of("chatId") === "chat-a"), "at once");
    await page.settle();
    await page.page.RecodeLiveSteer.refresh();
  };
  await look();
  assert.equal(dock().hidden, false);
  assert.match(dock().textContent, /Running for 0\.9 s\$ npm test.*npm test says/);

  const b = await openAnother(page);
  await say(page, "How do I run it?");
  takes(b);
  b.say(piece("With npm"));
  await page.pass(50);
  await look();
  assert.equal(dock().hidden, true, "the agent on the screen runs nothing");
  runs["chat-1"] = run("npm start", 1);
  await look();
  assert.match(dock().textContent, /Running for 0\.9 s\$ npm start.*npm start says/);
  assert.ok(!dock().textContent.includes("npm test"));

  show(page, "Test it");
  await look();
  assert.match(dock().textContent, /Running for 0\.9 s\$ npm test.*npm test says/);
  assert.ok(!dock().textContent.includes("npm start"));
});

test("another project begins with one new chat, and what was not sent is in its box", async () => {
  const { page, a } = await atWork("Fix the limiter", {
    answers: { "POST /api/workspaces/switch": () => ({ current: "/work/other", current_name: "other", recent: [] }) },
  });
  const b = await openAnother(page);
  show(page, "Fix the limiter");
  page.type("and then the docs");
  page.$("prompt").setSelectionRange(8, 8);
  const before = page.lines.length;
  page.page.recodeSwitchWorkspace("/work/other");
  // The dashboard closes one of them. In the other, which was opened last, it begins again.
  a.say(dashboard("closed", { message: "Session ended." }));
  a.drop();
  await page.pass(1000);
  assert.deepEqual(page.lines.slice(before).map((line) => line.asks), [{}], "it joins the one chat that the dashboard has");
  page.line().open({ chat: "chat-1", project: "/work/other" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  assert.equal(b.readyState, 3);
  assert.equal(page.thread().includes("Fix the limiter"), false);
  assert.equal(page.$("prompt").value, "and then the docs\n\na draft", "that of the other chat below it");
  assert.equal(page.$("prompt").selectionStart, 8);
  assert.equal(page.list().length, 1);
  await page.enter();
  assert.deepEqual(messages(page.line()), ["and then the docs\n\na draft"]);
});

test("a picture of a message that waits is in the box of the new chat when another project is opened", async () => {
  const { page, a } = await atWork("Fix the limiter", { answers: { "POST /api/attachments": () => ({ relative_path: ".recode/a.png" }) } });
  page.of("pendingAttachments.push({ name: 'a.png', mime: 'image/png', dataUrl: 'data:image/png;base64,AAAA', width: 1, height: 1 })");
  await say(page, "keep this look");
  await page.settle();
  takes(a, { waits: true });
  page.page.recodeForgetOtherChats();
  assert.equal(page.$("prompt").value, "keep this look");
  assert.deepEqual([...page.of("pendingAttachments.map(({ name }) => name)")], ["a.png"]);
});

test("an empty chat with other settings is not taken for a new one", async () => {
  const { page } = await withSecond();
  const open = () => page.list().length;
  const before = open();
  page.$("rail-new-chat-btn").click();
  assert.equal(open(), before, "the empty one will do");
  for (const other of [
    "modelInUse = { provider: 'claude-agent', model: modelInUse.model }", "helperInUse = { provider: 'gemini', model: 'gemini-4-neon' }",
    "keepRolling = { command: 'npm test', minutes: 30 }",
  ]) {
    show(page, "Fix the limiter");
    page.of(other);
    const had = open();
    page.$("rail-new-chat-btn").click();
    await page.settle();
    assert.equal(open(), had + 1, other);
  }
});

test("a tab that shows a chat learns that another conversation is in it", async () => {
  const { page, a } = await atRest({});
  page.type("a draft");
  a.say(dashboard("replaced", { take_id: "take-2" }));
  await page.settle();
  const again = page.line();
  assert.notEqual(again, a);
  assert.deepEqual(again.asks, { chat: "chat-a", seen: String(a.number) });
  again.number = 40;
  again.open({ chat: "chat-a", take_id: "take-2", resumed: false });
  again.keep({ type: "user", message: { content: [{ type: "text", text: "Fix it another way" }] } }, reply("As you like."), system("idle"));
  again.say(dashboard("caught_up", { working: false }));
  await page.pass(50);
  assert.equal(page.rows().length, 2);
  assert.ok(page.thread().includes("As you like."));
  assert.equal(page.$("prompt").value, "a draft");
  assert.equal(page.of("takeId"), "take-2");
  assert.ok(entryOf(page, "Fix it another way"));

  // The page that forked it has the copy already.
  const forked = { take: { id: "take-3" }, messages: [reply("Done in the copy.")] };
  const own = await atRest({
    "POST /api/takes/fork": async () => {
      await null;
      own.a.say(dashboard("replaced", { take_id: "take-3" }));
      return forked;
    },
  });
  const { length } = own.page.lines;
  buttons(own.page, "Fork").at(-1).click();
  await own.page.pass(50);
  assert.ok(own.page.thread().includes("Done in the copy."));
  assert.equal(own.page.lines.length, length);
});

test("an empty chat that was never used goes when a saved one is opened from it", async () => {
  const page = openPage({
    answers: { "POST /api/takes/take-1/resume": () => ({ chat: "chat-7", take: { id: "take-1" }, messages: [] }) },
  });
  await page.settle();
  page.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  page.page.recodeResumeTake("take-1");
  await page.settle();
  page.line().open({ chat: "chat-7", take_id: "take-1" });
  page.line().keep({ type: "user", message: { content: [{ type: "text", text: "Write the docs" }] } }, reply("Written."), system("idle"));
  page.line().say(dashboard("caught_up", { working: false }));
  await page.pass(50);
  assert.ok(page.thread().includes("Written."));
  assert.equal(page.list().length, 1, page.$("rail-convs-list").textContent);
  assert.equal(page.lines[0].readyState, 3);
});

test("what another repository says about a question stands in the chat where it was asked", async () => {
  const later = held();
  const { page, a } = await atWork("Fix the limiter", { answers: { "POST /api/librarian/external": later.answer } });
  page.loadsParts("librarian");
  await say(page, "/librarian tokio-rs/axum how does merge work?");
  await page.settle();
  assert.match(page.$("state").textContent, /^Reading tokio-rs\/axum/);
  await openAnother(page);
  const before = page.screen();
  later.give({ repo: "tokio-rs/axum", commit: "1a2b3c", files_indexed: 40, engine: "llm", summary: "It joins the routes.", matches: [] });
  await page.pass(200);
  assert.ok(page.screen() === before, "the other chat changed");
  show(page, "Fix the limiter");
  assert.match(page.thread(), /It joins the routes\./);
  assert.match(page.$("state").textContent, /^Working/, "its agent is at work all the while");
  a.keep(reply("Done."), ...ended);
  await page.pass(50);
  assert.match(page.$("state").textContent, /^Ready/);
});

/** A new app is made in a folder of its own, and the dashboard opens that. */
const MADE = { ok: true, project_path: "/apps/cafe", project_name: "cafe", preview_url: "/app-preview/", kickoff_prompt: "Build this app" };

test("a new app gets its first message, and what was not sent stays in the box", async () => {
  const { page } = await withSecond({ answers: { "POST /api/apps/create": () => MADE } });
  page.type("a question for the second");
  show(page, "Fix the limiter");
  page.type("a correction for the first");
  page.load("preview-origin.js");
  page.load("app-creator.js");
  page.page.RecodeAppCreator.openNewApp("a cafe");
  const form = page.document.querySelectorAll("form").at(-1);
  for (const field of [...form.querySelectorAll("input"), ...form.querySelectorAll("select")]) field.value ??= "";
  form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  await page.pass(200);
  const line = page.line().open({ chat: "chat-1", project: "/apps/cafe" }, dashboard("caught_up", { working: false }));
  await page.pass(200);
  assert.deepEqual(messages(line), ["Build this app"]);
  assert.equal(page.$("prompt").value, "a correction for the first\n\na question for the second");
});

test("a starter app from Home begins with one new chat, and what was not sent is in its box", async () => {
  const { page, a, b } = await withSecond({ answers: { "POST /api/apps/create": () => MADE } });
  show(page, "Fix the limiter");
  page.type("and then the docs");
  page.load("experience-mode.js");
  const { BUSINESS_TEMPLATES, launchBusinessTemplate } = page.page.RecodeExperienceMode;
  const before = page.lines.length;
  const done = launchBusinessTemplate(Object.keys(BUSINESS_TEMPLATES)[0]);
  // The dashboard closes one of them. In the other, which was opened last, it begins again.
  a.say(dashboard("closed", { message: "Session ended." }));
  a.drop();
  b.say(dashboard("replaced", { take_id: null }));
  await done;
  await page.pass(1_000);
  assert.deepEqual(page.lines.slice(before).filter((line) => line.readyState === 0).map((line) => line.asks), [{}]);
  page.line().open({ chat: "chat-1", project: "/apps/cafe" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  assert.equal(page.list().length, 1);
  assert.match(page.$("prompt").value, /.+\n\nand then the docs$/);
  await page.enter();
  assert.equal(messages(page.line()).length, 1, "the agent of the new app gets it");
});

test("words in the box of a chat that was ended are there when it is opened again", async () => {
  const { page, a } = await atRest({
    "POST /api/takes/take-a/resume": () => ({ take: {}, messages: [], start_missing: false, chat: "chat-7" }),
  });
  a.keep(system("init", { session_id: "take-a" }));
  page.type("and then the docs");
  page.$("finish").click();
  a.say(dashboard("closed", { message: "Session ended." }));
  a.drop();
  page.page.recodeResumeTake("take-a");
  await page.pass(50);
  const again = page.line().open({ chat: "chat-7", take_id: "take-a" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  assert.equal(page.$("prompt").value, "and then the docs");
  await page.enter();
  assert.deepEqual(messages(again), ["and then the docs"]);
});

test("a new chat that was asked for before another one was put on the screen does not take its place", async () => {
  const later = held();
  const { page, a, b } = await withSecond({ answers: { "POST /api/model": later.answer } });
  await say(page, "How do I run it?");
  takes(b);
  show(page, "Fix the limiter");
  a.keep(reply("Done."), ...ended);
  await page.pass(50);
  page.of("pendingAction = switchModel('anthropic', 'claude-sonnet-5-6')");
  await say(page, "/new");
  show(page, "How do I run it?");
  later.give({ provider: "anthropic", model: "claude-sonnet-5-6" });
  await page.pass(100);
  assert.equal(page.of("at === shown"), true);
  assert.match(page.thread(), /How do I run it\?/);
  await say(page, "with npm?");
  assert.deepEqual(messages(b), ["How do I run it?", "with npm?"]);
});

test("a chat that holds only what another repository says is not taken for an empty one", async () => {
  const page = openPage({
    answers: {
      "POST /api/librarian/external": () => ({ repo: "a/b", commit: "1a2b3c", files_indexed: 3, engine: "local", summary: "It is a parser.", matches: [] }),
      "POST /api/takes/take-9/resume": () => ({ take: {}, messages: [], start_missing: false, chat: "chat-9" }),
    },
  });
  await page.settle();
  page.line().open({ chat: "chat-a" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  page.loadsParts("librarian");
  await say(page, "/librarian a/b how does it parse?");
  await page.pass(50);
  page.page.recodeResumeTake("take-9");
  await page.pass(50);
  assert.equal(page.list().length, 2);
  page.list()[1].click();
  assert.match(page.thread(), /It is a parser\./);
});

test("the card of a team stands in the chat that sent for it", async () => {
  const later = held();
  const swarm = { id: "sw-1", title: "Build the page", goal: "build the page", status: "running", members: [], tasks: [], posts: [] };
  const { page } = await atRest({ "POST /api/swarms": later.answer, "GET /api/swarms": () => ({ swarms: [], active_id: null }) });
  page.page.loadPart = async (name) => page.load(`${name}.js`);
  page.load("project-tools.js");
  await say(page, "/swarm build the page");
  await openAnother(page);
  const before = page.screen();
  later.give({ swarm, metrics: {} });
  await page.pass(200);
  assert.ok(page.screen() === before || !page.thread().includes("Build the page"), "it is not in the other chat");
  show(page, "Fix the limiter");
  assert.match(page.thread(), /Build the page/);
});

const OPUS = { provider: "anthropic", model: "claude-opus-5-5" };
const NEON = { provider: "gemini", model: "gemini-4-neon" };

test("a plan that ended out of sight offers the helper of its own chat", async () => {
  const mix = (lead, helper) => ({
    orchestrator_provider: lead.provider, orchestrator_model: lead.model, subagent_provider: helper?.provider, subagent_model: helper?.model,
    models: [], providers: [], available_models: [OPUS, NEON],
  });
  const mixes = { "chat-a": mix(OPUS, NEON), "chat-1": mix(NEON, { provider: "deepseek", model: "deepseek-v4" }) };
  const answer = ({ headers }) => mixes[headers["x-recode-chat"]];
  const { page, a } = await atWork("Plan it", {
    answers: { "GET /api/providers": answer, "POST /api/orchestrator/models": answer, "POST /api/orchestrator": () => ({}) },
  });
  page.of("void switchOrchestrator('plan')");
  await page.pass(50);
  await openAnother(page);
  page.of("void applyOrchestratorModels()");
  await page.pass(50);
  a.keep(reply("1. Change the limiter\n2. Run the tests"), ...ended);
  await page.pass(50);
  show(page, "Plan it");
  const offered = page.$("timeline").querySelectorAll("button").map((one) => one.textContent);
  assert.deepEqual(offered.filter((one) => one.startsWith("Execute on ")), ["Execute on gemini-4-neon"]);
});

test("a model that was found after the start can be chosen in a new chat, and in one that is connected again", async () => {
  const known = [{ ...OPUS, label: "Opus" }];
  const found = { ...NEON, label: "Neon" };
  const { page, a } = await atRest({ "GET /api/providers": () => ({ models: [], providers: [], available_models: [...known, found] }) });
  const offered = () => page.$("model-select").options.map((one) => one.textContent);
  page.of("void loadProviders(true)");
  await page.pass(50);
  const all = offered();
  const at = String(all.indexOf("Neon"));
  assert.notEqual(at, "-1");
  page.$("rail-new-chat-btn").click();
  await page.settle();
  page.line().open({ chat: "chat-1", available_models: known }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  assert.deepEqual(offered(), all);
  page.of("modelInUse = { provider: 'gemini', model: 'gemini-4-neon' }");
  page.line().drop();
  await page.pass(1_000);
  page.line().open({ chat: "chat-1", resumed: true, available_models: known, ...NEON }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  assert.deepEqual(offered(), all);
  assert.equal(page.$("model-select").value, at, "it is the one in use");
  assert.equal(a.readyState, 1);
});

test("a pause is about the agent of the chat on the screen", async () => {
  const { page, a, b } = await withSecond();
  await say(page, "Write the docs");
  takes(b);
  page.load("coop-browser.js");
  await page.settle();
  const press = async () => {
    page.page.RecodeCoopBrowser.toggleAgentPause();
    await page.settle();
  };
  const told = (line) => line.got.map((one) => one.type).filter((type) => type === "pause" || type === "resume");
  await press();
  assert.deepEqual([told(a), told(b)], [[], ["pause"]]);
  show(page, "Fix the limiter");
  await press();
  assert.deepEqual([told(a), told(b)], [["pause"], ["pause"]]);
  show(page, "Write the docs");
  await press();
  assert.deepEqual([told(a), told(b)], [["pause"], ["pause", "resume"]]);
});

test("the model of an account that was connected is used in the chat where that was done", async () => {
  const { page } = await endsInItsChat({
    where: "POST /api/model",
    answer: NEON,
    begin: (page) => {
      page.of(`renderProvidersModal(${JSON.stringify({ providers: [], models: [{ ...NEON, connected: true }], available_models: [NEON] })})`);
      page.of("ended = true; void activateConnectedProviderIfInterrupted('gemini')");
    },
  });
  assert.deepEqual({ ...page.of("modelInUse") }, OPUS);
  show(page, "Fix the limiter");
  assert.deepEqual({ ...page.of("modelInUse") }, NEON);
});

test("what is slow in one chat does not hold up a message or a command in another", async () => {
  const push = held();
  const { page, a, b } = await withSecond({ answers: { "GET /api/changes": () => IN_GIT, "POST /api/changes/push": push.answer } });
  page.loadsParts("diff-view", "changes-view");
  show(page, "Fix the limiter");
  page.page.openChangesModal();
  await page.settle();
  buttons(page, "Push")[0].click();
  await page.settle();
  page.page.closeChangesModal();
  show(page, "New chat");
  await say(page, "/perm nobody");
  assert.match(page.thread(), /No such level/);
  await say(page, "How do I run it?");
  assert.deepEqual(messages(b), ["How do I run it?"]);
  show(page, "Fix the limiter");
  const before = messages(a);
  await say(page, "and then the docs");
  assert.deepEqual(messages(a), before, "in its own chat it comes after what was asked for before");
  push.give({ output: "pushed" });
  await page.pass(50);
  assert.deepEqual(messages(a), [...before, "and then the docs"]);
});

test("a message that is sent while another project is being opened is in the box there", async () => {
  const other = held();
  const { page, b } = await withSecond({ answers: { "POST /api/workspaces/switch": other.answer } });
  show(page, "Fix the limiter");
  page.of("void globalThis.recodeSwitchWorkspace('/work/blog')");
  await page.settle();
  show(page, "New chat");
  await say(page, "How do I run it?");
  assert.deepEqual(messages(b), [], "this agent is about to be stopped");
  other.give({ current_name: "blog", current: "/work/blog", current_path: "/work/blog", recent: [] });
  await page.pass(200);
  const line = page.line().open({ chat: "chat-2", project: "/work/blog" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  assert.equal(page.$("prompt").value, "How do I run it?");
  assert.deepEqual([messages(b), messages(line)], [[], []]);
});

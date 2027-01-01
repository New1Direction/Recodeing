"use strict";
// The persistent mode of a model, in the effort menu: which chat is offered it, what a choice sends, and what the person
// is told when the chat's model does not have it, or not any more.
const test = require("node:test");
const assert = require("node:assert/strict");
const { dashboard, reply, system, user } = require("./whole_page.cjs");
const { openWith, refused, words } = require("./at_the_page.cjs");

const USUAL = { orchestrator: "smart", effort: "default", persistent: false, until: null };
const ASTRA = { ...USUAL, persistent: true };
const GONE = "gpt-6-sol has no persistent mode here, so the effort is back on Auto.";

const rowOf = (page) => page.$("effort-menu").querySelectorAll("[data-effort]").find((one) => one.dataset.effort === "persistent");
const isOffered = (page) => !rowOf(page).hidden;
const pill = (page) => page.$("effort-label").textContent;

test("a chat is offered the persistent mode when its model has it, whatever other chats have", async () => {
  const page = await openWith([], {
    "GET /api/orchestrator": ({ headers }) => (headers["x-recode-chat"] === "chat-a" ? { ...ASTRA, effort: "persistent" } : USUAL),
  });
  assert.deepEqual([isOffered(page), pill(page)], [true, "Persistent"]);
  page.line().keep(user("Fix the limiter"), reply("It counts right now."), system("turn_finished"), system("idle"));
  await page.pass(50);
  page.$("rail-new-chat-btn").click();
  await page.settle();
  page.line().open({ chat: "chat-1" }, dashboard("caught_up", { working: false }));
  await page.pass(50);
  assert.deepEqual([isOffered(page), pill(page)], [false, "Auto"]);
  page.of("show(openChats.find((chat) => stateOf(chat).chatId === 'chat-a'))");
  await page.pass(50);
  assert.deepEqual([isOffered(page), pill(page)], [true, "Persistent"]);
});

test("the row says what the mode does, and choosing it starts the agent with it", async () => {
  const page = await openWith([], {
    "GET /api/orchestrator": () => ASTRA, "POST /api/orchestrator": ({ body }) => ({ ...ASTRA, ...body }),
  });
  page.$("effort-btn").click();
  assert.match(words(rowOf(page)), /^Persistent .*up to 24 hours/);
  rowOf(page).click();
  await page.pass(50);
  assert.deepEqual(page.sent("POST /api/orchestrator"), [{ orchestrator: "smart", effort: "persistent" }]);
  assert.equal(pill(page), "Persistent");
  assert.match(page.$("effort-btn").title, /decides itself how long .*up to 24 hours/);
  assert.equal(rowOf(page).getAttribute("aria-checked"), "true");
});

test("a choice that the dashboard refuses is not shown as chosen, and the page says why", async () => {
  const why = "gpt-6-sol has no persistent mode here. GPT-6.3 Astra has, with an OpenAI key or a ChatGPT plan.";
  const page = await openWith([], { "GET /api/orchestrator": () => ASTRA, "POST /api/orchestrator": refused(why) });
  rowOf(page).click();
  await page.pass(50);
  assert.equal(pill(page), "Auto");
  assert.ok(words(page.$("timeline")).includes(why), words(page.$("timeline")));
});

test("a switch to a model without the mode says that the effort changed, and shows what holds now", async () => {
  let now = { ...ASTRA, effort: "persistent" };
  const page = await openWith([], {
    "GET /api/orchestrator": () => now,
    "POST /api/model": ({ body }) => {
      now = USUAL;
      return { ...body, take_id: null, not_saved: null, effort_changed: GONE };
    },
  });
  await page.of("switchModel('openai', 'gpt-6-sol')");
  await page.pass(50);
  assert.ok(words(page.$("timeline")).includes(GONE), words(page.$("timeline")));
  assert.deepEqual([isOffered(page), pill(page)], [false, "Auto"]);
});

test("a switch to a model that has the mode offers it", async () => {
  let now = USUAL;
  const page = await openWith([], {
    "GET /api/orchestrator": () => now,
    "POST /api/model": ({ body }) => {
      now = ASTRA;
      return { ...body, take_id: null, not_saved: null, effort_changed: null };
    },
  });
  assert.equal(isOffered(page), false);
  await page.of("switchModel('openai', 'gpt-6.3-astra')");
  await page.pass(50);
  assert.equal(isOffered(page), true);
});

test("after a long run the page has only the end of the chat, and calls it as before", async () => {
  const saved = [{ id: "take_a", title: "Make the tests pass", preview: "Make the tests pass", updated_ms: 1 }];
  const page = await openWith([], { "GET /api/takes": () => ({ takes: saved }) });
  const names = () => [page.$("breadcrumb-view").textContent, page.list()[0].children[0].textContent];
  assert.deepEqual(names(), ["Chat", "New chat"]);
  page.line().drop();
  await page.pass(1000);
  page.line().open({ chat: "chat-a", take_id: "take_a", start_missing: true });
  page.line().keep(reply("Step 1600 is done."), system("turn_finished"), system("idle"));
  page.line().say(dashboard("caught_up", { working: false }));
  await page.pass(50);
  assert.deepEqual(names(), ["Make the tests pass", "Make the tests pass"]);
  page.line().keep(user("And now the docs"));
  await page.pass(50);
  assert.deepEqual(names(), ["Make the tests pass", "Make the tests pass"]);
  page.page.switchView("files");
  page.page.switchView("session");
  assert.deepEqual(names(), ["Make the tests pass", "Make the tests pass"]);
});

"use strict";
// What a model was given with a request, in the debugger: that it is the right request, that what nobody knows is said to be
// unknown, and that what the model no longer had is told apart from what stands in a summary.
const test = require("node:test");
const assert = require("node:assert/strict");
const { STEPS, difference, line, message, recorded, request, saying, step, withChat } = require("./debugger_page.cjs");
const { choose, words } = require("./at_the_page.cjs");

const [, , first, read, second, failed, , last] = STEPS;

/** The chat, open at `id`, with the context tab. `say` answers for a request, and `list` for its messages. */
async function openAt(id, { say = (one) => request(one, { against: first, difference: difference() }), list = [], events = STEPS } = {}) {
  const thread = recorded(events, {
    "/requests/": (query, rest) => {
      const [of, part] = rest.split("/");
      if (part !== "messages") return say(events.find((one) => one.id === Number(of)), query);
      const from = Number(query.from);
      return { messages: list.filter((one) => one.place >= from).slice(0, Number(query.limit)), count: list.length };
    },
  });
  const page = await withChat({ threads: { tk_a: thread } });
  await page.toggle();
  for (let at = events.at(-1).id; at > id; at -= 1) await page.press("Step back");
  await page.press("Context");
  return page;
}
const asksOf = (page) => page.asks.filter((one) => one.startsWith("GET /requests/")).map((one) => one.slice("GET /requests/".length));
/** What stands at the top, by its name. The settings of the request have such a list too, further down. */
const facts = (page) => Object.fromEntries(page.find(".dbg-rest").querySelector(".dbg-facts").children.map((one) => one.children.map(words)));

test("a step shows the request whose reply asked for it", async () => {
  const page = await openAt(failed.id);
  assert.equal(asksOf(page)[0], String(second.id));
  assert.match(page.said(), /What the model was given.*The request whose reply asked for this step\./);
  assert.deepEqual(facts(page), { Read: "9,200 tokens", "Of its window": "5 % of 200k", "From the cache": "8,000 tokens", Messages: "3" });
  assert.match(page.said(), /1 new message, 2 the same as before\./);

  // The command that the call ran belongs to the same request.
  const asks = page.asks.filter((one) => one === `GET /requests/${second.id}`).length;
  await page.press("Step forward");
  assert.equal(page.asks.filter((one) => one === `GET /requests/${second.id}`).length, asks);
  await page.press("Step forward");
  assert.ok(asksOf(page).includes(String(last.id)));
});

test("a turn shows its first request, and a step that no request belongs to says so", async () => {
  const page = await openAt(2);
  assert.equal(asksOf(page)[0], String(first.id));
  const alone = [...STEPS.slice(0, 1), { ...STEPS[1], state: "failed" }];
  const without = await openAt(2, { events: alone });
  assert.deepEqual(asksOf(without), []);
  assert.match(without.said(), /No request to a model belongs to this step\./);
});

test("a request of the next turn is not taken for that of a turn that never sent one", async () => {
  const events = [
    STEPS[0], { ...STEPS[1], state: "failed" },
    step(3, "message", "you", [1000, 1000], { name: "normal", label: "Again", turn: null, parent: null }),
    step(4, "turn", "agent", [1000, 1900], { parent: 3 }), step(5, "request", "models", [1010, 1200], { turn: 4, parent: 4 }),
  ];
  const page = await openAt(2, { events });
  assert.match(page.said(), /No request to a model belongs to this step\./);
});

test("what the provider did not report is not known", async () => {
  const numbers = { ...request(second).numbers, usage: {} };
  const page = await openAt(second.id, { say: (one) => request(one, { numbers }) });
  assert.equal(facts(page).Read, "Tokens not known");
  assert.equal(page.find(".dbg-meter"), null);
  assert.match(page.said(), /How many tokens each part had is not known: a provider reports only the sum\./);
  assert.match(page.said(), /This was the first request of the main agent, so all of it was new\./);
});

test("a request that was put together afterwards says so, and what it cannot know", async () => {
  const page = await openAt(second.id, { say: (one) => request(one, { is_recorded: false, instructions: null, tools: null, settings: null }) });
  assert.match(page.said(), /There is no recording of this request\. It is put together from the saved chat, so its instructions, tools and settings are not known\./);
  assert.doesNotMatch(page.said(), /Settings/);
});

test("what the model no longer had is told apart from what a summary stands for", async () => {
  const less = (more) => ({ say: (one) => request(one, { against: first, difference: difference({ gone: [1, 2], ...more }) }) });
  const lost = await openAt(second.id, less());
  assert.match(lost.said(), /2 older messages are no longer in it\. No summary stands in their place, so the model no longer knows them\./);
  const shorter = await openAt(second.id, less({ is_summarized: true }));
  assert.match(shorter.said(), /2 older messages are no longer in it\. A summary stands in their place\./);
  await shorter.press("Show what is gone");
  assert.ok(asksOf(shorter).includes(`${first.id}/messages?from=1&limit=2`), "their words are those of the earlier request");
});

test("changed settings, tools and instructions are named", async () => {
  const page = await openAt(second.id, {
    say: (one) => request(one, {
      against: first,
      difference: difference({ settings: [["effort", "low", "xhigh"], ["model", "claude-sonnet-5-5", "claude-opus-5-6"]], tools: [["patch", "added"], ["glob", "gone"]], instructions: [["memory", "changed"]] }),
    }),
  });
  assert.match(page.said(), /Effort: Low before, Extra high now\./);
  assert.match(page.said(), /Model: Claude Sonnet 5\.5 before, Claude Opus 5\.6 now\./);
  assert.match(page.said(), /Tools, new: patch; no longer there: glob\./);
  assert.match(page.said(), /Instructions, changed: Memory\./);
  const persistent = await openAt(second.id, { say: (one) => request(one, { against: first, difference: difference({ settings: [["effort", "max", "persistent"]] }) }) });
  assert.match(persistent.said(), /Effort: Max before, Persistent now\./);
});

test("a message opens to its words, and to all of them when only the beginning came", async () => {
  const list = [
    message(0, "guidance", [saying("[Recodeing guidance snapshot] Use tabs.")]), message(1, "you", [saying("The total is wrong")]),
    message(2, "results", [{ piece: "result", id: "call_1", event: read.id, tool: "read_file", is_error: false, is_cut: true, text: "export", bytes: 9000, pictures: 0 }]),
  ];
  const page = await openAt(second.id, { list });
  const [fresh] = page.dock().querySelectorAll(".dbg-message");
  assert.equal(line(fresh.querySelector("summary")), "1 result Read src/cart.mjs new, cut by a tool, 400 B");
  await page.fold("1 result");
  assert.match(words(fresh), /Read src\/cart\.mjs \(cut by the tool\)/);
  await page.press("Show all 9.0 kB");
  assert.ok(asksOf(page).includes(`${second.id}/messages?from=2&limit=1&whole=true`));
});

test("a long conversation is read piece by piece, from its end", async () => {
  const list = Array.from({ length: 120 }, (_, place) => message(place, "you", [saying(`Message ${place}`)]));
  const page = await openAt(second.id, { list, say: (one) => request(one, { messages: 120, against: first, difference: difference({ added: [119], same: 119 }) }) });
  assert.deepEqual(asksOf(page).filter((one) => one.includes("messages")), [`${second.id}/messages?from=119&limit=1`]);
  await page.fold("All 120 messages");
  assert.ok(asksOf(page).includes(`${second.id}/messages?from=70&limit=50`));
  await page.press("Show earlier ones");
  assert.ok(asksOf(page).includes(`${second.id}/messages?from=20&limit=50`));
  await page.press("Show earlier ones");
  assert.ok(asksOf(page).includes(`${second.id}/messages?from=0&limit=20`));
  const all = page.part("All 120 messages").querySelectorAll(".dbg-message summary").map((one) => one.querySelector(".dbg-row-about").textContent);
  assert.deepEqual([all.length, all[0], all[119]], [120, "Message 0", "Message 119"]);
});

test("another request can be chosen to compare with", async () => {
  const page = await openAt(last.id, { say: (one, { against }) => request(one, { against: against ? first : second, difference: difference({ same: against ? 1 : 2 }) }) });
  const choice = page.find(".dbg-choice");
  assert.deepEqual(choice.children.map((one) => one.value), [String(second.id), String(first.id)]);
  choose(choice, String(first.id));
  await page.pass(200);
  assert.ok(asksOf(page).includes(`${last.id}?against=${first.id}`));
  assert.match(page.said(), /1 new message, 1 the same as before\./);
});

test("a helper is given something of its own", async () => {
  const events = [
    ...STEPS.slice(0, 6), step(7, "helper", "helpers", [420, 590], { name: "tests", label: "Check the tax", by: 7, parent: 6 }),
    step(8, "request", "models", [430, 500], { name: STEPS[2].name, by: 7, parent: 7 }), step(9, "request", "models", [610, 900], { name: STEPS[2].name }),
  ];
  const list = [message(0, "you", [saying("Check the tax")])];
  const page = await openAt(7, { events, list, say: (one) => request(one, { messages: 1 }) });
  assert.equal(asksOf(page)[0], "8", "not the next one of the main agent");
  assert.match(page.said(), /What the helper was given.*The first request of this helper\./);
  assert.equal(line(page.part("The message").querySelector(".dbg-message summary")), "What it was told Check the tax 400 B");
});

test("what a person folds stays folded in the next step, and what the page folds does not", async () => {
  const page = await openAt(second.id, { say: (one) => request(one, one.id === first.id ? {} : { against: first, difference: difference() }) });
  const isOpen = (name) => page.part(name).open;
  assert.equal(isOpen("All 3 messages"), false);
  await page.fold("What it was made of");
  await page.press("Request before");
  assert.equal(isOpen("All 3 messages"), true, "all of the first request is new, so all of it is shown");
  assert.equal(isOpen("What it was made of"), false);
  await page.press("Next request");
  assert.equal(isOpen("All 3 messages"), false);
});

test("a request that could not be read is asked for again", async () => {
  let isBroken = true;
  const page = await openAt(second.id, { say: (one) => (isBroken ? { code_: 500, said_: { error: "broken", message: "The index is damaged." } } : request(one)) });
  assert.match(page.said(), /This request could not be read\. The index is damaged\./);
  isBroken = false;
  await page.press("Step");
  await page.press("Context");
  assert.equal(facts(page).Messages, "3");
});

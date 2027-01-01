"use strict";
// Going on from a step in other ways: what the sheet says before anything starts, what each branch gets, and that nothing
// that can cost money starts before the person has agreed to it.
const test = require("node:test");
const assert = require("node:assert/strict");
const { STEPS, profile, recorded, withChat } = require("./debugger_page.cjs");
const { group, plan, price } = require("./debugger_branches.cjs");
const LIMITS = require("./debugger-limits.json");
const { allInSight, choose, isInSight, words } = require("./at_the_page.cjs");
const { Event } = require("./small_dom.cjs");

const CONNECTED = {
  orchestrator_provider: "anthropic", orchestrator_model: "claude-sonnet-5-6", providers: [{ id: "anthropic", name: "Claude API key" }, { id: "claude-agent", name: "Claude plan" }, { id: "gemini", name: "Gemini API key" }], available_models: [],
  models: [
    { provider: "anthropic", model: "claude-sonnet-5-6", label: "Sonnet 5.6", connected: true }, { provider: "gemini", model: "gemini-4-neon", label: "Gemini 4 Neon", connected: true },
    { provider: "openai", model: "gpt-x", label: "Not connected", connected: false },
  ],
};
const started = () => ({ code_: 201, said_: group() });

/** The chat with the sheet open for its second request. `start` answers what is sent, and `prices` what another model costs. */
async function opened(say = {}, { start = started, steps = 3, events = STEPS, answers = {}, prices = () => price() } = {}) {
  const sent = [];
  const thread = recorded(events, {
    "/fork/": ({ model }, id) => (id.endsWith("/price") ? prices(model) : plan(say)),
    "/profile": () => profile(),
    "/branches": (query, rest, { method, body }) => {
      if (method !== "POST") return { groups: sent.length ? [group()] : [] };
      sent.push(body);
      return start(body, sent.length);
    },
    ...answers,
  });
  const page = await withChat({ threads: { tk_a: thread }, answers: { "GET /api/providers": () => CONNECTED } });
  await page.toggle();
  for (let at = 0; at < steps; at += 1) await page.press("Step back");
  // It is called by where the branches begin.
  await page.press(page.dock().querySelectorAll("button").map(words).find((name) => /^Fork (?:from here|before this)…$/.test(name)));
  const sheet = () => page.document.querySelector(".sheet");
  const button = (name, scope = sheet()) => scope.querySelectorAll("button").filter(isInSight).find((one) => words(one) === name || one.getAttribute("aria-label") === name);
  const pressIn = async (name, scope) => {
    const it = button(name, scope);
    assert.ok(it, `there is no "${name}" in "${words(sheet())}"`);
    if (it.type === "submit") it.closest("form").dispatchEvent(new Event("submit", { cancelable: true, bubbles: true }));
    else it.click();
    await page.pass(200);
  };
  const field = (name) => {
    const label = sheet().querySelectorAll("label").filter(isInSight).find((one) => words(one.querySelector("span") ?? one).startsWith(name));
    assert.ok(label, `there is no field "${name}" in "${words(sheet())}"`);
    return label.querySelector("input, select, textarea");
  };
  const write = async (it, value) => {
    it.value = value;
    it.dispatchEvent(new Event("input", { bubbles: true }));
    await page.pass(50);
  };
  const tick = async (it, isOn = true) => {
    it.checked = isOn;
    it.dispatchEvent(new Event("change", { bubbles: true }));
    await page.pass(50);
  };
  const agree = () => tick(field("These may spend"));
  const rows = () => sheet().querySelectorAll(".dbg-way");
  const wrong = () => sheet().querySelectorAll("[role=alert]").filter(isInSight).map(words).join(" ");
  const names = (select) => select.querySelectorAll("option").map((option) => option.textContent);
  return { ...page, thread, sent, sheet, button, pressIn, field, write, tick, agree, rows, wrong, names };
}

test("it says where the branches begin and what they are, and starts nothing yet", async () => {
  const page = await opened();
  assert.ok(page.asks.includes("GET /fork/5"));
  const said = words(page.sheet());
  assert.match(said, /Fork from here.*Each branch goes on from before this step in a copy of the project of its own\. This chat and your files stay as they are\./);
  assert.match(said, /The agent goes on with the 4 messages that it had then\./);
  assert.match(said, /Now the tests\./, "the step where they begin can be seen");
  assert.equal(page.field("What should it do?").value, "");
  assert.deepEqual(page.sent, []);
});

test("one branch gets what was written, with the model, the effort and the tools that were chosen", async () => {
  const page = await opened();
  await page.write(page.field("What should it do?"), "Look at the tax.");
  assert.deepEqual(page.names(page.field("Model")), ["Claude Sonnet 5.6, as in this chat", "Sonnet 5.6", "Gemini 4 Neon"], "only what is connected");
  choose(page.field("Model"), "gemini::gemini-4-neon");
  await page.pass(50);
  assert.equal(page.names(page.field("Effort"))[0], "High, as in this chat");
  choose(page.field("Effort"), "low");
  await page.pressIn("All 4 tools");
  await page.tick(page.field("execute_command"), false);
  assert.ok(page.button("Without execute_command"));
  await page.agree();
  await page.pressIn("Start 1 branch");
  assert.deepEqual(page.sent, [{
    event: 5, files: "then", with_gaps: false, ceiling_micro_usd: 150_000, at_once: 4, check: "node --test", is_agreed: true,
    branches: [{ name: "Look at the tax.", instruction: "Look at the tax.", model: "gemini/gemini-4-neon", effort: "low", without: ["execute_command"] }],
  }]);
  assert.equal(page.sheet(), null, "the sheet is gone when they have started");
});

test("an effort that few models have is named, and is not among the choices", async () => {
  const page = await opened({ effort: "persistent" });
  assert.deepEqual(page.names(page.field("Effort")), ["Persistent, as in this chat", "Low", "Medium", "High", "Extra high", "Max"]);
});

test("a branch is called by the first words that it was told", async () => {
  const nameOf = async (told) => {
    const page = await opened();
    await page.write(page.field("What should it do?"), told);
    await page.agree();
    await page.pressIn("Start 1 branch");
    return page.sent[0].branches[0].name;
  };
  assert.equal(await nameOf("Round once.\nOnly on the sum of the cart."), "Round once.");
  assert.equal(await nameOf("Fix the total of order 4417. The tax is rounded once, on the whole cart."), "Fix the total of order 4417. The tax is rounded once, on…");
  assert.equal(await nameOf("Look at\ttax.mjs"), "Look at tax.mjs", "a name stands in one line");
  assert.equal(await nameOf("x".repeat(80)), `${"x".repeat(59)}…`);
});

test("several branches each have a way of their own, on top of what all of them do", async () => {
  const page = await opened();
  await page.pressIn("5");
  await page.write(page.field("What should all of them do?"), "Fix the total.");
  assert.equal(page.rows().length, 5);
  await page.write(page.rows()[1].querySelector("input"), "Only touch the cart.");
  await page.agree();
  await page.pressIn("Start 5 branches");
  const [{ branches }] = page.sent;
  assert.equal(branches.length, 5);
  assert.equal(branches[0].name, "Cause first");
  assert.equal(branches[0].instruction, "Fix the total.\n\nFind the cause first. Change nothing until you can say it in one sentence.");
  assert.deepEqual([branches[1].name, branches[1].instruction], ["Only touch the cart.", "Fix the total.\n\nOnly touch the cart."]);
  assert.equal(new Set(branches.map((one) => one.instruction)).size, 5);
  assert.ok(branches.every((one) => one.model === null && one.effort === null && one.without.length === 0), "what was not chosen stays as in the chat");
});

test("thirty branches begin with thirty different ways", async () => {
  const page = await opened();
  await page.pressIn("30");
  await page.agree();
  await page.pressIn("Start 30 branches");
  const [{ branches }] = page.sent;
  assert.equal(new Set(branches.map((one) => one.instruction)).size, 30);
  assert.equal(new Set(branches.map((one) => one.name)).size, 30);
  assert.ok(branches.every((one) => one.instruction.length > 20), "a way alone is enough of an instruction");
});

test("what was written stays when the number changes, and a branch can be taken away", async () => {
  const page = await opened();
  await page.pressIn("5");
  await page.write(page.rows()[2].querySelector("input"), "My own way.");
  await page.pressIn("10");
  assert.equal(page.rows().length, 10);
  assert.equal(page.rows()[2].querySelector("input").value, "My own way.");
  await page.pressIn("Take branch 1 away");
  assert.equal(page.rows().length, 9);
  assert.equal(page.rows()[1].querySelector("input").value, "My own way.");
  assert.ok(page.button("Start 9 branches"));
  await page.pressIn("10");
  const ways = page.rows().map((row) => row.querySelector("input").value);
  assert.equal(new Set(ways).size, 10, "the one that comes back is not there twice");
});

test("one of several branches can have another model, effort and tools than the others", async () => {
  const page = await opened();
  await page.pressIn("5");
  const [first] = page.rows();
  const [model, effort] = first.querySelectorAll("select");
  assert.deepEqual([page.names(model)[0], page.names(effort)[0]], ["The same model", "The same effort"]);
  choose(model, "gemini::gemini-4-neon");
  choose(effort, "max");
  await page.pressIn("All 4 tools");
  await page.tick(page.field("write_file"), false);
  await page.pressIn("The same tools", first);
  const own = first.nextElementSibling.querySelectorAll("label").find((one) => words(one) === "patch").querySelector("input");
  await page.tick(own, false);
  assert.ok(page.button("Without 2 tools", first));
  await page.agree();
  await page.pressIn("Start 5 branches");
  const [{ branches }] = page.sent;
  assert.deepEqual([branches[0].model, branches[0].effort, branches[0].without], ["gemini/gemini-4-neon", "max", ["write_file", "patch"]]);
  assert.deepEqual([branches[1].model, branches[1].effort, branches[1].without], [null, null, ["write_file"]]);
});

test("what all of them may use shows at once in a branch that has nothing of its own", async () => {
  const page = await opened();
  await page.pressIn("5");
  const [first, second] = page.rows();
  const box = (row, name) => row.nextElementSibling.querySelectorAll("label").find((one) => words(one) === name).querySelector("input");
  await page.pressIn("The same tools", first);
  await page.pressIn("The same tools", second);
  await page.tick(box(second, "patch"), false);
  await page.pressIn("All 4 tools");
  await page.tick(page.field("execute_command"), false);
  assert.deepEqual([box(first, "execute_command").checked, box(second, "execute_command").checked], [false, true], "the second one has a choice of its own");
});

test("nothing starts before the person has agreed to what it may cost", async () => {
  const page = await opened();
  await page.write(page.field("What should it do?"), "Look at the tax.");
  await page.pressIn("Start 1 branch");
  assert.match(page.wrong(), /Agree first to what this may cost\./);
  assert.deepEqual(page.sent, []);
  await page.agree();
  await page.pressIn("Start 1 branch");
  assert.equal(page.sent.length, 1);
});

test("another number or another limit has to be agreed to again", async () => {
  const page = await opened();
  await page.agree();
  await page.pressIn("30");
  assert.equal(page.field("These may spend").checked, false, "nobody agreed to thirty of them");
  await page.agree();
  await page.write(page.field("Spend at most"), "9");
  assert.equal(page.field("These may spend").checked, false);
  assert.match(words(page.sheet()), /These may spend up to \$9\.00 together/);
});

test("the limit begins with what the chat itself cost from there, and one that was typed stays", async () => {
  const page = await opened();
  assert.ok(page.asks.some((asked) => asked.startsWith(`GET /profile?from=${STEPS[4].start}&until=${STEPS[1].end}`)), "from that step to the end of its turn");
  assert.equal(page.field("Spend at most").value, "0.30", "three times that, and the most that the next request can cost");
  assert.match(words(page.sheet()), /This chat itself cost \$0\.0296 from here on, by the price list\./);
  await page.pressIn("10");
  assert.equal(page.field("Spend at most").value, "1.80", "four of them work at once");
  assert.match(words(page.sheet()), /About \$0\.10 for each branch\. The rest stands aside, because a request is only sent when the most that it can cost is still left\./);
  await page.write(page.field("Spend at most"), "3");
  await page.pressIn("30");
  assert.equal(page.field("Spend at most").value, "3");
  assert.match(words(page.sheet()), /About \$0\.07 for each branch/);
});

test("what each branch can spend is worked out as the server does it", async () => {
  const { page } = await opened();
  for (const { why, share, ...asked } of LIMITS) assert.equal(page.RecodeDebuggerFork.shareOf(asked), share, why);
});

test("fewer at once need less room, so the limit is lower", async () => {
  const page = await opened();
  await page.pressIn("10");
  choose(page.field("How many work at once"), "1");
  await page.pass(50);
  assert.equal(page.field("Spend at most").value, "1.20");
  assert.match(words(page.sheet()), /About \$0\.10 for each branch/);
});

test("a limit that no request fits into is said before anything is sent", async () => {
  const page = await opened();
  await page.write(page.field("What should it do?"), "Look.");
  await page.write(page.field("Spend at most"), "0.05");
  const why = /The limit has to be \$0\.08 or more\. A request is only sent when the most that it can cost is still left\./;
  assert.match(words(page.sheet()), why);
  await page.agree();
  await page.pressIn("Start 1 branch");
  assert.match(page.wrong(), why);
  assert.deepEqual(page.sent, []);
  await page.write(page.field("Spend at most"), "0.08");
  assert.doesNotMatch(words(page.field("Spend at most").closest("label")), /has to be/);
});

test("another model has its own price, for all of them or for one", async () => {
  const asked = [];
  const prices = (model) => { asked.push(model); return model.startsWith("gemini/") ? price() : price({ least_micro_usd: 160_000, room_micro_usd: 400_000 }); };
  const page = await opened({ model: "openai/other" }, { prices });
  assert.deepEqual(asked, [], "its own is known");
  await page.pressIn("5");
  assert.equal(page.field("Spend at most").value, "1.30");
  choose(page.field("Model"), "gemini::gemini-4-neon");
  await page.pass(50);
  assert.equal(page.field("Spend at most").value, "0.65", "half as much for each, and half the room");
  choose(page.rows()[0].querySelector("select"), "anthropic::claude-sonnet-5-6");
  await page.pass(50);
  assert.equal(page.field("Spend at most").value, "2.00", "one of 0.20, four of 0.05, and room for the dearest four times");
  choose(page.field("Model"), "");
  choose(page.field("Model"), "gemini::gemini-4-neon");
  await page.pass(50);
  assert.deepEqual(asked, ["gemini/gemini-4-neon", "anthropic/claude-sonnet-5-6"], "each is asked for once");
});

test("a chosen model that nobody knows the price of is refused here", async () => {
  const page = await opened({}, { prices: () => price({ has_price: false, least_micro_usd: null, room_micro_usd: null }) });
  await page.write(page.field("What should it do?"), "Look.");
  choose(page.field("Model"), "gemini::gemini-4-neon");
  await page.pass(50);
  await page.agree();
  await page.pressIn("Start 1 branch");
  assert.match(page.wrong(), /Nobody knows what .*Gemini 4 Neon.* costs, so a branch with it cannot be held to a limit\. Choose another model\./);
  assert.deepEqual(page.sent, []);
});

test("when nobody can say what a request costs, the limit is only for what it may spend", async () => {
  const page = await opened({ has_price: null, least_micro_usd: null, room_micro_usd: null });
  assert.equal(page.field("Spend at most").value, "0.10");
  await page.pressIn("10");
  assert.equal(page.field("Spend at most").value, "1.00");
  assert.match(words(page.sheet()), /About \$0\.10 for each branch\./);
  assert.doesNotMatch(words(page.sheet()), /stands aside/);
});

test("with a plan it says who pays", async () => {
  const page = await opened({ model: "claude-agent/claude-sonnet-5-6" });
  assert.match(words(page.sheet()), /Your Claude plan pays for this, and the limit counts it at list prices\./);
  const key = await opened();
  assert.doesNotMatch(words(key.sheet()), /plan pays/);
});

test("without a known cost it does not make one up", async () => {
  const unknown = profile();
  unknown.profile.totals = { ...unknown.profile.totals, cost: null, without_cost: 3 };
  const page = await opened({}, { answers: { "/profile": () => unknown } });
  assert.doesNotMatch(words(page.sheet()), /itself cost/);
  assert.equal(page.field("Spend at most").value, "0.70");
});

test("a limit that is no amount is refused here", async () => {
  const page = await opened();
  await page.write(page.field("What should it do?"), "Look.");
  for (const value of ["", "0", "-1", "much"]) {
    await page.write(page.field("Spend at most"), value);
    await page.agree();
    await page.pressIn("Start 1 branch");
    assert.match(page.wrong(), /Say in dollars how much they may spend\./, `"${value}"`);
  }
  assert.deepEqual(page.sent, []);
});

test("a branch without an instruction does not start", async () => {
  const page = await opened();
  await page.agree();
  await page.pressIn("Start 1 branch");
  assert.match(page.wrong(), /Say what it should do\./);
  await page.pressIn("5");
  await page.write(page.rows()[3].querySelector("input"), "");
  await page.agree();
  await page.pressIn("Start 5 branches");
  assert.match(page.wrong(), /Say what branch 4 should do\./);
  assert.deepEqual(page.sent, []);
});

test("what is not known of the files is said, and has to be accepted", async () => {
  const gaps = [{ why: "files", text: "There is no copy of what was in these files, and they are not as they were any more.", paths: ["big.bin"], count: 1 }];
  const page = await opened({ files: { is_exact: false, gaps, left_out: [".env"], left_out_count: 1, along: ["node_modules"], now: { left_out: [], left_out_count: 0 } } });
  const said = words(page.sheet());
  assert.match(said, /Not everything is known.*There is no copy of what was in these files.*big\.bin/);
  assert.match(said, /Not taken along: \.env/);
  assert.match(said, /node_modules/);
  await page.write(page.field("What should it do?"), "Look.");
  await page.agree();
  await page.pressIn("Start 1 branch");
  assert.match(page.wrong(), /not known/);
  assert.deepEqual(page.sent, []);
  await page.tick(page.field("Go on with what is known"));
  await page.pressIn("Start 1 branch");
  assert.equal(page.sent[0].with_gaps, true);
});

test("the branches can begin with the files as they are now", async () => {
  const gaps = [{ why: "files", text: "There is no copy of these files.", paths: ["big.bin"], count: 1 }];
  const page = await opened({ files: { is_exact: false, gaps, left_out: [], left_out_count: 0, along: [], now: { left_out: [], left_out_count: 0 } } });
  choose(page.field("Files"), "now");
  await page.pass(50);
  assert.doesNotMatch(allInSight(page.sheet()), /Not everything is known|Go on with what is known/, "that is of no interest then");
  await page.write(page.field("What should it do?"), "Look.");
  await page.agree();
  await page.pressIn("Start 1 branch");
  assert.deepEqual([page.sent[0].files, page.sent[0].with_gaps], ["now", false], "then nothing has to be accepted");
});

test("what stays behind is said for the files that were chosen", async () => {
  const page = await opened({ files: { is_exact: true, gaps: [], left_out: [".env", "inner/.git"], left_out_count: 2, along: ["node_modules"], now: { left_out: [".env", "inner", "film.mov"], left_out_count: 24 } } });
  const said = () => words(page.sheet());
  assert.match(said(), /Not taken along: \.env, inner\/\.git(?!.* more)/);
  choose(page.field("Files"), "now");
  await page.pass(50);
  assert.match(said(), /Not taken along: \.env, inner, film\.mov and 21 more/);
  assert.doesNotMatch(said(), /inner\/\.git/);
  assert.match(said(), /Taken along from the project as it is now: node_modules/, "that is the same for both");
  choose(page.field("Files"), "then");
  await page.pass(50);
  assert.match(said(), /Not taken along: \.env, inner\/\.git(?!.* more)/);
});

test("no check is a choice, too", async () => {
  const page = await opened({ check: null });
  assert.equal(page.field("Check").value, "");
  await page.write(page.field("What should it do?"), "Look.");
  await page.agree();
  await page.pressIn("Start 1 branch");
  assert.equal(page.sent[0].check, null);
});

test("a message of the person stands ready to be written anew", async () => {
  const page = await opened({ event: 1, turn: 2, kind: "message", instruction: "The total is wrong", messages: 0 }, { steps: 7 });
  assert.equal(page.field("What should it do?").value, "The total is wrong");
  assert.match(words(page.sheet()), /What you write takes the place of this message\. Nothing after it goes along\./);
});

test("for a step in between it says that the decision before it is where they begin", async () => {
  const page = await opened({}, { steps: 2 });
  assert.ok(page.asks.includes("GET /fork/6"));
  assert.match(words(page.sheet()), /This is where the agent decided on the step that you picked\./);
  const same = await opened();
  assert.doesNotMatch(words(same.sheet()), /where the agent decided/);
});

test("when it cannot be done there is only the reason", async () => {
  const page = await opened({ why_not: "The open project is your home folder, or holds it, and no copies are made of that." });
  assert.match(words(page.sheet()), /The open project is your home folder/);
  assert.equal(page.sheet().querySelector("button[type=submit]"), null);
});

test("a model that nobody knows the price of cannot go on, so another one has to be chosen", async () => {
  const page = await opened({ has_price: false });
  assert.match(allInSight(page.sheet()), /Nobody knows what Claude Sonnet 5\.6 costs, so a branch with it cannot be held to a limit\./);
  assert.deepEqual(page.names(page.field("Model")), ["Choose a model", "Gemini 4 Neon"], "its own is no choice");
  await page.write(page.field("What should it do?"), "Look.");
  await page.agree();
  await page.pressIn("Start 1 branch");
  assert.match(page.wrong(), /Choose another model/);
  assert.deepEqual(page.sent, []);
  choose(page.field("Model"), "gemini::gemini-4-neon");
  await page.pass(50);
  await page.agree();
  await page.pressIn("Start 1 branch");
  assert.equal(page.sent[0].branches[0].model, "gemini/gemini-4-neon");
});

test("each of several branches can have the other model that is needed", async () => {
  const page = await opened({ has_price: false });
  await page.pressIn("5");
  assert.deepEqual(page.names(page.rows()[0].querySelector("select")), ["The same model", "Gemini 4 Neon"]);
  for (const row of page.rows().slice(1)) choose(row.querySelector("select"), "gemini::gemini-4-neon");
  await page.pass(50);
  await page.agree();
  await page.pressIn("Start 5 branches");
  assert.match(page.wrong(), /Choose another model for branch 1/, "the first one has none yet");
  choose(page.rows()[0].querySelector("select"), "gemini::gemini-4-neon");
  await page.pass(50);
  await page.agree();
  await page.pressIn("Start 5 branches");
  assert.deepEqual(page.sent[0].branches.map(({ model }) => model), Array(5).fill("gemini/gemini-4-neon"));
});

test("what the server refuses is said, and can be sent again", async () => {
  const gaps = [{ why: "files", text: "There is no copy of what was in these files.", paths: ["big.bin"], count: 1 }];
  const refused = { code_: 409, said_: { error: "not_exact", message: "Some of the files are not known as they were then.", gaps } };
  const page = await opened({}, { start: (body) => (body.with_gaps ? started() : refused) });
  await page.write(page.field("What should it do?"), "Look.");
  await page.agree();
  await page.pressIn("Start 1 branch");
  assert.match(page.wrong(), /Some of the files are not known as they were then\./);
  assert.match(words(page.sheet()), /There is no copy of what was in these files\.\s*big\.bin/, "it says which");
  await page.tick(page.field("Go on with what is known"));
  await page.pressIn("Start 1 branch");
  assert.equal(page.sent.length, 2);
  assert.equal(page.sheet(), null);
});

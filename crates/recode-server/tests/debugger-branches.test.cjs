"use strict";
// The branches of a chat in the debugger: what each is doing or has done, which of them a check has passed, and what can be
// done with them. What an agent says of its own work never counts as a check.
const test = require("node:test");
const assert = require("node:assert/strict");
const { STEPS, recorded } = require("./debugger_page.cjs");
const { branch, files, group, opened, totals, verdict, waiting, working } = require("./debugger_branches.cjs");
const { allInSight, isInSight, words } = require("./at_the_page.cjs");
const { Event } = require("./small_dom.cjs");

test("without a branch it says what they are, and leads to the first one", async () => {
  const page = await opened([]);
  assert.match(page.said(), /No branches yet.*Go on from an earlier step in other ways/);
  await page.press("Fork from this step…");
  assert.match(words(page.sheet()), /Fork from here/);
});

test("all of them stand below each other, those that passed their check first and the cheapest of these on top", async () => {
  const page = await opened([group([
    branch(1, { verdict: verdict("failed") }), branch(2, { totals: totals({ cost_micro_usd: 30_000 }) }), branch(3, { totals: totals({ cost_micro_usd: 9_000 }) }),
    branch(4, { state: "failed", error: "The model refused the request.", verdict: null }), branch(5, { verdict: null }),
  ])]);
  assert.deepEqual(page.names(), ["3 Way 3", "2 Way 2", "5 Way 5", "1 Way 1", "4 Way 4"]);
  assert.deepEqual(page.cells()[0], ["3 Way 3", "Passed", "+2 −1", "$0.0090", "3 s", "60 MB"]);
  assert.deepEqual(page.cells().map(([, check]) => check), ["Passed", "Passed", "Not checked", "Failed", "Ended with an error"]);
  assert.match(page.said(), /2 of 5 passed the check\. \$0\.10 of \$0\.50 spent\./);
});

test("one that changed the tests itself stands after those that did not", async () => {
  const page = await opened([group([branch(1, { files: files({ tests: ["test/cart.test.mjs"] }), totals: totals({ cost_micro_usd: 1 }) }), branch(2)])]);
  assert.deepEqual(page.names(), ["2 Way 2", "1 Way 1"]);
  assert.match(page.cells()[1][1], /Passed, changed tests/);
});

test("any column puts them in order, and what is not known stands last both ways", async () => {
  const costs = [20_000, null, 5_000];
  const page = await opened([group(costs.map((cost, at) => branch(at + 1, { totals: totals({ cost_micro_usd: cost, peak_bytes: (at + 1) * 1e7 }) })))]);
  assert.equal(await page.column("Cost"), "ascending");
  assert.deepEqual(page.names(), ["3 Way 3", "1 Way 1", "2 Way 2"]);
  assert.equal(await page.column("Cost"), "descending");
  assert.deepEqual(page.names(), ["1 Way 1", "3 Way 3", "2 Way 2"]);
  assert.equal(page.cells()[2][3], "not known");
  await page.column("Memory");
  assert.deepEqual(page.names(), ["1 Way 1", "2 Way 2", "3 Way 3"]);
  await page.column("Time");
  assert.deepEqual(page.names(), ["1 Way 1", "2 Way 2", "3 Way 3"]);
  await page.column("Lines");
  assert.equal(page.dock().querySelectorAll(".dbg-crew [aria-sort]").length, 1, "only one of them is the order");
});

test("only those that passed can be shown, or only those that did not", async () => {
  const page = await opened([group([branch(1, { verdict: verdict("failed") }), branch(2), working(3)], { state: "working" })]);
  await page.press("Passed 1");
  assert.deepEqual(page.names(), ["2 Way 2"]);
  await page.press("Failed 1");
  assert.deepEqual(page.names(), ["1 Way 1"]);
  await page.press("Not done 1");
  assert.deepEqual(page.names(), ["3 Way 3"]);
  await page.press("All 3");
  assert.equal(page.names().length, 3);
});

test("while they work each says what it does, and what is new changes only that", async () => {
  const start = group([working(1), waiting(2), branch(3)], { state: "working" });
  const page = await opened([start]);
  assert.deepEqual(page.names(), ["1 Way 1", "2 Way 2", "3 Way 3"], "by number, so that nothing jumps");
  assert.deepEqual(page.cells().map(([, now]) => now), ["Running node --test", "Waits", "Passed"]);
  assert.match(page.said(), /1 at work, 1 waiting, 1 done\. \$0\.04 of \$0\.50 spent\./);
  const [first] = page.rows();
  const button = first.querySelector("button");
  button.focus();
  page.made.goesOn(group([working(1, { state: "checking", doing: null }), working(2, { doing: { kind: "request", name: "anthropic/claude-sonnet-5-6", label: "" } })], { state: "working" }));
  await page.pass(50);
  assert.deepEqual(page.cells().map(([, now]) => now), ["Running the check", "Claude Sonnet 5.6"]);
  assert.ok(page.rows()[0] === first, "the row is still the same one");
  assert.ok(page.document.activeElement === button);
});

test("a row keeps the keys when others come, go or change places", async () => {
  const page = await opened([group([working(1), working(2), working(3)], { state: "working" })]);
  const button = page.rows()[1].querySelector("button");
  button.focus();
  const body = page.dock().querySelector(".dbg-crew tbody");
  const { insertBefore } = body;
  let moved = 0;
  body.insertBefore = (...how) => (moved += 1, insertBefore.apply(body, how));
  // The first is done and the cheapest of all, so that the order is another one when the last has ended.
  page.made.goesOn(group([working(1), working(2), working(3), waiting(4)], { state: "working" }));
  await page.pass(50);
  assert.deepEqual(page.names(), ["1 Way 1", "2 Way 2", "3 Way 3", "4 Way 4"]);
  assert.ok(page.document.activeElement === button);
  assert.equal(moved, 1, "only the new one is put in");
  page.made.goesOn(group([branch(1, { verdict: verdict("failed") }), branch(2), branch(3, { totals: totals({ cost_micro_usd: 1 }) }), branch(4, { verdict: verdict("failed") })]));
  await page.pass(50);
  assert.deepEqual(page.names().map((name) => name[0]).slice(0, 2), ["3", "2"]);
  assert.ok(page.document.activeElement === button, "it is another row further down now");
  await page.press("Passed 2");
  assert.deepEqual(page.names().map((name) => name[0]), ["3", "2"]);
});

test("a line to the server is only open while some of them work", async () => {
  const idle = await opened([group([branch(1)])]);
  assert.deepEqual(idle.made.lines, []);
  const page = await opened([group([working(1)], { state: "working" })]);
  assert.equal(page.made.lines.length, 1);
  page.made.goesOn(group([branch(1)]));
  await page.pass(50);
  assert.equal(page.made.lines[0].isClosed, true);
  assert.deepEqual(page.cells()[0].slice(0, 2), ["1 Way 1", "Passed"]);
});

test("the line closes with the debugger", async () => {
  const page = await opened([group([working(1)], { state: "working" })]);
  await page.toggle();
  assert.equal(page.made.lines[0].isClosed, true);
});

test("the end is said, also to who looks at something else", async () => {
  const page = await opened([group([working(1), working(2)], { state: "working" })]);
  await page.press("Step");
  page.made.goesOn(group([branch(1), branch(2, { verdict: verdict("failed") })]));
  await page.pass(50);
  assert.match(words(page.find(".dbg-spoken")), /The 2 branches have ended\. 1 passed the check\./);
});

test("why the next one waits is said", async () => {
  const waits = { memory: /waits until this computer has more memory free/, disk: /waits until there is more room on the disk/, room: /waits until another agent has ended/ };
  for (const [why, said] of Object.entries(waits)) {
    const page = await opened([group([working(1), waiting(2)], { state: "working", waits: why })]);
    assert.match(page.said(), said);
  }
});

test("all of them can be stopped, or one", async () => {
  const page = await opened([group([working(1), waiting(2)], { state: "working" })]);
  await page.press("Stop all");
  assert.deepEqual(page.made.sent, [["POST /stop", "br_1", { branch: null }]]);
  page.rows()[0].querySelector("button").click();
  await page.pass(200);
  await page.press("Stop");
  assert.deepEqual(page.made.sent.at(-1), ["POST /stop", "br_1", { branch: 1 }]);
});

test("the effort of a branch is named, also one that few models have", async () => {
  const page = await opened([group([branch(1, { effort: "persistent" })])]);
  await page.rows()[0].querySelector("button").click();
  await page.pass(200);
  assert.match(page.said(), /Effort ?Persistent/);
});

test("a branch opens to what it was told, its check, its own words and its files", async () => {
  const page = await opened([group([branch(1, { model: "gemini/gemini-4-neon", effort: "low", without: ["patch"], verdict: verdict("failed", { text: "1 of 4 fails: the total is 11.89" }) }), branch(2)])]);
  await page.rows()[1].querySelector("button").click();
  await page.pass(200);
  assert.equal(page.step(), "1 Way 1");
  const said = page.said();
  assert.match(said, /What it was told.*Fix it\. Way 1/);
  assert.match(said, /The check failed.*node --test.*exit code 1.*1 of 4 fails: the total is 11\.89/);
  assert.match(said, /What it says itself.*I did it in way 1\./);
  assert.match(said, /Gemini 4 Neon.*Low.*Without patch/);
  assert.match(said, /1 changed file.*src\/cart\.mjs/);
  assert.ok(page.asks.includes("GET /branches/br_1/1/changes"));
  const change = page.find(".dbg-change");
  change.open = true;
  change.dispatchEvent(new Event("toggle"));
  await page.pass(200);
  assert.ok(page.asks.includes("GET /branches/br_1/1/change?path=src%2Fcart.mjs"));
  assert.match(words(change), /before.*after/);
  assert.equal(page.dock().querySelectorAll("button").find((one) => words(one) === "Go on…"), undefined, "it has ended by itself");
  await page.press("All branches");
  assert.equal(page.rows().length, 2);
  assert.equal(words(page.document.activeElement), "Way 1", "the keys are where they were");
});

test("the page of a branch follows it, and reads what it changed when it has ended", async () => {
  const page = await opened([group([working(1, { files: files() })], { state: "working" })]);
  page.rows()[0].querySelector("button").click();
  await page.pass(200);
  assert.match(page.said(), /Running node --test/);
  assert.equal(page.asks.some((one) => one.endsWith("/changes")), false, "its files are still changing");
  page.made.goesOn(group([branch(1, { state: "failed", error: "The model refused the request.", verdict: null })]));
  await page.pass(100);
  assert.match(page.said(), /Ended with an error.*The model refused the request\..*1 changed file/);
  assert.ok(page.asks.includes("GET /branches/br_1/1/changes"));
});

test("what was not checked is not called right", async () => {
  const page = await opened([group([branch(1, { verdict: null })], { check: null })]);
  assert.match(page.said(), /Nothing checked them/);
  page.rows()[0].querySelector("button").click();
  await page.pass(200);
  assert.match(page.said(), /Nothing has checked what it made\. What it says itself is not a proof\./);
  const unknown = await opened([group([branch(1, { verdict: verdict("unknown", { why: "The check was stopped after 10 minutes." }) })])]);
  assert.equal(unknown.cells()[0][1], "Not checked");
  unknown.rows()[0].querySelector("button").click();
  await unknown.pass(200);
  assert.match(unknown.said(), /The check was stopped after 10 minutes\./);
  // One that did not run took no time.
  const why = "Its copy of the project could not be made: the disk is full.";
  const unmade = await opened([group([branch(1, { verdict: verdict("unknown", { why, text: "", wall_ms: null }) })])]);
  unmade.rows()[0].querySelector("button").click();
  await unmade.pass(200);
  assert.match(unmade.said(), /Nobody knows whether it is right.*Its copy of the project could not be made: the disk is full\./);
  assert.equal(words(unmade.dock().querySelector(".dbg-ran")), "node --test");
});

test("a branch that changed the tests says so, and what nobody has a copy of", async () => {
  const page = await opened([group([branch(1, { files: files({ tests: ["test/cart.test.mjs"], missing: ["big.bin"] }) })])]);
  page.rows()[0].querySelector("button").click();
  await page.pass(200);
  assert.match(page.said(), /It changed test\/cart\.test\.mjs itself, so a check that passes says less\./);
  assert.match(page.said(), /Of big\.bin there is no copy\./);
});

test("a stopped branch goes on or begins afresh, and only when what it may cost is agreed to", async () => {
  const stopped = branch(2, { state: "stopped", verdict: null, files: files() });
  const page = await opened([group([branch(1), stopped], { state: "stopped" })]);
  await page.press("Go on…");
  assert.match(words(page.sheet()), /1 branch has not ended by itself.*\$0\.04 of \$0\.50 are spent/);
  await page.inSheet("Go on");
  assert.match(words(page.sheet()), /Agree first to what this may cost\./);
  assert.deepEqual(page.made.sent, []);
  await page.tick(page.sheet());
  await page.inSheet("Go on");
  assert.deepEqual(page.made.sent, [["POST /again", "br_1", { branch: null, how: "go_on", ceiling_micro_usd: 500_000, is_agreed: true }]]);
  assert.equal(page.sheet(), null);
  page.rows().at(-1).querySelector("button").click();
  await page.pass(200);
  await page.press("Go on…");
  const how = page.sheet().querySelector("select");
  how.value = "afresh";
  how.dispatchEvent(new Event("change", { bubbles: true }));
  await page.tick(page.sheet());
  await page.inSheet("Begin afresh");
  assert.deepEqual(page.made.sent.at(-1), ["POST /again", "br_1", { branch: 2, how: "afresh", ceiling_micro_usd: 500_000, is_agreed: true }]);
});

test("one whose copy of the project is gone can only begin again", async () => {
  const halted = (n, more) => branch(n, { state: "stopped", verdict: null, files: files(), ...more });
  const page = await opened([group([halted(1), halted(2, { folder: null })], { state: "stopped" })]);
  page.rows().at(-1).querySelector("button").click();
  await page.pass(200);
  await page.press("Go on…");
  assert.match(words(page.sheet()), /Branch 2 has not ended by itself\..* What it worked in is gone, so it can only begin again\./);
  assert.equal(page.sheet().querySelector("select"), null);
  await page.tick(page.sheet());
  await page.inSheet("Begin afresh");
  assert.deepEqual(page.made.sent, [["POST /again", "br_1", { branch: 2, how: "afresh", ceiling_micro_usd: 500_000, is_agreed: true }]]);
});

test("those that can go on say how long, and one that never began is no reason to begin all again", async () => {
  const halted = branch(1, { state: "stopped", verdict: null, files: files() });
  const page = await opened([group([halted, waiting(2, { state: "interrupted" })], { state: "interrupted" })]);
  await page.press("Go on…");
  assert.match(words(page.sheet()), /Their copies of the project stay for a week after they ended\./);
  const how = page.sheet().querySelector("select");
  assert.equal(how.value, "go_on");
  await page.choose(how, "afresh");
  assert.doesNotMatch(words(page.sheet()), /for a week/);
});

/** Its agent is done, and somebody stopped the check. */
const unchecked = (n, more) => branch(n, { state: "stopped", verdict: null, files: files(), is_made: true, ...more });

test("a check that was stopped goes on without a question about money", async () => {
  const page = await opened([group([branch(1), unchecked(2), unchecked(3)], { state: "stopped" })]);
  /** The amount, and the tick that agrees to it. */
  const asked = () => ["text", "checkbox"].map((type) => isInSight(page.sheet().querySelectorAll("input").find((one) => (one.type || "text") === type)));
  await page.press("Go on…");
  assert.match(words(page.sheet()), /2 branches are done but for the check, which costs nothing\./);
  assert.doesNotMatch(allInSight(page.sheet()), /not ended by themselves/);
  assert.deepEqual(asked(), [false, false]);
  // To begin afresh costs something.
  const how = page.sheet().querySelector("select");
  await page.choose(how, "afresh");
  assert.deepEqual(asked(), [true, true]);
  await page.inSheet("Begin afresh");
  assert.match(words(page.sheet()), /Agree first to what this may cost\./);
  await page.choose(how, "go_on");
  await page.inSheet("Run the check");
  assert.deepEqual(page.made.sent, [["POST /again", "br_1", { branch: null, how: "go_on", ceiling_micro_usd: null, is_agreed: false }]]);
  assert.equal(page.sheet(), null);
});

test("the page of a branch says when only its check is missing", async () => {
  const page = await opened([group([branch(1), unchecked(2)], { state: "stopped" })]);
  page.rows().at(-1).querySelector("button").click();
  await page.pass(200);
  assert.match(page.said(), /It is done but for the check\./);
  await page.press("Go on…");
  assert.match(words(page.sheet()), /Branch 2 is done but for the check, which costs nothing\./);
  await page.inSheet("Run the check");
  assert.deepEqual(page.made.sent, [["POST /again", "br_1", { branch: 2, how: "go_on", ceiling_micro_usd: null, is_agreed: false }]]);
});

test("for those that are done nothing is put aside when others go on with them", async () => {
  const halted = branch(1, { state: "stopped", verdict: null, totals: totals({ cost_micro_usd: 90_000 }), room_micro_usd: 250_000 });
  const page = await opened([group([halted, unchecked(2, { room_micro_usd: 900_000 })], { state: "stopped", ceiling_micro_usd: 100_000 })]);
  await page.press("Go on…");
  assert.match(words(page.sheet()), /2 branches have not ended by themselves/);
  assert.equal(page.sheet().querySelectorAll("input").find((one) => one.type !== "checkbox").value, "0.50", "0.13 are spent, 0.10 for the first one, and its room");
});

test("what the check said is shown of one too that reached its limit or failed", async () => {
  const page = await opened([group([branch(1, { state: "stopped", error: "It reached its limit.", verdict: verdict("passed"), files: files() })], { state: "stopped" })]);
  page.rows()[0].querySelector("button").click();
  await page.pass(200);
  assert.match(page.said(), /It reached its limit\..*The check passed/);
});

test("news take nothing away that somebody is about to press or reads", async () => {
  const all = (cost, more = []) => group([working(1, { totals: totals({ cost_micro_usd: cost }) }), waiting(2), ...more], { state: "working" });
  const page = await opened([all(10_000)]);
  const button = (name) => page.button(name, page.dock());
  /** Whether the same things are still there after news, and the keys too. */
  const stays = async (find, news) => {
    const before = find();
    assert.ok(before.every(Boolean));
    before[0].focus();
    page.made.goesOn(news);
    await page.pass(200);
    assert.deepEqual(find().map((one, at) => one === before[at]), before.map(() => true));
    assert.ok(page.document.activeElement === before[0]);
  };
  await stays(() => [button("Stop all"), button("All 2")], all(20_000));
  assert.match(page.said(), /\$0\.02 of \$0\.50 spent/);
  page.made.goesOn(all(20_000, [branch(3)]));
  await page.pass(200);
  assert.ok(button("All 3") && button("Passed 1"), "what is new in them is there");
  page.rows()[0].querySelector("button").click();
  await page.pass(200);
  await stays(() => [button("Stop"), page.dock().querySelector(".dbg-said p")], all(30_000));
  assert.match(page.said(), /\$0\.0300/);
  // It is done now, so that there is nothing to stop. The keys are not lost with that.
  page.made.goesOn(group([branch(1), waiting(2)], { state: "working" }));
  await page.pass(200);
  assert.equal(button("Stop"), undefined);
  assert.equal(words(page.document.activeElement), "All branches");
});

test("the time of a branch at work goes on without news, and only while somebody sees it", async () => {
  const begun = 1_798_000_000_000;
  const page = await opened([group([working(1, { started_ms: begun })], { state: "working" })]);
  const clock = page.of("Date");
  const drawn = [];
  clock.now = () => (drawn.push(1), begun + 65_000);
  await page.pass(1100);
  assert.equal(page.cells()[0].at(-2), "1 min 5 s");
  /** Nothing is drawn while another tab is open, and the time is right at once when somebody comes back. */
  const isQuiet = async (seconds) => {
    await page.press("Step");
    clock.now = () => (drawn.push(1), begun + seconds * 1000);
    drawn.length = 0;
    await page.pass(5000);
    assert.deepEqual(drawn, []);
    await page.press("Branches");
  };
  await isQuiet(70);
  assert.equal(page.cells()[0].at(-2), "1 min 10 s");
  page.rows()[0].querySelector("button").click();
  await page.pass(200);
  clock.now = () => begun + 80_000;
  await page.pass(1100);
  assert.match(page.said(), /Time\s*1 min 20 s so far/);
  await isQuiet(90);
  assert.match(page.said(), /Time\s*1 min 30 s so far/);
});

test("what became of the branches while another tab was open is there when somebody comes back", async () => {
  const page = await opened([group([working(1), waiting(2)], { state: "working" })]);
  await page.press("Step");
  page.made.goesOn(group([branch(1), branch(2, { state: "failed", error: "The model gave up." })]));
  await page.pass(300);
  await page.press("Branches");
  assert.deepEqual(page.cells().map((row) => row[1]), ["Passed", "Ended with an error"]);
  assert.equal(page.button("Stop all", page.dock()), undefined);
});

test("a branch whose agent is between two steps is not said to begin", async () => {
  const at = (more) => working(1, { doing: null, ...more });
  const page = await opened([group([at({ totals: null }), at({ n: 2 }), at({ n: 3, is_made: true })], { state: "working" })]);
  assert.deepEqual(page.cells().map((row) => row[1]), ["Beginning", "Working", "Keeping what it changed"]);
});

test("a branch that only had its check has no limit to speak of", async () => {
  const page = await opened([group([branch(1, { limit_micro_usd: 0 })])]);
  page.rows()[0].querySelector("button").click();
  await page.pass(200);
  assert.doesNotMatch(page.said(), /Limit/);
});

test("how long an interrupted branch worked is not known when nobody saw its end", async () => {
  const page = await opened([group([branch(1), branch(2, { state: "interrupted", ended_ms: null, verdict: null })], { state: "interrupted" })]);
  const times = page.rows().map((row) => words(row.querySelectorAll("td").at(-2)));
  assert.deepEqual([times[0] === "Not known", times[1]], [false, "Not known"], "and no time that grows");
});

test("for another try it proposes what that needs beside what is spent", async () => {
  const atItsLimit = (n) => branch(n, { state: "stopped", verdict: null, limit_micro_usd: 300_000, totals: totals({ cost_micro_usd: 90_000 }), least_micro_usd: 160_000, room_micro_usd: 250_000 });
  const page = await opened([group([atItsLimit(1), atItsLimit(2), atItsLimit(3), branch(4)], { state: "stopped", ceiling_micro_usd: 500_000, at_once: 2 })]);
  const amount = () => page.sheet().querySelectorAll("input").find((one) => one.type !== "checkbox").value;
  await page.press("Go on…");
  assert.equal(amount(), "1.10", "0.29 are spent, 0.10 for each of three, and room for two at once");
  page.page.closeSheet();
  page.rows().find((row) => words(row).includes("Way 2")).querySelector("button").click();
  await page.pass(200);
  await page.press("Go on…");
  assert.equal(amount(), "0.65", "only the second one");
});

test("the limit of the group stays when it is enough for another try", async () => {
  const stopped = branch(1, { state: "stopped", verdict: null });
  const page = await opened([group([stopped], { state: "stopped", ceiling_micro_usd: 5_000_000 })]);
  await page.press("Go on…");
  assert.equal(page.sheet().querySelectorAll("input").find((one) => one.type !== "checkbox").value, "5.00");
});

test("what is left of the limit can be the reason that the next one waits", async () => {
  const page = await opened([group([working(1), waiting(2)], { state: "working", waits: "limit" })]);
  assert.match(page.said(), /The next one waits until one at work has ended, because what is left of the limit is not enough for another\./);
});

test("the page of a branch says what it could spend", async () => {
  const page = await opened([group([branch(1, { limit_micro_usd: 591_819 })])]);
  page.rows()[0].querySelector("button").click();
  await page.pass(200);
  assert.match(page.said(), /Limit\s*\$0\.5918(?!\d)/, "as finely as what it cost");
});

test("of several groups the newest is shown, and another one can be chosen", async () => {
  const page = await opened([group([branch(1), branch(2)], { id: "br_2", event: 8 }), group([branch(1)])]);
  assert.equal(page.rows().length, 2);
  const choice = page.find(".dbg-branches select");
  assert.deepEqual(choice.querySelectorAll("option").map(words).map((one) => one.replace(/, .*/, "")), ["2 branches from step 8", "1 branch from step 5"]);
  choice.value = "br_1";
  choice.dispatchEvent(new Event("change", { bubbles: true }));
  await page.pass(50);
  assert.equal(page.rows().length, 1);
});

test("branches that were started in another window are there when the tab is opened again", async () => {
  const page = await opened([]);
  assert.match(page.said(), /No branches yet/);
  page.made.groups = [group([working(1), waiting(2)], { state: "working" })];
  await page.press("Step");
  await page.press("Branches");
  assert.deepEqual(page.names(), ["1 Way 1", "2 Way 2"]);
  assert.equal(page.made.lines.length, 1, "and what they do from now on is heard");
});

test("what is known stays in sight while it is read again, also when that fails", async () => {
  let isDown = false;
  const page = await opened([], {}, { routes: { "/branches": () => (isDown ? { code_: 500, said_: { error: "store", message: "The disk is full." } } : { groups: [group([branch(1), branch(2)])] }) } });
  const [row] = page.rows();
  isDown = true;
  await page.press("Step");
  await page.press("Branches");
  assert.ok(page.rows()[0] === row, "the row is still the same one");
  assert.match(page.said(), /The disk is full\./);
  isDown = false;
  await page.press("Step");
  await page.press("Branches");
  assert.doesNotMatch(page.said(), /The disk is full/);
});

test("the step where they begin can be looked at", async () => {
  const page = await opened([group([branch(1)])]);
  await page.press("Step 5");
  assert.equal(page.step(), "Claude Sonnet 5.6");
  assert.match(page.said(), /Now the tests\./);
});

test("deleting asks first, and says what stays", async () => {
  const page = await opened([group([branch(1), branch(2)])]);
  await page.press("Delete…");
  assert.match(words(page.sheet()), /Their copies of the project and what they changed are gone then\. What you brought into the folder stays\./);
  assert.deepEqual(page.made.sent, []);
  page.made.groups = [];
  await page.inSheet("Delete 2 branches");
  assert.deepEqual(page.made.sent, [["DELETE ", "br_1"]]);
  assert.match(page.said(), /No branches yet/);
});

test("nothing is deleted while they work", async () => {
  const page = await opened([group([working(1)], { state: "working" })]);
  assert.equal(page.dock().querySelectorAll("button").find((one) => words(one) === "Delete…"), undefined);
});

test("what cannot be read or done is said, and can be tried again", async () => {
  let isDown = true;
  const page = await opened([group([working(1)], { state: "working" })], { "POST /stop": () => ({ code_: 409, said_: { error: "not_yours", message: "Another window of Recodeing runs them." } }) },
    { routes: { "/branches": () => (isDown ? { code_: 500, said_: { error: "store", message: "The disk is full." } } : { groups: [group([branch(1)])] }) } });
  assert.match(page.said(), /The disk is full\./);
  isDown = false;
  await page.press("Try again");
  assert.equal(page.rows().length, 1);
  const other = await opened([group([working(1)], { state: "working" })], { "POST /stop": () => ({ code_: 409, said_: { error: "not_yours", message: "Another window of Recodeing runs them." } }) });
  await other.press("Stop all");
  assert.match(other.said(), /Another window of Recodeing runs them\./);
});

test("what cannot be read while they work is said, and what is known stays", async () => {
  const atWork = (all) => group(all, { state: "working" });
  const page = await opened([atWork([working(1), waiting(2)])]);
  page.made.lines[0].say({ error: "store_failed", message: "The saved chats cannot be read." });
  await page.pass(50);
  assert.match(page.said(), /The saved chats cannot be read\./);
  assert.deepEqual(page.names(), ["1 Way 1", "2 Way 2"]);
  page.made.goesOn(atWork([working(1), working(2)]));
  await page.pass(50);
  assert.doesNotMatch(page.said(), /cannot be read/, "it can again");
  assert.equal(page.made.lines.length, 1, "over the same line");
});

test("a group that could not be made says why", async () => {
  const page = await opened([group([waiting(1)], { state: "failed", error: "The files of that step could not be written: the disk is full." })]);
  assert.match(page.said(), /The files of that step could not be written: the disk is full\./);
});

/** Starts one branch from the step that is picked, as a person does it. */
async function startOne(page) {
  await page.press("Step");
  await page.press("Fork from here…");
  page.sheet().querySelector("textarea").value = "Another way";
  for (const box of page.sheet().querySelectorAll("label.tick input").filter(isInSight)) box.checked = true;
  page.sheet().querySelector("form").dispatchEvent(new Event("submit", { cancelable: true, bubbles: true }));
  await page.pass(300);
  assert.equal(page.sheet(), null);
}

test("branches that have just been started are what is shown next, also when others were shown before", async () => {
  const groups = [group([branch(1), branch(2)])];
  const page = await opened(groups, {}, { routes: { "/branches": (query, rest, { method }) => {
    if (method !== "POST") return { groups };
    groups.unshift(group([waiting(1)], { id: "br_9", event: 8, state: "preparing" }));
    return { code_: 201, said_: groups[0] };
  } } });
  assert.equal(page.rows().length, 2);
  await startOne(page);
  assert.equal(words(page.dock().querySelectorAll("[role=tab]").find((tab) => tab.getAttribute("aria-selected") === "true")), "Branches");
  assert.equal(page.rows().length, 1);
  assert.match(page.said(), /Getting the files ready/);
  const choice = page.find(".dbg-branches select");
  choice.value = "br_1";
  choice.dispatchEvent(new Event("change", { bubbles: true }));
  await page.pass(50);
  assert.equal(page.rows().length, 2, "the ones from before can still be looked at");
  choice.isConnected || assert.equal(page.find(".dbg-branches select").value, "br_1");
  page.find(".dbg-branches select").value = "br_9";
  page.find(".dbg-branches select").dispatchEvent(new Event("change", { bubbles: true }));
  await page.pass(50);
  await page.press("Step");
  await page.press("Branches");
  assert.equal(page.rows().length, 1, "and they stay the ones that are shown");
});

test("the steps of a branch are looked at in the same debugger, and the chat is one press away", async () => {
  const own = recorded(STEPS.map((event) => ({ ...event, label: `${event.label} in a branch` })));
  const page = await opened([group([branch(1)])], {}, { threads: { tk_b1: own } });
  page.rows()[0].querySelector("button").click();
  await page.pass(200);
  await page.press("Look at its steps");
  assert.match(words(page.dock()), /Branch 1, Way 1/);
  assert.ok(page.steps().every((one) => /in a branch/.test(one)), page.steps().join("\n"));
  await page.press("Back to the chat");
  assert.ok(page.steps().every((one) => !/in a branch/.test(one)));
  assert.equal(page.step(), "1 Way 1", "the branch is still open");
});

test("nothing is offered at the steps of a branch that only works at those of a chat", async () => {
  const failed = STEPS.find(({ state }) => state === "failed");
  const wrong = { id: 1, wrong: "call", turn: 2, event: failed.id, other: null, settled: null, amount: 1 };
  const own = Object.assign(recorded(STEPS, { "/findings": () => ({ findings: [wrong], events: [failed], is_behind: false }) }), { isBranch: true });
  const page = await opened([group([branch(1)])], {}, { threads: { tk_b1: own } });
  const offered = (names) => names.filter((name) => page.button(name, page.dock()));
  const ofStep = ["Show in chat", "Go back…", "Fork from here…"];
  await page.press("Step");
  assert.deepEqual(offered(ofStep), ofStep);
  await page.press("Branches");
  page.rows()[0].querySelector("button").click();
  await page.pass(200);
  await page.press("Look at its steps");
  await page.press("Step");
  assert.deepEqual(offered(ofStep), []);
  assert.doesNotMatch(page.said(), /Checkpoint/);
  assert.equal(page.dock().querySelectorAll(".dbg-step.is-checkpoint").length, 0);
  await page.press("Problems");
  assert.deepEqual(offered(["Inspect", "Compare", "Fork before this…", "Retry in a copy…"]), ["Inspect", "Compare"]);
  await page.press("Branches");
  assert.match(page.said(), /This is a branch itself/);
  assert.deepEqual(offered(["Fork from this step…"]), []);
  await page.press("Back to the chat");
  await page.press("Step");
  assert.deepEqual(offered(ofStep), ofStep);
});

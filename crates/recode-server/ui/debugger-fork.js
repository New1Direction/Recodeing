"use strict";
// Going on from an earlier step of a chat in other ways: one to thirty branches, each with an instruction of its own, in a
// copy of the project of its own. The sheet says where they begin, what is not known and what they may cost. Nothing starts
// before the person has agreed to that.
(() => {
  const Words = globalThis.RecodeDebuggerWords;
  const { make, press, text, line, unknowns, tick, amount, inFives } = globalThis.RecodeDebuggerParts;

  const COUNTS = [1, 5, 10, 30];
  /** The most letters in a name that is made from an instruction. */
  const LONGEST = 60;
  /** What a branch may spend when nobody knows what the chat itself cost from there. */
  const UNKNOWN_COST = 500_000;
  const CENT = 10_000;
  /** So many times what the chat cost: another way can be the longer one. */
  const LONGER = 3;
  /** Connections that a plan pays for. */
  const PLANS = ["claude-agent", "gemini-agent", "chatgpt"];

  /** Ways to do something that are different from each other, for branches that nobody wrote anything else for. */
  const WAYS = [
    ["Cause first", "Find the cause first. Change nothing until you can say it in one sentence."],
    ["Smallest change", "Make the smallest change that is enough."],
    ["Test first", "Write a test first that fails for this reason. Then make it pass."],
    ["At the source", "Change the place where the wrong thing comes from, not the place where it shows."],
    ["Start over", "Take back what was changed for this so far, and begin again without it."],
    ["As the project does", "Do it the way the rest of this project does such things."],
    ["Written anew", "Write the part that is at fault anew, with the same inputs and results."],
    ["Callers first", "Read everything that uses this code before you change it."],
    ["Edges first", "Look at the edge cases first: nothing, one, very many, less than zero, and halves."],
    ["By hand", "Go through one example by hand, step by step, and compare it with what the code does."],
    ["What works", "Compare a case that works with one that does not, and follow the difference."],
    ["In the history", "Look in the history of these files for the change that broke it."],
    ["One place", "Put the rule into one place and use it from everywhere."],
    ["Only once", "Work it out once and pass the result on, so that it cannot be done twice."],
    ["Late rounding", "Keep exact values for as long as you can, and round or shorten only at the end."],
    ["Less code", "Take code away rather than adding some."],
    ["Easy to read", "Make it easy to read, even when that takes more lines."],
    ["Cannot go wrong", "Make the wrong state impossible instead of checking for it."],
    ["Check at the edge", "Check what comes in at the place where it comes in, and trust it inside."],
    ["Something new", "Leave what others use as it is, and add something new beside it."],
    ["No new parts", "Use only what the language and its standard library have."],
    ["The tests are right", "Take the tests as the truth, and change only the code."],
    ["Doubt the tests", "Find out first whether the tests ask for the right thing."],
    ["Small steps", "Run the tests after each single change, and take back what did not help."],
    ["First failure only", "Look only at the first failure. Make that right, then look again."],
    ["Two plans", "Write down two ways to do it, say which one is better and why, then do that one."],
    ["Everywhere", "Look for the same mistake in the rest of the project, and correct it there too."],
    ["Doubt the data", "Look at the data first. Perhaps that is wrong, and not the code."],
    ["Show the steps", "Print what happens in between, run it, and take the printing out again at the end."],
    ["Somewhere else", "Take what was tried so far as wrong, and look for the cause somewhere else."],
  ];

  const branches = (count) => Words.many(count, "branch", "branches");
  /** The first line of `told`, or its first words. */
  function shortOf(told) {
    const line = told.split("\n", 1)[0].replace(/\s+/g, " ").trim();
    if (line.length <= LONGEST) return line;
    const words = line.slice(0, LONGEST - 1);
    return `${words.includes(" ") ? words.slice(0, words.lastIndexOf(" ")) : words}…`;
  }
  const dollars = (micro) => globalThis.RecodeDollars.text(micro, "exact");

  /** What each of `count` branches can spend of a limit. The most that a next request can cost, `room`, stands aside for as many as
   *  can work at once: `at_once`, or fewer when that would leave less than a quarter. The server divides in the same way. */
  function shareOf({ ceiling, count, at_once: most, room }) {
    const fit = Math.floor((ceiling * 3) / 4 / Math.max(room, 1));
    const together = Math.max(1, Math.min(fit, most, count));
    return Math.max(0, Math.floor((ceiling - room * together) / count));
  }
  const tooLow = (least) => `The limit has to be ${dollars(Math.ceil(least / CENT) * CENT)} or more. A request is only sent when the most that it can cost is still left.`;
  const listen = (node, name, run) => { node.addEventListener(name, run); return node; };

  /** A select with the models that are connected, but for `not`. The first choice is the one that changes nothing. */
  function modelField(first, not) {
    const field = choiceField([]);
    populateRoutingSelect(field, (providersState?.models ?? []).filter((one) => `${one.provider}/${one.model}` !== not), "", "", first);
    return field;
  }
  const effortField = (first) => choiceField([["", first], ...Object.entries(Words.EFFORTS)]);

  /** The tools of an agent: a button that says which ones it has, and a tick for each. As long as nothing was chosen here,
   *  `above()` counts, and the button says `same`. */
  function toolsField(names, same = "", above = () => []) {
    let without = null;
    const list = make("div", "dbg-fork-tools");
    list.hidden = true;
    const taken = () => without ?? above();
    const ticks = names.map((name) => {
      const { box, node } = tick(make("code", "", name));
      listen(box, "change", () => {
        without = names.filter((other, at) => !ticks[at].checked);
        say();
      });
      list.append(node);
      return box;
    });
    const chosen = make("span", "dd-label");
    const button = press("dd-btn", () => {
      list.hidden = !list.hidden;
      button.setAttribute("aria-expanded", String(!list.hidden));
      say();
    }, chosen, make("span", "dd-chev"));
    button.setAttribute("aria-expanded", "false");

    function say() {
      const gone = taken();
      for (const [at, box] of ticks.entries()) box.checked = !gone.includes(names[at]);
      chosen.textContent = without === null && same ? same
        : gone.length === 0 ? `All ${Words.many(names.length, "tool")}` : gone.length === 1 ? `Without ${gone[0]}` : `Without ${Words.many(gone.length, "tool")}`;
    }
    say();
    return { button, list, say, get without() { return taken(); } };
  }

  /** What the chat itself went on to cost from there to the end of that turn, or null when that is not known. */
  async function costFrom(thread, plan) {
    const [step, turn] = await Promise.all([thread.event(plan.event), plan.turn ? thread.event(plan.turn) : null]);
    if (!step || !turn?.end) return null;
    const { totals } = (await thread.ask(`/profile?from=${step.start}&until=${turn.end}`)).profile;
    return totals.requests > 0 && !totals.without_cost ? totals.cost : null;
  }

  /** What stands above the form: where the branches begin, and what they begin with. */
  function placeOf(thread, plan, first, picked, toStep) {
    const goes = plan.kind === "message"
      ? "What you write takes the place of this message. Nothing after it goes along."
      : `The agent goes on with the ${Words.many(plan.messages, "message")} that it had then.`;
    return [
      text("Each branch goes on from before this step in a copy of the project of its own. This chat and your files stay as they are."),
      ...(first ? [make("div", "dbg-rows-of", line(first, thread.now, toStep))] : []),
      text(picked.id === plan.event ? goes : `This is where the agent decided on the step that you picked. ${goes}`),
    ];
  }

  /** What the branches have besides the files of the project, and what of those they do not have. That depends on whether they
   *  begin with the files as they were `"then"` or as they are `"now"`. */
  function filesOf(files, from) {
    const { left_out: left, left_out_count: count } = from === "now" ? files.now : files;
    const { along } = files;
    const names = (list) => list.flatMap((name, at) => [at ? ", " : " ", make("code", "", name)]);
    return [
      ...(count ? [make("p", "dbg-aside", "Not taken along:", ...names(left), count > left.length ? ` and ${count - left.length} more` : "")] : []),
      ...(along.length ? [make("p", "dbg-aside", "Taken along from the project as it is now:", ...names(along))] : []),
    ];
  }

  /** The form. `start(asked)` sends it, and `priceOf(model)` asks what a request there costs with another model. */
  function formOf(plan, cost, isAgain, { start, priceOf }, above) {
    const { files } = plan;
    let count = 1;
    /** What the person was asked to agree to last. */
    let asked = "";

    // ---- what all of them get ----

    const what = textField({ rows: 3, value: plan.instruction || (isAgain ? "Go on." : ""), placeholder: "Try it another way" });
    const whatField = sheetField("What should it do?", what);
    const chat = (name) => (name ? `${name}, as in this chat` : "As in this chat");
    const own = plan.model ? Words.modelOf(plan.model) : "";
    // Without a price nothing can be held to a limit.
    const not = plan.has_price === false ? plan.model : null;
    const noPrice = (name) => `Nobody knows what ${(name && Words.modelOf(name)) || "the model of this chat"} costs, so a branch with it cannot be held to a limit.`;
    const model = modelField(not ? "Choose a model" : chat(own), not);
    const effort = effortField(chat(plan.effort && Words.effortOf(plan.effort)));
    const tools = toolsField(plan.tools);

    // ---- how they differ ----

    const rows = [];
    const list = make("div", "dbg-ways");

    function newRow() {
      const [, way] = WAYS.find(([, said]) => rows.every((row) => row.way.value !== said)) ?? ["", ""];
      const row = { way: textField({ value: way, maxLength: 2000 }), model: modelField("The same model", not), effort: effortField("The same effort"), tools: toolsField(plan.tools, "The same tools", () => tools.without) };
      row.number = make("span", "dbg-number");
      row.remove = press("button icon-btn", () => {
        rows.splice(rows.indexOf(row), 1);
        take(count - 1);
      }, "✕");
      row.node = make("div", "dbg-way", row.number, row.way, row.model, row.effort, row.tools.button, row.remove);
      return row;
    }

    /** From now on there are `next` branches. What was written for more of them is kept. */
    function take(next) {
      count = next;
      while (rows.length < count) rows.push(newRow());
      const isSeveral = count > 1;
      whatField.querySelector("span").textContent = isSeveral ? "What should all of them do?" : "What should it do?";
      for (const [at, row] of rows.slice(0, count).entries()) {
        row.number.textContent = String(at + 1);
        row.way.setAttribute("aria-label", `What only branch ${at + 1} should do`);
        row.model.setAttribute("aria-label", `Model of branch ${at + 1}`);
        row.effort.setAttribute("aria-label", `Effort of branch ${at + 1}`);
        row.remove.setAttribute("aria-label", `Take branch ${at + 1} away`);
        row.remove.title = "Take this one away";
      }
      list.replaceChildren(...(isSeveral ? rows.slice(0, count).flatMap((row) => [row.node, row.tools.list]) : []));
      differ.hidden = !isSeveral;
      atOnce.hidden = !isSeveral;
      for (const button of counts.children) {
        const isIt = Number(button.textContent) === count;
        button.classList.toggle("is-active", isIt);
        button.setAttribute("aria-pressed", String(isIt));
      }
      sayMoney();
    }

    const counts = make("div", "rebot-mode-seg", ...COUNTS.filter((one) => one <= plan.most).map((one) => press("rebot-mode-opt", () => take(one), String(one))));
    counts.setAttribute("role", "group");
    counts.setAttribute("aria-label", "How many branches");
    const differ = make("div", "dbg-fork-part", make("h3", "", "How they differ"), text("Each gets this on top of what all of them do. Write something else wherever you like."), list);

    // ---- files, check and money ----

    const from = choiceField([["then", "As they were then"], ["now", "As they are now"]]);
    const known = tick("Go on with what is known");
    const gaps = make("div", "dbg-fork-part");
    let isExact = true;
    const isUnknown = () => from.value === "then" && !isExact;
    function sayGaps(all) {
      isExact = !all.length;
      gaps.replaceChildren(...unknowns(all), known.node);
      gaps.hidden = !isUnknown();
    }
    sayGaps(files.gaps);
    const behind = make("div", "dbg-fork-part");
    function sayBehind() {
      behind.replaceChildren(...filesOf(files, from.value));
      behind.hidden = !behind.childElementCount;
    }
    sayBehind();
    listen(from, "change", () => { gaps.hidden = !isUnknown(); sayBehind(); });
    const check = textField({ value: plan.check?.command ?? "", placeholder: "npm test" });
    const most = choiceField(Array.from({ length: Math.max(1, plan.at_once) }, (one, at) => [String(at + 1), String(at + 1)]), String(plan.at_once));
    const atOnce = sheetField("How many work at once", most);
    const limit = amount();
    const each = make("small", "");
    const limitField = sheetField("Spend at most, in dollars", limit.field);
    limitField.append(each);
    const agreed = tick("");
    let isOwnLimit = false;
    /** What is known of the price of each model. Of the chat's own one that came with the rest. */
    const prices = new Map([[plan.model, plan]]);
    const valueOf = (select) => select.value.replace("::", "/") || null;
    const modelOf = (row) => (count > 1 ? valueOf(row.model) : null) ?? valueOf(model);
    const models = () => rows.slice(0, count).map((row) => modelOf(row) ?? plan.model);

    /** Asks for the price of each model that is new here. Without an answer nothing is said of it, and the server knows it then. */
    function learnPrices() {
      for (const name of models().filter((one) => !prices.has(one))) {
        if (prices.has(name)) continue;
        prices.set(name, {});
        priceOf(name).then((said) => { prices.set(name, said); sayMoney(); }, () => {});
      }
    }

    /** What a request of these branches can cost, and what they need to go on as far as the chat did, and further. */
    function needOf() {
      const known = models().map((name) => prices.get(name));
      const highest = (name) => Math.max(...known.map((price) => price[name] ?? 0));
      const times = ({ least_micro_usd: least }) => (least && plan.least_micro_usd ? least / plan.least_micro_usd : 1);
      const work = known.reduce((sum, price) => sum + inFives((cost === null ? UNKNOWN_COST : Math.max(cost * LONGER, 1)) * times(price)), 0);
      const room = highest("room_micro_usd");
      return { least: highest("least_micro_usd"), room, limit: inFives(work + room * Math.min(count, Number(most.value))) };
    }

    /** Who pays when it is no key that is billed. */
    function payerOf() {
      const plans = models().map((name) => PLANS.find((one) => name?.startsWith(`${one}/`)));
      const names = [...new Set(plans.filter(Boolean))].map((id) => providersState?.providers?.find((one) => one.id === id)?.name ?? "plan");
      if (!names.length) return "";
      return plans.every(Boolean) && names.length === 1
        ? `Your ${names[0]} pays for this, and the limit counts it at list prices.`
        : `Your ${names.join(" and your ")} pays for the branches that use it, and the limit counts them at list prices.`;
    }

    /** Says what the branches may spend. Whoever agreed to something else has not agreed to that. */
    function sayMoney() {
      learnPrices();
      const need = needOf();
      if (!isOwnLimit) limit.put(need.limit);
      const { micro } = limit;
      const share = micro === null ? 0 : shareOf({ ceiling: micro, count, at_once: Number(most.value), room: need.room });
      const about = `About ${globalThis.RecodeDollars.text(share < CENT ? share : share - (share % CENT))} ${count === 1 ? "of this is for the work" : "for each branch"}.`;
      const aside = need.room ? "The rest stands aside, because a request is only sent when the most that it can cost is still left." : "";
      const before = cost === null ? "" : `This chat itself cost ${Words.money(cost)} from here on, by the price list.`;
      const said = micro === null ? [] : micro < need.least ? [tooLow(need.least)] : [about, aside];
      each.textContent = [...said, before, payerOf()].filter(Boolean).join(" ");
      agreed.said.textContent = micro === null ? "These may spend that" : `These may spend up to ${dollars(micro)} ${count === 1 ? "in all" : "together"}`;
      const now = `${count} ${micro}`;
      if (now !== asked) agreed.box.checked = false;
      asked = now;
      form.querySelector("button[type=submit]").textContent = `Start ${branches(count)}`;
    }
    listen(limit.field, "input", () => { isOwnLimit = true; sayMoney(); });

    // ---- all of it ----

    /** What the server is asked for, or an error that says what is missing. */
    function wanted() {
      const all = what.value.trim();
      const list = rows.slice(0, count).map((row, at) => {
        const way = count > 1 ? row.way.value.trim() : "";
        if (!all && !way) throw new Error(count > 1 ? `Say what branch ${at + 1} should do.` : "Say what it should do.");
        const told = way || (count > 1 ? `Branch ${at + 1}` : all);
        const withModel = modelOf(row);
        const priced = withModel ?? plan.model;
        if (prices.get(priced)?.has_price === false) throw new Error(`${noPrice(priced)} Choose another model${count > 1 ? ` for branch ${at + 1}` : ""}.`);
        return {
          name: WAYS.find(([, said]) => said === told)?.[0] ?? shortOf(told), instruction: [all, way].filter(Boolean).join("\n\n"),
          model: withModel, effort: valueOf(row.effort) ?? valueOf(effort), without: row.tools.without,
        };
      });
      const { micro } = limit;
      if (micro === null) throw new Error("Say in dollars how much they may spend.");
      const { least } = needOf();
      if (micro < least) throw new Error(tooLow(least));
      if (isUnknown() && !known.box.checked) throw new Error("Some of the files are not known as they were then. Tick that they may go on with what is known, or begin with the files as they are now.");
      if (!agreed.box.checked) throw new Error("Agree first to what this may cost.");
      return {
        event: plan.event, files: from.value, with_gaps: isUnknown() && known.box.checked, branches: list, ceiling_micro_usd: micro, at_once: Number(most.value),
        check: check.value.trim() || null, is_agreed: true,
      };
    }

    const form = sheetForm([
      ...above, whatField, make("div", "orch-field", make("span", "", "How many branches"), counts),
      make("div", "dbg-fork-all", sheetField("Model", model), sheetField("Effort", effort), make("div", "orch-field", make("span", "", "Tools"), tools.button)), ...(not ? [text(noPrice(not))] : []), tools.list,
      differ,
      make("div", "dbg-fork-all", sheetField("Files", from), sheetField("Check", check, "When a branch is done, Recodeing runs this in a new copy with only what the branch changed, so nobody has to take the agent's word."), atOnce, limitField),
      gaps, behind, agreed.node,
    ], "Start", async () => {
      try {
        await start(wanted());
      } catch (error) {
        // The files have changed since this was opened, so that not all of them are known any more.
        if (error.code === "not_exact") sayGaps(error.said.gaps);
        throw error;
      }
    });
    form.classList.add("dbg-fork");
    // What all of them may use counts for each that has nothing of its own.
    listen(tools.list, "change", () => { for (const row of rows) row.tools.say(); });
    listen(form, "change", sayMoney);
    take(1);
    return form;
  }

  /** Asks how to go on from just before `event`. With `isAgain` it is to do the same once more, `pick(event)` looks at a step, and
   *  `begun(group)` hears of the branches that have started. */
  async function open({ thread }, event, { title = "Fork from here", isAgain = false, pick = () => {}, begun = () => {} } = {}) {
    const content = make("div", "dbg-back", text("Reading"));
    openSheet(title, content, { wide: true });
    const toStep = (one) => { closeSheet(); pick(one); };
    try {
      const [plan] = await Promise.all([thread.ask(`/fork/${event.id}`), providersState ? null : loadProviders()]);
      const [first, cost] = await Promise.all([thread.event(plan.event), plan.why_not ? null : costFrom(thread, plan)]);
      if (plan.why_not) {
        content.replaceChildren(...(first ? [make("div", "dbg-rows-of", line(first, thread.now, toStep))] : []), text(plan.why_not));
        return;
      }
      const start = async (asked) => {
        const group = await thread.ask("/branches", { method: "POST", body: asked });
        closeSheet();
        begun(group);
      };
      const priceOf = (model) => thread.ask(`/fork/${event.id}/price?model=${encodeURIComponent(model)}`);
      content.replaceChildren(formOf(plan, cost, isAgain, { start, priceOf }, placeOf(thread, plan, first, event, toStep)));
      startInSheet();
    } catch (error) {
      content.replaceChildren(text(`This could not be read. ${error.message}`));
    }
  }

  globalThis.RecodeDebuggerFork = { open, shareOf, WAYS };
})();

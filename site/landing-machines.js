/* The spend ceiling, the workers and the towers. Each one works out what happened and writes it on the
   page; the booth in the background, when there is one, acts it out. */
(function () {
  "use strict";

  const win = window;
  const doc = win.document;
  const byId = (id) => doc.getElementById(id);
  const all = (selector, root = doc) => [...root.querySelectorAll(selector)];
  const scene = win.boothWalk;
  const tell = (what, ...details) => {
    if (win.boothWalk) win.boothWalk[what](...details);
  };
  const dollars = (amount) => `$${amount.toFixed(2)}`;

  function element(tag, text) {
    const el = doc.createElement(tag);
    el.textContent = text;
    return el;
  }

  // ---- The spend ceiling ----

  const WORST = 280000; // micro-dollars: 48 KB of input and 16,000 tokens of output at list price
  const REAL = [230000, 190000, 260000, 210000, 240000, 170000, 250000, 220000, 200000, 240000];
  const MILLION = 1000000;
  const TEN_CENTS = 100000;

  /* Runs one budget to its end. `admits` decides from what is spent and what is in flight. */
  function spend(admits, atOnce) {
    const costs = [];
    let spent = 0,
      sent = 0,
      flying = [];
    for (;;) {
      while (flying.length < atOnce && admits(spent, flying.length)) {
        flying = [...flying, REAL[sent % REAL.length]];
        sent++;
      }
      if (!flying.length) return { costs, spent, sent };
      costs.push(flying[0]);
      spent += flying[0];
      flying = flying.slice(1);
    }
  }

  function writeTotal(line, run, limit, checksFirst) {
    const over = run.spent - limit,
      requests = `${run.sent} request${run.sent === 1 ? "" : "s"}`,
      stops = ` spent${run.sent ? ` on ${requests}` : ""}. The next could cost ${dollars(WORST / MILLION)}, so it isn’t sent.`,
      stopsLate =
        over > 0
          ? ` spent, ${dollars(over / MILLION)} past the ceiling.`
          : " spent. By luck, that’s exactly the ceiling.";
    line.replaceChildren(element("strong", dollars(run.spent / MILLION)), checksFirst ? stops : stopsLate);
    line.classList.toggle("is-over", over > 0);
  }

  function writeSum(line, checked, limit) {
    const terms = [
      [checked.spent, "spent", ""],
      [0, "in flight", "+ "],
      [WORST, "worst case", "+ "],
      [limit, "", "<= "],
    ];
    line.replaceChildren(
      ...terms.flatMap(([amount, name, sign]) => {
        const span = doc.createElement("span");
        span.append(sign, element("b", amount.toLocaleString("en-US")), name ? ` ${name}` : "?");
        return [span, " "];
      }),
      element("strong", checked.sent ? `No, so it stops after ${checked.sent}.` : "No, so it isn’t sent."),
    );
  }

  function startMeter() {
    const slider = byId("ceiling"),
      value = byId("ceiling-value"),
      sum = byId("sum");
    const totals = ["checked", "counted"].map((name) => byId(`total-${name}`));
    if (!slider || !value || !sum || totals.includes(null)) return;
    const presets = all("#ceiling-presets button"),
      flights = all('input[name="flight"]');

    const draw = () => {
      const limit = Math.round(Number(slider.value) * MILLION);
      const atOnce = Number((flights.find((radio) => radio.checked) || { value: 1 }).value);
      const checked = spend((spent, flying) => spent + flying * WORST + WORST <= limit, atOnce);
      const counted = spend((spent) => spent < limit, atOnce);
      value.textContent = Number(slider.value).toFixed(2);
      [checked, counted].forEach((run, i) => writeTotal(totals[i], run, limit, run === checked));
      writeSum(sum, checked, limit);
      presets.forEach((button) =>
        button.setAttribute("aria-pressed", String(Number(button.dataset.value) === Number(slider.value))),
      );
      tell(
        "fill",
        [checked, counted].map((run) => run.spent / limit),
        {
          ...Object.fromEntries(
            Object.entries({ limit, next: WORST, spent: checked.spent, other: counted.spent }).map(([name, cost]) => [
              name,
              (cost / MILLION).toFixed(2),
            ]),
          ),
          worst: WORST / limit,
          step: TEN_CENTS / limit,
        },
      );
    };

    slider.addEventListener("input", draw);
    flights.forEach((radio) => radio.addEventListener("change", draw));
    presets.forEach((button) =>
      button.addEventListener("click", () => {
        slider.value = button.dataset.value;
        draw();
      }),
    );
    draw();
  }

  // ---- The workers ----

  const WORK = {
    working: "working in its own worktree",
    failed: "tests fail, stays in its worktree",
    waiting: "tests pass, waiting for you",
    merging: "merging",
    merged: "merged",
  };
  const SHIFT = [
    [1300, 1, "failed"],
    [2200, 0, "waiting"],
    [3100, 2, "waiting"],
  ]; // after how long, who, and how it went
  const MERGE_MS = 900;

  function startWorkers() {
    const lines = all("#workers li"),
      gate = byId("swarm-merge"),
      note = byId("swarm-note");
    if (!lines.length || !gate || !note) return;
    let states = ["waiting", "failed", "waiting"],
      timers = [];
    const isAt = (state) => states.filter((s) => s === state).length;
    const isReady = () => isAt("waiting") === 2 || isAt("merged") === 2;
    const show = (next) => {
      states = next;
      lines.forEach((line, i) => {
        line.dataset.state = states[i];
        line.querySelector("span").textContent = WORK[states[i]];
      });
      gate.setAttribute("aria-disabled", String(!isReady())); // `disabled` would drop the keyboard's focus
      tell("workers", states);
    };
    const put = (who, state) => show(states.map((s, i) => (i === who ? state : s)));
    const send = () => {
      timers.forEach(win.clearTimeout);
      gate.textContent = "Review and merge";
      note.textContent = "It unlocks when there’s something to review.";
      show(["working", "working", "working"]);
      timers = SHIFT.map(([after, who, state], i) =>
        win.setTimeout(() => {
          put(who, state);
          if (i === SHIFT.length - 1) note.textContent = "Nothing merges until you press it.";
        }, after),
      );
    };
    const merge = () => {
      show(states.map((state) => (state === "waiting" ? "merging" : state)));
      win.setTimeout(() => {
        show(states.map((state) => (state === "merging" ? "merged" : state)));
        gate.textContent = "Send them again";
        note.textContent =
          "Two merged on your machine. Nothing was pushed, and the second worker’s copy is still there.";
      }, MERGE_MS);
    };
    gate.addEventListener("click", () => {
      if (!isReady()) return;
      if (isAt("merged") === 2) send();
      else merge();
    });
    show(states);

    // With a scene to watch, they set off when the visitor gets here.
    if (!scene || scene.isStill) return;
    const watch = new win.IntersectionObserver(
      ([entry]) => {
        if (!entry.isIntersecting) return;
        watch.disconnect();
        send();
      },
      { threshold: 0.35 },
    );
    watch.observe(byId("workers"));
  }

  // ---- The towers. Every window is one run from RESULTS_2026-12-20.md ----

  /* How each of the 32 tasks went: Recodeing's two runs and then Claude Code's. 17 tasks passed all four, 5 failed
     all four, and these are the other ten. */
  const MIXED = ["PF PP", "FF FP", "FP PF", "FP FP", "PP FP", "FP PF", "PF PP", "PP FP", "FP PP", "PF PP"];
  const TASKS = [...Array(17).fill("PP PP"), ...Array(5).fill("FF FF"), ...MIXED];
  const STEP = 13; // spreads the tasks over the tower
  /* The pairs that were compared: the same run of the same task, by each tool. */
  const PAIRS = TASKS.map((_, i) => TASKS[(i * STEP) % TASKS.length]).flatMap((task) =>
    [0, 1].map((run) => [task[run] === "P", task[run + 3] === "P"]),
  );
  const TOOLS = [0, 1];
  const count = (pairs, tool) => pairs.filter((pair) => pair[tool]).length;
  const draw = () => PAIRS.map(() => PAIRS[Math.floor(Math.random() * PAIRS.length)]);

  /* Where there is no scene, the page draws the windows itself. */
  function showWindows(towers, pairs) {
    if (win.boothWalk) return;
    towers.forEach((tower, tool) =>
      tower.replaceChildren(
        ...pairs.map((pair) => {
          const pane = doc.createElement("i");
          pane.className = pair[tool] ? "is-lit" : "";
          return pane;
        }),
      ),
    );
  }

  function startTowers() {
    const towers = all("[data-tower]"),
      totals = all("[data-total]"),
      marks = all("[data-draw]"),
      again = byId("bench-draw"),
      back = byId("bench-back"),
      note = byId("bench-note");
    if (towers.length !== TOOLS.length || totals.length !== TOOLS.length || !again || !back || !note) return;
    const opening = note.textContent;
    let shown = PAIRS;
    const show = (pairs, isFirst = false) => {
      shown = pairs;
      const isReal = pairs === PAIRS;
      const [ours, theirs] = TOOLS.map((tool) => count(pairs, tool));
      [ours, theirs].forEach((passed, tool) => {
        totals[tool].textContent = `${passed} of ${PAIRS.length}`;
      });
      back.hidden = isReal;
      marks.forEach((mark) => {
        mark.hidden = isReal;
      });
      if (!isFirst)
        note.textContent = isReal
          ? opening
          : `This draw: Recodeing ${ours}, Claude Code ${theirs}. The real count is 45 and 48.`;
      showWindows(towers, pairs);
      const runs = TOOLS.map((tool) => pairs.map((pair) => pair[tool]));
      tell("light", runs, isFirst);
    };
    again.addEventListener("click", () => show(draw()));
    back.addEventListener("click", () => {
      show(PAIRS);
      again.focus({ preventScroll: true });
    });
    win.addEventListener("boothgone", () => showWindows(towers, shown), { once: true });
    show(PAIRS, true);
  }

  [startMeter, startWorkers, startTowers].forEach((part) => part());
})();

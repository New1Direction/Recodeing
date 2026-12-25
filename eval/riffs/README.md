# Riff evaluation

Compares Recodeing without its built-in riffs against Recodeing with them, on the same 60 tasks.
The results are in [`RESULTS_RIFFS_2026-12-24.md`](../../RESULTS_RIFFS_2026-12-24.md).

| Tasks | Count | What they ask for |
| --- | --- | --- |
| research | 10 | An answer from several documents that disagree, are out of date or need sums |
| design | 10 | A page or form from a brief |
| visualize | 14 | A chart, a diagram or an interactive figure from data or code |
| cinematic | 13 | A scroll-driven product page |
| autoresearch | 9 | A better score on a measured problem, one of them without a real winner |
| control | 4 | Ordinary coding, where riffs should change nothing |

Two tasks in each of the first five groups are **new tasks** (`suite/fresh.py`, names that start
with `fresh_`). The other tasks were run once while the riffs were still being written, and what
went wrong there was mended. A gain on them may be fitted to them. The new tasks were written
after the riffs were frozen for the second round. After that round `/cinematic` and `/visualize`
were reworked and frozen again, and nine more tasks were written for them (`suite/held_out.py`,
names that start with `held_`). For these two riffs only the nine count as unseen. The report shows
the new tasks of a run as a group of their own.

No prompt names a riff. A test checks that. Two riffs run only when their name is typed, so with riffs
on `run.py` puts `/research` or `/autoresearch` before the prompts of those two groups. In the published
rounds it did not: the model could still load them by itself then.

## Run it

You need Python 3.11 or later with Pillow and NumPy, Node with Playwright and Chromium, a built
`recode`, a signed-in `claude` command, and axe-core for the accessibility checks:

```bash
npm install --prefix /tmp/axe axe-core@4.14.1
```

```bash
export AXE_PATH=/tmp/axe/node_modules/axe-core/axe.min.js
```

The baseline is the same program with `--builtin-riffs off`:

```bash
cargo build -p recode && python3 eval/riffs/run.py --program target/debug/recode --model claude-opus-5-6 --out /tmp/riff-eval
```

```bash
python3 eval/riffs/grade.py /tmp/riff-eval && python3 eval/riffs/judge.py /tmp/riff-eval && python3 eval/riffs/report.py /tmp/riff-eval
```

One full pass took about an hour here. It uses your plan or your key. `--tasks` takes task
names or whole groups, `--repeats` more passes. A run that was stopped goes on where it was.

These need no model and cost nothing:

```bash
cd eval/riffs && python3 -m unittest test_suite test_report
```

```bash
git worktree add /tmp/recode-before 86a2ae3 && cargo build --manifest-path /tmp/recode-before/Cargo.toml -p recode
```

```bash
python3 eval/riffs/same_when_off.py --baseline /tmp/recode-before/target/debug/recode --candidate target/debug/recode
```

The first tests the graders with good answers and planted mistakes. The last compares, byte for
byte, what the commit before riffs sends with what this one sends with riffs off.

## How it measures

- **The baseline is not the older program**, although its requests are the same. The older one
  hangs in `verify_ui` with the Chromium used here, a bug fixed on the way, and it would have lost
  for that reason. The first run was stopped when this showed, before any grade was read.
- **Runs do not see each other.** As root on Linux each run has its own `/tmp`, its own list of
  processes, and no sight of this repository or of other runs. A second run was stopped, again
  before any grade was read, because `/tmp` was shared and the machine was overloaded. Runs still
  share the network, so two that serve a page on the same port could meet.
- **Both arms** get the same words, files, model, effort, permission mode and time limit, and an
  empty home folder. The two runs of a pair start together, so load touches both.
- **Correct** means every `must` check of a task holds: hidden tests, facts from the sources, bar
  lengths in proportion to the data, a held-out score, text that is still there without scripts.
- **Quality checks** are the `good` checks: contrast and other accessibility findings, type size,
  line length, focus styles, a better held-out score, limits that are said. The share that holds
  is the task's score.
- **Design** is also judged by a model that sees only pictures of both pages and the brief, not
  which arm made them. Each pair is judged twice with the order swapped, and a win counts only if
  both rounds agree.
- **Time** is wall time from start to exit. **Tokens** are what the program reports, helpers
  included. **Cost** is those tokens at list prices, with cache writes at the five-minute rate. It
  is not a bill: the runs went through a plan.
- **The graders were corrected once**, after the first round and before the second: five checks
  were wrong, for both arms. Moving layers on a canvas were not seen, a quotation could be read
  from the wrong pair of marks, a note that names the total counted as a bar for it, a page that
  did not open was left out of the quality average, and a phone number with other spaces counted
  as invented. Work already done was graded again, so both rounds are held to the same rules.
- **Graders** share no code with the riff tools. They open the files themselves, and read a drawing
  by its shapes, whichever program drew it.
- **Intervals** are 95% bootstrap intervals of the paired difference over tasks. Repeats of a task
  are averaged first.

## Files

| File | Does |
| --- | --- |
| `suite/` | The tasks: prompt, files, grader |
| `run.py` | Runs both arms, writes `trials.jsonl` |
| `grade.py`, `checks.py`, `probe.cjs` | Grade the work folders, write `grades.jsonl` and pictures |
| `judge.py` | The blind comparison, writes `judgments.jsonl` |
| `report.py` | Numbers and tables, writes `report.json` |
| `references.py`, `test_suite.py`, `test_report.py` | Good answers and planted mistakes that test the graders |
| `same_when_off.py` | Compares requests with riffs off |

## Limits

The same author wrote the riffs, the tasks and the graders. The tasks were committed before the
first scored run, but they were written by someone who knew what the riffs are good at. The
sources and data are invented. The checks measure what can be measured; a page can pass them all
and still be dull. The judge is a model of the same family as the one that did the work.

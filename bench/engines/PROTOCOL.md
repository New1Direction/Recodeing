# Comparing the two engines

This page says what is compared, what would count as an answer, and how it is worked out. It was written
before any timing run. The code holds the same rules (`endpoints.py`, `quiet.py`, `stats.py`), and
`test_engines.py` fails when the table of endpoints here and the one in the code differ.

While the harness was built, each probe ran with one to five repetitions to see that it works. Those figures
were seen by the author before this page was finished. They are not results, but the choice of endpoints was
not made blind.

## How to run it

```sh
make -C solo && cargo build --release -p recode --locked
bench/engines/run.sh --quick                   # does every probe work here, about two minutes; never a result
bench/engines/run.sh --full                    # a run that can support a claim; one to two hours, estimated
bench/engines/run.sh --full --only turn,edit   # some probes
bench/engines/run.sh --agree A.json B.json C.json
python3 -I -B bench/engines/test_stats.py && python3 -I -B bench/engines/test_engines.py
```

`--recode` and `--solo` name other programs, `--seed` repeats the order of an earlier run, `--out` names
another folder. Results go to `bench/engines/results/<date>-<model>.json` with a Markdown page beside it. The
date is in UTC. An earlier result is never written over.

Nothing reaches the network. The model is a script on 127.0.0.1, the key is made up, and every process gets a
home and a project that are thrown away.

## Question and hypotheses

The question is whether `recode-solo` can take the place of `recode` as the engine without losing speed,
memory or work.

- **H1.** Solo is not worse than `recode` in any primary endpoint, by the margin below.
- **H2.** Neither engine loses a conversation, runs a command twice or forgets one that ran, when it is killed.
- **H3, a description.** The difference in edits and in short turns is partly the price of syncing to disk. If
  so, it gets smaller in the `-plain` and `-nowait` arms.
- **H4, a description.** Throughput falls during ten minutes of load. Which engine falls more is open.

H1 can fail. Solo starts git for every turn, so `turn.cpu_ms` is where it is most likely to.

## Primary endpoints and margin

The margin is a ratio of **1.10** for all of them: solo may take at most a tenth more. A person does not
notice a tenth in any of these, and the engine's own time is small beside the model's. Lower is better in
every line.

| Endpoint | Arms compared |
| --- | --- |
| `turn.ms` | `solo` / `recode` |
| `turn.cpu_ms` | `solo` / `recode` |
| `turn.footprint_peak_mib` | `solo` / `recode` |
| `stream.cpu_us_per_piece` | `solo` / `recode` |
| `tools.read_file@3000` | `solo` / `recode` |
| `tools.search_code@3000` | `solo` / `recode` |
| `commands.ms_per_command` | `solo` / `recode` |
| `edit.ms_per_patch` | `solo-plain` / `recode-plain` |
| `going_back.changing_turn_ms@3000` | `solo` / `recode` |
| `growth.footprint_mib@1000` | `solo` / `recode` |
| `long_context.ms_per_step@4MB` | `solo` / `recode` |
| `long_context.open_again_ms` | `solo` / `recode` |

Of `recovery`, three counts take part as well: conversations not opened again, commands that ran twice, and
commands that ran and are not in the conversation. For solo each has to be 0. With 60 kills and no failure,
the true rate can still be as high as 4.9 %, and the report gives that bound.

Everything else is a description. It gets an interval and takes no part in the answer.

## Analysis

1. **One figure per run.** Many calls inside one run are first made one median. They are not independent, so
   counting them singly would make the intervals too narrow.
2. **Order.** In each repetition every arm runs once, in an order drawn from the recorded seed. Repetitions
   come in mirrored twos, so that a steady drift cancels out.
3. **Pairs.** Arms are compared inside a repetition. If one side failed, the pair is dropped and the failure
   is listed. Unknown is `null`, never 0.
4. **Ratio.** The median of the paired log ratios, with a 95 % percentile bootstrap of 10,000 draws. With fewer
   than 6 pairs there is no interval and the verdict is "not tested". A p95 needs 20 samples.
5. **Verdict.** The whole interval under 1: "better". Under 1.10: "not worse". Over 1.10: "worse". Anything
   else: "unclear".
6. **Answer.** "Yes" only if every primary endpoint is "better" or "not worse" and the three counts are 0. As
   all have to hold at once, no correction for many tests is needed. Descriptions have none either: among
   many of them some will look better or worse by chance.
7. No outlier is removed, and no repetition is added after looking.

## When a run counts

A run is **quiet** if every look at the machine passed, before, between and after the probes: CPU at least
90 % idle before the start and 85 % between probes, at most 64 MiB of swap in use, memory pressure normal,
no thermal pressure, mains power, no Low Power Mode, and nobody holding `/tmp/build.lock`. Otherwise it is
**exploratory** and gives no answer. `--quick` is always exploratory.

A result is fit to publish when three quiet `--full` runs of the same programs on the same machine have medians
within 2 % of each other. `--agree` checks that. All runs are reported, not the best three.

## What is not even

The full list with its evidence is in `facts.py`, and each result repeats what touches a probe. In short:

- **Syncing.** `recode` syncs far more often than solo, and its edits use `F_FULLFSYNC`. This favours solo.
  Arms without that difference stand beside the plain ones. A power cut is not tested.
- **More work in `recode`.** 32 tools in each request against 11, a full-text index, a tape, a memory file, a
  report of changed files after each command, and a search for credentials in the model's reply. This favours
  solo. Two of these have an arm: request size (`solo-padded`) and changed files (`recode-quiet`).
- **Undo.** Above 1,500 files `recode` saves less than solo and cannot bring everything back. This favours
  `recode` in time. The files that came back are counted.
- **Git.** Most of solo's short turn is git. The git that was found is recorded.
- **Swarms.** Solo's swarm does not sync its members' journals. It is shown and not compared.

## What the crowd names mean

An *active* agent works. The model answers nobody before all of them have asked, so that a crowd of 32 is
32 at once; if they are not, the sample fails. An *idle* one has had a turn and waits, and a *simulated* one is only a connection
without an engine, which shows the most that this harness can serve. "One process each" and "one process"
are never mixed in a ratio without saying so. A guard ends a crowd when memory pressure leaves normal, under
3,000 MiB are available, or 64 MiB are swapped out. A size that would not fit is not started, and is
listed with its reason.

## Limits

- **The machine.** The project aims at a MacBook Air without a fan. On any other model the report says so, and
  `sustained` then says nothing about the Air.
- **Not real use.** The script answers at once. With a real model most of these differences vanish in the wait.
- **Long context.** The scripted model reports 100 tokens for every request, so neither engine shortens the
  conversation while it grows. With a real model both would do so long before 4 MB. The conversation that is
  opened again has 2 MB, as solo rightly shortens a larger one.
- **Shared pages.** RSS counts pages that processes share once for each of them. For crowds, read the footprint.
- **Quality.** Nothing here says which engine solves more tasks.
- **Cold start.** Only the program's own file is dropped from the cache. System libraries and the disk's cache
  stay warm.
- **Energy** is what macOS charges to the engine's own process. It leaves out child processes, the disk and the
  scripted model. Below 20 ms of CPU it is far too low, so it is then given as unknown.
- **The scripted model shares the CPU.** Its share is recorded, and a crowd it may have held up is named.
- **Bursts.** With JSON events `recode` can end a turn with an error when very many pieces come at once. Events
  are therefore timed one by one, and the burst is counted apart.
- **Sustained load** is one run of each engine. It has no interval.
- **One project shape.** Small Rust files made by `bench/loop-latency/loop.py`. Large files, deep folders and
  binary files are not covered.
- **macOS on Apple silicon only.** On Linux use `solo/bench/bench.py`.

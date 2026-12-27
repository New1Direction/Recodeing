# Comparing the two engines on real tasks

Recodeing has two agent engines: `recode` (Rust, `crates/`) and `recode-solo` (C++, `solo/`). The
[speed comparison](../engines/PROTOCOL.md) uses a scripted model. This one asks what a real model gets done
with each of them.

This page was written before any paid run. No real model has been called with this harness yet. The rules are
in the code as well (`engines.py`, `compare_engines.py`), and `test_protocol.py` fails when the two differ.
**Changing a rule after a paid run has started makes it another comparison, with a new task draw.**

## Question

Does `recode-solo` solve fewer real coding tasks than `recode`, with the same model and the same limits?

`recode` is the baseline, because it is the default engine. Solo does not have to be better to be worth having.
It has to be not clearly worse.

## Run it

You need Harbor 0.28.0 (`uv tool install 'harbor==0.28.0'`), Docker on an x86-64 Linux machine, Python 3.12
or newer, and a Linux build of both programs from one commit:

```sh
# recode: a static build, made as the release makes it (.github/workflows/release.yml)
docker run --rm -v "$PWD:/work" -w /work rust:1-alpine sh -euxc 'apk add --no-cache g++ linux-headers
  RUSTFLAGS="-C target-feature=+crt-static -C linker=gcc" \
    cargo build --release --locked --bin recode --target x86_64-unknown-linux-musl'
# recode-solo: with zig, so that it runs with an older glibc than the one on this machine
make -C solo CROSS=1 LTO= LINK_EXTRA=-s BUILD=build/linux-x86_64 \
  CXX="zig c++ -target x86_64-linux-gnu.2.31" CC="zig cc -target x86_64-linux-gnu.2.31"
```

The second command was run while this page was written, on a Mac: the program needs glibc 2.30 or newer. The first
one was not.

Then, from this folder:

```sh
BINS="--recode ../../target/x86_64-unknown-linux-musl/release/recode --solo ../../solo/build/linux-x86_64/recode-solo"
python3 engines.py smoke $BINS                                  # free: a scripted model, 1 small task
python3 engines.py probe $BINS --model anthropic/<model>        # 1 real task for each engine
python3 engines.py full  $BINS --model anthropic/<model>        # the comparison
python3 compare_engines.py runs/<name>                          # the report again
```

Paid modes read `ANTHROPIC_API_KEY` or `OPENAI_API_KEY`, say the most they can spend, and wait for `yes`.
`--pairs-at-once 4` runs four tasks side by side. An interrupted run goes on with the same command and
`--run <name>`: **a finished trial is never run again.** A run that was started with other settings, programs
or tasks is refused.

## Tasks

220 distinct tasks, one try for each engine. More tasks tell more than more tries of the same ones.

| Harbor dataset | Tasks in it | Taken | Time limit for the agent |
|---|---:|---:|---|
| `terminal-bench/terminal-bench-2-1` | 89 | 89 | 10 minutes to 200 minutes, mostly 15 |
| `swe-bench/swe-bench-verified` | 500 | 131 | 50 minutes |

- `engines-tasks.json` keeps the list. Every task and dataset is pinned by its digest. The names and counts were
  read from Harbor's registry on 2026-12-26. `draw_tasks.py --check` asks the registry again.
- The 131 are drawn, not chosen. Each task gets the SHA-256 of `20261226:<name>`, and the lowest ones are taken.
- 220 are planned so that 200 are left when some drop out.
- The probe's task is the first one that was not drawn, so the probe looks at nothing that counts.
- All of these tasks let the agent use the network. By their Dockerfiles, Terminal-Bench's images are Debian 11 or
  newer, or Ubuntu 24.04. SWE-bench's are x86-64 only, and what they are built on was not looked at. A container in
  which solo cannot start gives an error and not a failed task.

## Pairs and order

- Every task is a pair: both engines try it, from the same image.
- Both start at the same time, in one Harbor job. A slow hour or a rate limit at the provider hits both.
- The order of the tasks comes from the seed, mixed over the two datasets. Which engine is started first is
  drawn too, and each is first in half of the tasks.
- `plan.json` holds the seed, the order, the tasks, the settings, the SHA-256 of both programs and the commit.
  It is written before the first task.
- Nobody looks before the end. While the run goes on, the runner says what was graded and what it cost, not who
  solved it. The report of an unfinished run has no success counts.

## Settings

The same for both, for every task:

| Setting | Value | `recode` | `recode-solo` |
|---|---|---|---|
| Model | the one you name | `--provider --model` | `--provider --model` |
| Effort | `high` | `--effort` | `--effort` |
| Spend ceiling of a trial | $5.00 | `limits.max_cost_micro_usd` | `--max-usd` |
| Most output of one request | 32000 tokens | `--output-per-request` | `--set max_output` |
| Most model requests | 200 | `--max-requests` | `--max-requests`, `--set max_rounds` |
| Engine's own sandbox | off | `--booth off` | `--booth off` |
| Questions before an action | none | `--gate free` | `--gate free` |
| Network for commands | on | comes with `--booth off` | `--network` |
| Variables passed on to commands | the lists of both engines | `booth.env_allow` | `solo.json`, `env` |
| A request whose outcome is unknown | never sent again | always so | `--set resend_unknown=0` |
| The conversation is saved | yes | the default | always so |
| Packages put into the container | the same | | |

The container is the sandbox. Harbor's time limit for a task is the task's own, for both.

### What cannot be made equal

These are part of what is compared. A difference in the result can come from any of them.

1. **What the model is told.** The system prompts differ, and so do the tools: about 30 in `recode` and 11 in
   solo. `recode`'s first request is several times longer.
2. **What there is to use.** Solo has no web tools, MCP, riffs or helper agents.
3. **Sending again.** After an HTTP error `recode` tries 2 more times and solo 5. Solo's tries count against its
   200 requests.
4. **When the ceiling stops a trial.** Both refuse a request that could pass it. `recode` takes every byte of the
   prompt for a token, and solo goes by the tokens it has seen, so `recode` stops earlier in a long conversation.
5. **What a step is.** When a background command ends, solo starts another turn by itself.
6. **Long conversations.** Each engine shortens them in its own way and at its own moment.
7. **Refusals.** Some actions are refused in every mode, and the lists differ. Solo never runs `git push`.
8. **Command output.** Each engine cuts long output in its own way. `recode` also says which files a command changed.
9. **Work beside the model.** Snapshots for undo and syncing to disk differ. The speed comparison measures that.
10. **What the log says.** `recode` does not say when it sent a request again, so that number is unknown for it.

## What a trial can be

| Kind | Stops | In the comparison |
|---|---|---|
| The model ended | finished, refused, cancelled | graded by the task's own check |
| A limit, the same for both | steps, spend, output, context, Harbor's time limit | graded |
| The engine failed | a crash, an internal error, a request the provider calls invalid | graded, and listed apart |
| Neither | provider, network, account, key, settings, an unknown outcome, a container or a check that broke, an engine that cannot start | **no result** |

A trial without a result is never a failed task. It is tried once more. If that gives no result either, the pair is
dropped and listed. The other engine's finished trial is not run again.

## Primary endpoint

The share of tasks solved by solo minus the share solved by `recode`, over the tasks with a result for both. A
task is solved when its own check gives the full reward. The 95 % interval is the score interval for paired
proportions (Tango 1998).

| The interval | Verdict |
|---|---|
| wholly above 0 | better |
| wholly above -10 points | not worse. If it is wholly below 0 too, the report says "but lower" |
| wholly below -10 points | worse |
| anything else | unclear |

### Why 10 points

Because 200 tasks cannot support less. Only tasks that exactly one engine solves tell the two apart, and nobody
knows yet how many that will be. With 200 tasks and no true difference, "not worse" comes out this often:

| Tasks that only one engine solves | 15 % | 20 % | 25 % | 30 % | 40 % |
|---|---:|---:|---:|---:|---:|
| Power | 95 % | 89 % | 81 % | 73 % | 61 % |

At 25 %, by the true difference:

| Solo is truly | 2 points better | 2 worse | 5 worse | 10 worse |
|---|---:|---:|---:|---:|
| "Not worse" comes out | 92 % | 62 % | 30 % | 3 % |

**What this can show:** that solo is not more than 10 points worse, or that one of them is ahead by a lot. A true
gain of 10 points is found 82 % of the time.

**What it cannot show:** that the engines are equal, or any difference of a few points. "Not worse" can be true of an
engine that is 5 points worse. A margin of 5 points would need about 785 tasks. "Unclear" is a likely answer, and it
means unclear.

## Secondary endpoints

Described with an interval, never judged. With this many, one can differ by chance alone.

- List cost and wall time for each solved task. Failed tries are paid for too, so they are in the sum.
- For each trial, the median, the 95th percentile, the total, and the mean difference with a 95 % interval: cost,
  wall time, tokens, requests, requests sent again, tool calls, failed calls, repeated calls, edits, failed edits,
  refused calls.
- Why each engine stopped, and which stops were not the model's.

The intervals are bootstraps over whole pairs, with the seed of the plan. A figure for each solved task needs 10
solved tasks for an interval.

**Cost** is worked out here from the token counts, the same way for both, with the price table that both engines are
built with. `recode` counts tokens but writes no cost into its JSON output. **An unknown cost is never zero.** Its pair is
left out of the cost figures, and the report gives a second ratio with the part that is known. When more than 5 % are
unknown, there is no verdict on cost.

## When there is no verdict

- The run is a smoke run or a probe, or it is not finished.
- Fewer than 200 tasks have a result for both engines, or more than 10 % of the pairs were dropped.
- Errors hit one engine more: the split is one that chance gives less than 5 % of the time.
- The spend ceiling stopped more than 5 % of the trials of an engine. Then point 4 above would decide.
- A trial ran with other settings or another program than planned, the engines got different versions of a task, or the
  provider served them different models.

The report also says what the interval would be if every dropped pair had gone against solo.

## What it costs

```
expected = 2 engines x 220 tasks x cost of a trial
```

A probe measures the cost of one trial, and prints the estimate it gives. Before that there is only a guess: 30
requests, a first prompt of 7,000 tokens that grows by 1,800 each time, 500 tokens of output for each, and everything
sent before read from the cache.

| Model | A trial | A whole run |
|---|---:|---:|
| `anthropic/claude-sonnet-5-6` | $0.39 | about $172 |
| `anthropic/claude-opus-5-6` | $0.78 | about $344 |

**This is a guess and not a measurement.** Real trials can well take two or three times as much, or less.

What the runner enforces, at list prices:

- **$5.00 for a trial**, kept by the engine: it refuses a request that could pass it.
- **$400 for the whole run** (`--max-run-usd`), kept by the runner: a task starts only when both of its trials fit at
  their full ceiling, with those that are running counted at theirs.
- A trial with an unknown cost counts at its full ceiling. That is every trial the time limit cuts off, because its last
  request is not accounted for. So the $400 can be used up before it is spent. The run then stops, and goes on with a
  higher `--max-run-usd`.
- Three tasks in a row without a result stop the run.

## Limits

- One model, one effort, one day. Another model can give another answer.
- Two datasets of tasks that are public. The model can have seen them. Both engines profit from that alike, but the
  share of solved tasks is not what the model does with your code. 46 % of SWE-bench Verified is Django.
- One try for each task. The luck of a try is inside the interval, and a single task proves nothing.
- Both engines run without their sandbox, unlike everyday use.
- The two trials of a task share the machine, so wall times are longer than alone, for both.
- A list price is not a bill. A request that broke off can be billed without anybody here knowing its tokens.
- The provider's key is in each container's environment. A command of the model can print it into the logs under `runs/`,
  which git ignores. Use a key made for this run, with a spend limit at the provider, and revoke it afterwards.
- That the programs were built from the commit in `plan.json` is for you to see to. The runner knows only their SHA-256.
- The images take a lot of disk, and nobody has measured how much. If every trial used all of its time, one task at a
  time would take 151 hours.

## Tests

```sh
python3 -m unittest test_tally test_paired test_draw_tasks test_engines test_compare_engines test_protocol
python -m unittest test_engine_agents test_engines_local     # with Harbor installed
```

None of them needs Docker, a key or a model. `test_engines_local.py` runs both real programs through Harbor and their
adapters with a scripted model. It needs `recode` on your PATH and `solo/build/recode-solo`. The container is a
stand-in there, so installing packages, libcurl and glibc in a real image is only covered by `engines.py smoke`.

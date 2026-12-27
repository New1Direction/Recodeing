# Terminal-Bench: default against unplugged

Does [unplugged mode](../../docs/UNPLUGGED.md) solve more tasks, or the same tasks for less, than
Recodeing's default? This folder runs both on [Terminal-Bench](https://www.tbench.ai) through
[Harbor](https://github.com/harbor-framework/harbor), with the same model, tasks, samples and
limits. The only difference between the arms is `--unplugged`.

Each trial installs the released `recode` Linux binary into the task's container (checked against
the release's SHA-256) and runs one headless turn:

```sh
recode --no-save --stream-json -x "<task>" --booth off --gate free \
  --provider anthropic --model <model> [--unplugged]
```

The container is the sandbox, so both arms turn Recodeing's own booth and gate off. Terminal-Bench
grades each trial in its own verifier, which the agent can't write to.

**`recode` against `recode-solo`** is another comparison, on 220 tasks with rules of its own:
[ENGINES.md](ENGINES.md). See [below](#the-two-engines-recode-against-recode-solo).

## Decision rule

Fixed before any paid run, and applied by `compare.py`:

- **Pilot:** the 10 tasks of `terminal-bench-sample@2.0`, 2 samples each: 20 trials an arm.
- **Solved:** unplugged is ahead or behind when the gap is 4 solved trials or more. Near a 50%
  solve rate the standard error of the gap is about 3 trials, so a smaller gap is no clear
  difference at this size. The pilot can only show a large effect.
- **Cost:** unplugged is cheaper or dearer when its total is at least 25% below or above the
  default's. An unknown cost is reported as unknown, never as zero. When a trial is cut off before
  its result (a timeout), the last meter's total is what it spent at least; a partly known arm
  total is used only as that lower bound, so it can show the other arm is cheaper but never
  itself.
- **Then:** ahead means confirm on the full Terminal-Bench 2.0 (89 tasks) before changing any
  default. Behind means read the failed unplugged trials for the check it was missing. No clear
  difference but cheaper means a full run to see whether the saving holds. Otherwise unplugged
  stays opt-in.
- **Errors:** a trial is an error, not a failed task, when Harbor has no valid reward for it, or
  when `recode` stopped for a reason that is not the model's: its settings, key or model name, a
  model with no price, or the provider or connection failing (`outcomes.py` lists the codes). The
  adapter raises Harbor's own exception for each, so Harbor marks the reward invalid too. Running
  out of requests or of the spend ceiling, a full context, and a request the provider rejects as
  invalid are the model's outcome and are graded. More than 2 errors in either arm means fixing
  those first, with no verdict.
- The arms must have run the same tasks the same number of times, or there is no verdict.

## Run it

You need Docker and Harbor 0.28.0 (`uv tool install 'harbor==0.28.0'`). Each task image is
hundreds of MB to a few GB.

```sh
MODE=smoke ./run.sh                                   # free: scripted model, 1 task per arm
MODE=probe MODEL=anthropic/<model> ./run.sh           # 1 real trial per arm: what a trial costs
MODE=pilot MODEL=anthropic/<model> ./run.sh           # the pilot above
```

The smoke run calls no model and needs no key; its trials fail the task, which is expected. It
checks the install, the run and the result files. The paid modes read `ANTHROPIC_API_KEY` (or
`OPENAI_API_KEY` for `openai/...`), set a spend ceiling on every trial (`MAX_COST_USD_PER_TRIAL`,
default $3), print roughly the most the run can spend, and wait for `yes`. The ceiling is checked
before each request against what earlier ones cost, so a trial can pass it by about one request.
Run the probe before the pilot so the pilot's real cost is known in advance.

Results land in `jobs/` (ignored by git). `compare.py JOB_DEFAULT JOB_UNPLUGGED` prints solved
trials, errors, cost and time per arm, solved counts per task, and the verdict.

Other settings: `CONCURRENCY` (default 2), `SAMPLES` (pilot, default 2), `PROBE_TASK` (default
`regex-log`), `RECODE_VERSION` (default 1.5.5), `DATASET` (with `PILOT_TASKS`), `HARBOR`,
`JOBS_DIR`.

## The two engines: `recode` against `recode-solo`

`engines.py` runs both engines on the same real tasks with the same model. The protocol, the settings, what cannot be
made equal and what 200 tasks can show are in [ENGINES.md](ENGINES.md), written before any paid run.

```sh
python3 engines.py smoke --recode <linux build> --solo <linux build>                             # free
python3 engines.py probe --recode <linux build> --solo <linux build> --model anthropic/<model>   # 1 task each
python3 engines.py full  --recode <linux build> --solo <linux build> --model anthropic/<model>   # 220 tasks each
```

Paid modes say the most they can spend and wait for `yes`. The same command with `--run <name>` goes on with an
interrupted run, and never runs a finished trial again. Results land in `runs/` (ignored by git).

**Limits:** nobody has made a paid run yet, so there is no result. 200 tasks can show that solo is not more than 10
points worse. They cannot show that the engines are equal. The `binary` option (`--ak binary=PATH`) also works for the
comparison above, but `run.sh` does not use it.

## Tests

```sh
python3 -m unittest test_compare                      # plain Python
python -m unittest test_recodeing_agent               # needs Harbor installed; no Docker, no model
```

The adapter tests include two full runs through the `recode` on your PATH with a scripted model,
one per arm, and check that every error code in `outcomes.py` leaves the trial without a valid
reward under Harbor's own policy table.

## Limits

- The arms run one after the other, so provider load can differ between them.
- The provider key is in each task container's environment, as it is for Harbor's other agents. A
  command the model runs, such as `env`, could print it into that trial's logs under `jobs/`,
  which git ignores. Use a key made for this run and revoke it afterwards.
- Both arms run with the booth off, unlike everyday use, where it is on.
- Only Anthropic and OpenAI models are wired up.
- No Freehand arm yet.

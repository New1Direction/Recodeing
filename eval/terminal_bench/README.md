# Terminal-Bench adapter

This folder lets [harbor](https://github.com/harbor-framework/harbor) run Recodeing on
[Terminal-Bench 4.1](https://www.tbench.ai/news/terminal-bench-4-1) (66 tasks). For each trial it
installs the released `recode` 0.9.0 Linux binary in the task container, checks it against a
SHA-256 pinned in `recode_command.py`, and runs the task's instruction once:

```
recode --provider anthropic --model claude-sonnet-5-5 --no-save --stream-input --stream-json \
  --gate free --booth off --max-requests 1000
```

The instruction arrives on stdin as one `recode-line@v1` message. `--gate free --booth off` is
there because no one can answer a question inside the container: without a chosen mode, 0.9.0
refuses every change and command in a run that cannot ask. The container is the sandbox, as it is
for the other agents harbor runs there. The JSON stream is saved as `agent/recode.jsonl` in each
trial folder, and its token counts and cost go into the trial result. A count recode did not report
stays empty; it is never written as 0.

| File | What it is |
| --- | --- |
| `recode_agent.py` | The harbor agent (`RecodeAgent`). Needs harbor installed. |
| `recode_command.py` | The install script, the command line and the log reader. Plain Python. |
| `test_recode_command.py` | Tests for `recode_command.py`. No harbor, Docker, network or model. |

## Before you run anything: set a spend limit

A full run sends hundreds of long conversations to a paid API. Put a hard limit on the key first,
at the provider, because recode's own ceiling is checked per trial, from list prices, between
requests.

**Anthropic.** In the Claude Console, create a workspace for this run on the
[Workspaces](https://platform.claude.com/settings/workspaces) page, then create an API key inside
it. Open
[Spend limits](https://platform.claude.com/spending/spend-limits), choose the workspace under
**Workspace limits**, and click **Set limit** next to **Monthly spend limit**. Requests with that
key stop when the workspace reaches the limit. The limit is monthly, and the organization's own
limit still applies. Source:
[Workspaces, "Setting workspace limits"](https://platform.claude.com/docs/en/manage-claude/workspaces),
read 2026-12-05.

**OpenAI.** In the project's settings, open **Limits**, choose **Edit spend limit**, enter a
**Monthly spend limit** and turn on **Enforce a hard limit**. A single key can have its own limit
on the API keys page (**Set hard limit**). Requests then fail with `429`
`project_spend_limit_exceeded` or `api_key_spend_limit_exceeded`. OpenAI says enforcement is not
instant, so spend can go slightly past the limit. Source:
[Spend limits](https://developers.openai.com/api/docs/guides/spend-limits), read 2026-12-05.

**Modal.** Set the spend limit on the Usage & Billing page; when it is reached, Modal stops
workloads that would add charges. Source: [Budgets](https://modal.com/docs/guide/budgets), read
2026-12-05.

Then also pass `--ak max_cost_usd=N`: recode stops a trial before the first request that starts
once that trial has cost N dollars (`spend_limit`). Do not use it with a model missing from
recode 0.9.0's price table, such as `gpt-6.2-astra`: its cost is unknown, so the ceiling stops
every trial after its first request (`spend_unknown`). Rely on the provider limit there.

## Install harbor

Harbor 0.28.0 needs Python 3.12 or newer. The adapter was written against that version.

```
uv tool install 'harbor[modal]==0.28.0'
modal token new          # only for -e modal; opens a browser to sign in
```

Run every command below from the repository root (`PYTHONPATH=.` is how harbor finds the
adapter), with the key exported in the shell rather than passed with `--ae`, so it is not written
into the job's saved config:

```
export ANTHROPIC_API_KEY=...   # the key from the capped workspace
```

## Pilot: 5 tasks, 1 trial each

Five small tasks with plain Python images, none needing a GPU. They are easier than the average
task, so the pilot checks that the adapter works and what a trial costs; its score says little.

```
PYTHONPATH=. harbor run -d terminal-bench/terminal-bench@4.1.0 -e modal \
  -a eval.terminal_bench.recode_agent:RecodeAgent -m anthropic/claude-sonnet-5-5 \
  -k 1 -n 5 --ak max_cost_usd=25 \
  -i terminal-bench/photonic-waveguide-routing -i terminal-bench/music-harmony \
  -i terminal-bench/foodstuff-beta-activity -i terminal-bench/interleaved-vigenere \
  -i terminal-bench/cargo-flight-dispatch
```

`-i` matches the full task name, including the `terminal-bench/` part.

To run it on this machine instead, use `-e docker` (needs Docker running). Each task builds two
images, one for the agent and one for the separate verifier; the five tasks use three base images
(`python:3.11-slim`, `python:3.12-slim`, `python:3.13-slim-bookworm`). Allow about 5 GB of free
disk for the images and build cache.

Check the result before going further: each trial folder should have a non-empty
`agent/recode.jsonl` ending in a `result` line, and the job's results should show input and
output tokens.

## Full run: 66 tasks, 5 trials each

```
PYTHONPATH=. harbor run -d terminal-bench/terminal-bench@4.1.0 -e modal \
  -a eval.terminal_bench.recode_agent:RecodeAgent -m anthropic/claude-sonnet-5-5 \
  -k 5 -n 16 --ak max_cost_usd=40
```

For the second model, change `-m` to `anthropic/claude-opus-5-5`. Lower `-n` if trials end with
rate-limit errors.

Use a cloud sandbox for this. The 66 tasks build their own images (none are prebuilt), from bases
that include CUDA, vLLM, Playwright and JDK images; that is likely 100 to 200 GB of images, which is
an estimate, not a measurement. Three tasks need an H100 GPU (`fp8-rmsnorm-gemm`,
`jax-speedrun-gpu`, `math-eval-grader`), and `jax-speedrun-gpu` asks for 1 TB of storage. Modal
provides both; a laptop does not. Every task allows the agent 8 hours.

## Tests

```
python3 -I -B -m unittest discover -s eval -p 'test_*.py'
```

They run the install script and the run command with `sh` against fake `curl`, `uname`,
`sha256sum` and `recode` programs, and read the stream files in
`crates/recode-line/tests/golden/`, which recode's own encoder writes.

## Limits

- **Not run end to end.** The adapter has not run in a real task container or against a real
  model. What was checked: the tests above; `RecodeAgent` driven through harbor 0.28.0's
  `install`, `run` and `populate_context_post_run` with a fake environment; and the pinned
  checksums against the real v0.9.0 release archives. The pilot is the first real run.
- **Not a leaderboard entry.** Terminal-Bench is not accepting outside submissions at the moment
  (see [SUBMIT.md](https://github.com/harbor-framework/terminal-bench/blob/main/leaderboard/SUBMIT.md) and
  [issue #1507](https://github.com/harbor-framework/terminal-bench/issues/1507)). A submission
  would also need an ATIF `trajectory.json` per trial, which this adapter does not write.
- **Two tasks turn the network off** (`batched-eval-parity`, `lake-temp-glm`). The adapter
  downloads recode from GitHub during setup and reaches the model over the network. Harbor adds a
  model host to the allowlist only for agents that declare one, and this adapter does not. Expect
  those trials to fail unless you pass `--allow-agent-host api.anthropic.com`, and even then the
  download during setup is untested.
- **The built-in floor still applies.** `--gate free` does not ask, but the floor still blocks some
  actions. A task that needs one fails; the count of blocked calls is in the trial's metadata
  (`recode.permission_denials`).
- **Unknown costs stop a trial under a ceiling.** With `max_cost_usd` set, a request whose cost
  cannot be known (cancelled, timed out, broken reply stream) stops the trial with
  `spend_unknown`. The ceiling can also be passed by the cost of the request in flight.
- **Killed trials have no totals.** When the task's time limit kills recode, there is no `result`
  line, so tokens and cost stay empty. The last running total is kept in the metadata as
  `recode.last_meter_total`; it leaves out the request in flight, so it is a lower bound.
- **Web search is on by default.** recode uses the provider's own search tool, which the provider
  bills per search, separately from tokens. `--ak disable_web_search=true` turns `search_web`
  off; `fetch_page` stays.
- **Providers.** `anthropic/...` and `openai/...` model names only. Only recode 0.9.0 can be
  installed, because only its checksums are pinned.
- **Platforms.** Linux containers on x86_64 or arm64 with `sha256sum`, `tar` and a package manager
  harbor knows (to add `curl` and CA certificates when missing).

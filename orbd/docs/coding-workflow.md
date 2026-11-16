# Run a bounded coding task

**You define the job and its limits. Recodeing runs it in an orb and checks the proposed result.**
Start with the [no-key walkthrough](getting-started.md). This guide reuses its `tutorial` orb
and tiny Bun project. Substitute your own project only after reviewing its hooks and checks.

> **Paid step ahead.** A run can spend API credit. Starting a daemon alone does not authorize
> a new task. Choose a provider/model you can use, a small explicit budget and a bounded goal.
> Do not run live acceptance workflows or automatically retry uncertain calls as a shortcut.

## 1. Store a provider key on the host

The default provider is OpenRouter. In a private Bash terminal on the host:

```bash
read -r -s -p 'OpenRouter API key: ' provider_key; printf '\n'
printf '%s' "$provider_key" | orbd host credential set OPENROUTER_API_KEY
unset provider_key
orbd host credential list
```

This keeps the value out of shell history and command arguments. Do not put a key in the
repository, the orb secret store, a skill, a screenshot or a chat. The credential store is
a private plaintext host file, not a KMS. Consumer subscription/OAuth credentials are not
supported model backends.

Alternatively, the first-party gateway supports `ORBD_MODEL_PROVIDER=anthropic` on **agentd**
with `ANTHROPIC_API_KEY` in the host credential store. That provider requires explicit current
`ORBD_PRICE_IN_PER_MTOK` and `ORBD_PRICE_OUT_PER_MTOK`; obtain prices from the provider and
do not copy an old pricing example as a billing guarantee. See [provider/accounting details](agent.md).
`ORBD_MODEL_BASE_URL` is for deliberately configured compatible endpoints; do not redirect
real keys to a custom service without reviewing the credential-forwarding boundary.

## 2. Start the agent supervisor

In another host shell, set the **same** `ORBD_HOME` and ensure Bun and `orbd` are on PATH:

```bash
export ORBD_HOME="$HOME/.orbd-tutorial"
orbd host agentd
```

Leave it running in the foreground for this learning session. For unattended operation use
your host's service manager, preserving home, user, provider configuration and PATH; see
[operations](operations.md). If dependencies need HTTPS downloads, run `orbd host egress serve`
in a separate managed process and grant only the destinations required. This sample needs none.

## 3. Start a small task

Back in the original shell, replace the example model ID with a concrete supported ID:

```bash
MODEL='provider/model-you-have-access-to'
orbd host agent start tutorial --engine orbd --model "$MODEL" \
  --goal 'Add exported inRange(value,min,max) to math.ts. Include both bounds, return false for NaN, and add concrete-result tests in a new test file. Keep existing clamp behavior and math.test.ts unchanged.' \
  --verify 'bun test' --protect math.test.ts --require math.ts \
  --max-usd 0.50 --max-turns 15 --max-tool-calls 30 --deadline-secs 900
```

The command prints a run ID. Use it in place of `<run>` below; do not type the angle brackets.
Limits can cause the run to stop before solving the task. A spend reservation is conservative;
it may refuse a call that cannot fit even if you expect the answer to be cheap.

`--protect` preserves existing checks against edits; it does not magically make those checks
complete. New tests must assert observable outputs. Avoid broad `--permissions autonomous`,
push remotes and effect connectors while learning.

## 4. Observe, steer or stop

```bash
orbd host agent watch <run> --follow
orbd host agent status <run>
orbd host agent steer <run> 'Keep this change limited to range behavior and tests'
orbd host agent pause <run>
orbd host agent resume <run>
# If you want to end the run instead:
orbd host agent cancel <run>
```

These are separate operator choices, not a script to execute all at once. Steering is queued
until outstanding model/tool work is journaled; it does not interrupt a command, approve an
effect, unpause a run or raise its limits. Resume is appropriate only when no unresolved
outcome needs a separate decision.

Settled pauses record a bounded source checkpoint. Resume reports `unchanged`, `changed`
or `unknown` freshness; changed/unknown state queues a host instruction to reinspect source,
tests and Git status before trusting previous observations. Missing legacy checkpoints and
unavailable/oversized workspaces are unknown, not fresh. This does not restore process memory
or authorize retrying uncertain work. See [resume freshness](agent.md#resume-freshness).

## 5. Review the evidence

For a completed run:

```bash
orbd host agent diff <run>
orbd host agent proof <run> --json
orbd host agent receipt <run>
```

Check the actual diff, changed paths, protected files, commands, exit codes, proof criteria
and usage. A proof command rechecks bundle hashes. The independent verifier runs on the
recorded base + diff, not on the writer's assurances. **Passing checks cover only what they test.**
Missing, unsupported or inconclusive mutation coverage is not proof that all tests are strong.

Inspect `test-integrity.json` for heuristic warnings and scan limits, and
`skills-admission.json` for the skill metadata/resource hashes admitted at run creation.
Incremental integrity warnings also appear with tool results. Neither a warning-free scan
nor unchanged skill hashes prove that code or instructions are safe.

Record your decision only after inspecting the result:

```bash
orbd host agent review <run> accept --reason 'Reviewed diff, evidence and range behavior'
# Alternative:
orbd host agent review <run> reject --reason 'Explain the missing behavior or evidence'
```

Acceptance records a human judgment bound to the receipt/diff. It does **not** apply the patch
to your original checkout, merge, push or deploy. Review and integrate separately through
your normal Git process; work remains in the orb until you preserve it. Destroying the orb
deletes its workspace, so export changes you intend to keep first.

To export, choose a new patch-file path outside your source tree:

```bash
orbd host agent diff <run> > /absolute/path/to/candidate.patch
```

In a **clean checkout of the run's recorded base commit**, inspect that patch, then use
`git apply --check /absolute/path/to/candidate.patch` before deliberately applying it with
`git apply /absolute/path/to/candidate.patch`. Rerun your project's checks in that checkout
before committing/integrating. A newer or dirty checkout may not match the verified base;
an applicability check alone is not behavioral verification.

## Investigate first, then fix

For a real failure, start an `--kind investigate` run with the reproduction command as
`--verify`. It may read and diagnose but cannot edit. Its JSON report must match the host's
independent failure reproduction. A follow-up `--kind fix --parent <investigation-run>` must
resolve that recorded failure. A fix that passes only because it weakened the protected
check should fail verification.

Use a [proof contract](proof.md#proof-contracts) to declare acceptance criteria and negative
controls. For production-facing changes, add meaningful independent criteria instead of
relying only on a broad preexisting test command.

## Enable a different-model review

Set `ORBD_REVIEW_MODEL='another/concrete-model-id'` on the **start command**. The reviewer must
genuinely differ from `--model`; changing only a provider prefix is not diversity. The chosen
reviewer is captured at run creation. It receives a bounded diff, context and audit evidence,
not execution tools. Blocking findings return to the writer.

Review uses the same configured host gateway and the run's accounting/limits. Budget for it;
avoid fixed global price overrides unless correct for every model involved. Without this
configuration, review is explicitly skipped—not silently approved. See
[review limits and recovery](contractor-skills.md#cross-model-interrogate-review).

## If the run pauses

Do not blindly rerun the task. Inspect `status` and `watch` first:

- **Ambiguous tool:** determine whether the action happened; use `resume --resolve` only
  with evidence for `retry`, `fail` or `applied`.
- **Uncertain model request:** normal resume cannot authorize another paid request. If you
  choose to authorize one replacement, use the exact recorded `turn` and `attempt` with
  `retry-model`, a reason and sufficient remaining budget. Lost reservations stay counted.
- **Uncertain reviewer:** the same rule applies, with a negative turn number. Use
  `--turn=-1` syntax if that is the actual recorded turn, not an assumed universal value.
- **Repeated tool failures:** three identical failures or three alternating failure pairs
  pause before another writer-model call. Inspect the results, steer a different approach,
  then deliberately resume within the same remaining limits. Do not automate resume loops.
- **Changed skill content:** `load_skill` will not adopt changed metadata, resources or new
  resources during a run. Preserve the work, inspect the update and start a new run to admit
  it; legacy runs without admission also need a new run to load skills. A new run has its own
  explicit spending authorization, not a free continuation of the old budget.

See [recovery and troubleshooting](operations.md) before making that decision.

[Documentation index](README.md) · [Project setup](project-setup.md) · [Agent reference](agent.md)

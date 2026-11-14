# Recodeing

![Abstract geometric signal splitting into parallel paths and joining again.](docs/assets/recodeing-hero.png)

**A small coding team, coordinated in your terminal.**

Give Recodeing a task. Its local swarm can investigate the code and tests in parallel, build a
proposal in a separate copy, and review the result. You stay in the loop: inspect what changed
and decide whether to apply it.

[Start here](docs/README.md) · [Try the offline demo](#offline-demo) · [Follow a swarm](docs/SWARM_GUIDE.md) · [CLI reference](docs/REFERENCE.md) · [Interactive field guide](docs/explorer.html)

> **Early build.** Recodeing brings its own workflow, not its own AI model. Normal use sends
> conversation and relevant project information to your selected provider. In ordinary non-swarm
> mode the default permission setting allows file edits and commands without asking. Read
> [the boundaries](docs/SAFETY.md) before using it on a project that matters to you.

## The idea

![A task branches to a code investigator and a test scout, then moves to a builder, an optional check, a reviewer, and the person's decision.](docs/assets/swarm-flow.svg)

1. **Investigate.** Two read-only roles look at the code and tests at the same time.
2. **Build.** A builder uses those findings to make changes in a project copy.
3. **Check and review.** An optional, explicitly requested check runs in another copy. A
   reviewer examines the proposal; an optional repair round can follow.
4. **Decide.** Inspect the report and files. On Linux, you can create a plan and apply that
   exact plan as a separate action.

This is an explicit workflow, not proof of a better result. Other coding agents also offer
parallel helpers, reviews, and isolated workspaces; Recodeing has not been benchmarked against
those agents. A model review or passing test cannot guarantee correctness.

## Try it

You need **Rust 1.92 or newer**, a C/C++ toolchain, and Cargo. Build from the repository root:

```sh
cargo build --locked
RECODE_BIN="$PWD/target/debug/recode"
"$RECODE_BIN" --doctor
```

`--doctor` checks local configuration and probes the native command sandbox; it does not contact
or validate a model provider. Cargo may need network access to fetch build dependencies.

For a real conversation, set `ANTHROPIC_API_KEY` or `OPENAI_API_KEY` in your environment and
choose a model available to your account. With `RECODE_BIN` set in the same shell, move to the
project you want to work on:

```sh
cd /path/to/your/project
"$RECODE_BIN" --provider openai --model YOUR_OPENAI_MODEL -x "Explain this project"
```

Omit `-x` and its prompt for an interactive session; enter `/quit` to leave. Model calls can incur
charges. See [getting started](docs/GETTING_STARTED.md) for Anthropic, permissions, and a safe
first run.

## Offline demo

This demo uses fixed responses. It needs no AI account and does not contact a model. From the
Recodeing checkout, after building:

```sh
RECODE_CHECKOUT="$PWD"
RECODE_DEMO="$(mktemp -d)"
printf 'before\n' > "$RECODE_DEMO/hello.txt"
cd "$RECODE_DEMO"
"$RECODE_CHECKOUT/target/debug/recode" --no-save --swarm \
  --mock "$RECODE_CHECKOUT/examples/mock-swarm.json" \
  -x "Update hello.txt"
cat hello.txt
```

The swarm prints the location of its workspace and proposal. `cat` still prints `before` from
the original demo file: the proposed edit is in the workspace copy. The workspace remains for
you to inspect and remove when finished. Scripted responses test the plumbing, not model quality.

## Local swarm

From the target project, run a one-shot task with `--swarm`:

```sh
"$RECODE_BIN" --provider openai --model YOUR_OPENAI_MODEL \
  --swarm -x "Fix the login bug"
```

The role agents use file tools, not a shell. A check runs only if you supply
`--swarm-check "YOUR_TEST_COMMAND"`; it requires the OS sandbox or an explicitly configured VM.
Use `--swarm-review-repair` for one optional review-and-repair round. Ctrl-C requests a stop;
inspect the retained workspace because an in-flight outcome may be unknown.

[Walk through a complete swarm run →](docs/SWARM_GUIDE.md)

### Durable workspaces and goals

This repository includes the ImOrb runtime alongside Recodeing. The
[workspace guide](docs/IMORB.md) explains how to run the four-role swarm as a
durable goal with isolated workspaces and fixed budgets. ImOrb's first-party
agents perform this workflow; you review a draft and explicitly authorize
spending before it starts. The local `--swarm` remains available too.

### Review and apply a swarm proposal

From the original project directory on Linux, inspect a completed workspace and create a plan:

```sh
"$RECODE_BIN" --swarm-inspect /path/to/swarm-workspace
"$RECODE_BIN" --swarm-plan /path/to/swarm-workspace
```

Review the files, diff, conflicts, and printed plan ID. If you choose to apply it, use the exact
ID printed by the plan:

```sh
"$RECODE_BIN" --swarm-apply /path/to/swarm-workspace --swarm-plan-id PLAN_ID
```

Stop other processes that might edit the project before applying. A multi-file application is
not atomic, and an interrupted attempt needs inspection rather than an automatic retry. The
[full handoff instructions](docs/REFERENCE.md#review-and-apply-a-swarm-proposal) cover conflicts,
failed checks, journals, and file limits.

### Local worker batch

`--local-workers` lets a normal conversation or swarm role request bounded batches of read-only
file operations. The two named workers use filtered snapshots **on the same machine**. They are
not remote machines; their results can omit files or be incomplete.

[Worker operations, limits, and an offline demo →](docs/REFERENCE.md#local-worker-batch)

### Disposable VM checks

An experimental, explicitly configured QEMU VM can run a requested check without a host project
mount or network device. It has prerequisites and security limits, and its components are trusted
inputs. It is not an automatic fallback when an OS sandbox fails.

[Set up and use the VM →](docs/REFERENCE.md#disposable-vm-checks)

## Finding files

The agent can use `find_files` for bounded, ignore-aware glob searches without running a shell.
It is available to swarm roles and local worker batches as well. See the
[file-discovery reference](docs/REFERENCE.md#finding-files) for supported patterns and limits.

## Compare the swarm

Recodeing includes small, repeatable fixtures for comparing a single builder with the swarm. It
can also create and grade multi-file fixtures for a manual comparison with another agent.
Scripted mock runs are useful for checking the machinery; they are not AI-quality benchmarks.

[Evaluation suites and limitations →](docs/REFERENCE.md#compare-the-swarm)

## Documentation

The [Fumadocs site](docs-site/README.md) brings the guides, search, diagrams, and the interactive
field guide together. To run it locally, install Node.js 22 or newer and npm, then run:

```sh
cd docs-site
npm ci
npm run dev
```

Open <http://localhost:3000>. The original Markdown guides below are also available directly on GitHub.

| Start with | What you will find |
| --- | --- |
| [Documentation index](docs/README.md) | A map of the guides and reference material |
| [Getting started](docs/GETTING_STARTED.md) | Build, run a demo, and choose permissions |
| [Swarm guide](docs/SWARM_GUIDE.md) | A practical walkthrough from task to handoff |
| [Safety and boundaries](docs/SAFETY.md) | Permissions, copies, providers, checks, and data |
| [FAQ](docs/FAQ.md) | Plain answers about privacy, kernels, checks, and remote workers |
| [Plain-English overview](docs/OVERVIEW.md) | The concepts, diagrams, and what is still planned |
| [CLI reference](docs/REFERENCE.md) | Detailed commands, limits, and examples |
| [Contributing](docs/CONTRIBUTING.md) | Repository layout, contracts, and validation |
| [Architecture](docs/ARCHITECTURE.md) · [Tools](docs/TOOLS.md) · [Names](docs/NAMES.md) | Internals and current feature status |

The [interactive field guide](docs/explorer.html) is a local, offline walkthrough. Open
`docs/explorer.html` in a browser after cloning or downloading the repository; GitHub's file view
shows the HTML source. It is a simulation and does not control an agent. If your browser blocks
local files, the [documentation index](docs/README.md) has a local-server alternative.

## Limits

- **Copies are filtered.** Ignored files, binaries, symlinks, oversized files, and some sensitive
  content can be left out. A project copy is not an operating-system sandbox.
- **Permissions matter.** Normal mode defaults to `free`. Interactive `--gate ask` requests
  approval for changes; one-shot mode refuses actions that need approval. `--booth required`
  requires a command sandbox, which restricts writes and network, not reads.
- **Your provider receives data.** Recodeing coordinates locally, but model requests go to the
  selected provider. Redaction cannot recognize every secret.
- **The swarm is local.** The current workers are local snapshots; attaching remote machines and
  running model-written code across them are not implemented.
- **Results need review.** Checks are opt-in, generated diffs can be truncated or redacted, and
  the existing evaluations are small. There is no evidence yet that this project outperforms
  another coding agent.

See the [detailed limits](docs/REFERENCE.md#limits) and [safety guide](docs/SAFETY.md).

## Contributing

Read [AGENTS.md](AGENTS.md), [architecture](docs/ARCHITECTURE.md), and
[tool contracts](docs/TOOLS.md) before changing the implementation. The
[contributing guide](docs/CONTRIBUTING.md) explains the layout and validation commands.

## License

The [workspace manifest](Cargo.toml) declares `MIT OR Apache-2.0`. This checkout does not
currently include root license text files.

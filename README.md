# Recodeing

![Recodeing v0.2.0 Workspace Dashboard showing the orb logo, grouped sidebar, and structured agent turn.](docs/assets/live-dashboard.png)

**Build software with a coding assistant you can follow.**

> **Zero-Install Browser OS (BYOK Frontier + WebGPU + Wasm + Offline PWA):** [Launch Recodeing in your browser](https://new1direction.github.io/Recodeing/) — offline-capable PWA (`sw.js`) supporting both **local WebGPU** (`@mlc-ai/web-llm`) and **BYOK cloud models** (OpenRouter / Anthropic / OpenAI in-browser), `recode-wasm` OPFS harness, **same-origin Alpine Linux `unkernel`** + **Pyodide `python3`/`pytest`** + sandboxed **JS Worker**, syntax-highlighted multi-tab **Files & Editor** (`⌘L` Ask Chat) with `@file` mentions and **Local Folder / GitHub / `.zip` Import**, hunk-level diffs & Git Commit/Push, and isolated **Git Worktree Threads** (`Diff` + `Open PR`).
>
> **Quick Install (`v0.2.0`):**
>
> ```sh
> # Homebrew (macOS & Linux — recommended)
> brew install New1Direction/tap/recodeing
>
> # One-line shell installer (macOS & Linux, SHA256-verified)
> curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh
>
> # Bun / npm launcher (downloads & SHA256-verifies the official Rust binary)
> bunx recodeing --version
> ```
>
> Launch the standalone app window with `recode desktop` (or build a macOS `.app` bundle via `./scripts/build-macos-app.sh`).

Recodeing is a local-first coding IDE, terminal TUI, and multi-agent orchestrator written in Rust. Give it a task and its agents can investigate, build a proposal, run checks in isolated git worktrees or sandboxes, and let you review every diff.

## What's New in `v0.2.0`

- **Multi-Tab IDE Editor (`Files` -> `⌘L` Ask Chat):** Edit workspace files with syntax highlighting, send any highlighted range straight to Chat (`⌘L` / `Ask Chat`), and save with instant toast confirmation (`⌘S`).
- **Isolated Git Worktree Threads (`History`):** Run background tasks in dedicated `recode/...` branches, inspect unified diffs inline (`Diff`), or push and open a pull request directly (`Open PR`).
- **Native Screenshot Vision (`⌘V`):** Paste screenshots into the composer to attach `@.recode/attachments/...` native `Block::Image` context.
- **Full Terminal TUI Parity:** Cycle `Smart` / `Deep` / `Plan` / `Rush` modes via `Shift+Tab`, autocomplete `@file` mentions with `Tab`, run `!cmd` inline shell commands (redacted locally without calling the LLM), and inspect checkpoints via `/rewind`.
- **Standalone Desktop & Multi-Channel Install:** Open a frameless native browser window with `recode desktop`, build `Recodeing.app` via [`scripts/build-macos-app.sh`](scripts/build-macos-app.sh), or run immediately via `brew`, `install.sh`, or `bunx recodeing`.

<details>
<summary>Screenshots: Multi-Tab Files IDE Editor & Zero-Install Browser OS</summary>

### Multi-Tab IDE Editor (`⌘L` Ask Chat)
![Recodeing multi-tab Files IDE editor highlighting Python code with Save, Ask Chat, and Run actions.](docs/assets/files-ide.png)

### Zero-Install Browser OS (WebGPU + `recode-wasm` OPFS Sandbox)
![Recodeing Browser OS running in strict-CSP Web mode with in-browser edits and Changes badge.](docs/assets/browser-os.png)

</details>

[Understand the project](docs/EXPLAINED.md) · [Try the offline demo](#start-with-the-offline-demo) · [Set up workspaces](docs/IMORB.md) · [Explore the interactive guide](docs/explorer.html) · [Documentation](docs/README.md)

> **Early build:** review generated changes yourself. Model requests can include project data and
> incur charges. In normal, non-swarm mode, the default permission setting allows file edits and
> commands without asking. Read [safety and boundaries](docs/SAFETY.md) before using a project
> or data that matters to you.

## Start with the offline demo

Try the dashboard without an AI account using a prebuilt binary (`recode dashboard --demo`, `recode desktop --demo`, or `bunx recodeing dashboard --demo`), or build from source with Git, Rust 1.92+, Cargo, and a C/C++ toolchain:

```sh
git clone https://github.com/New1Direction/Recodeing.git
cd Recodeing
cargo build --locked
./target/debug/recode dashboard --demo
```

Open the private link printed in the terminal, click **Try the demo**, and send the suggested
task. The conversation is scripted and uses a temporary project; no AI provider is contacted.
Keep the terminal open while you use it and press Ctrl-C there when finished. Building may
download dependencies. See the [dashboard guide](docs/DASHBOARD.md) for controls and limits.

Already have a project and a model account? See [Try it](#try-it) for a real conversation,
or start the [live dashboard](docs/DASHBOARD.md#try-it-without-an-ai-account) with your selected
project and provider. Requests to a real model may include project content and can incur charges.

## Choose how to work

| | What happens | A good place to start |
| --- | --- | --- |
| **Coding assistant** | Talk to one agent in your terminal. | Understand a project or work on a focused task. |
| **Local swarm** | Two scouts investigate in parallel; a builder works in a copy and a reviewer examines the proposal. | Explore a change with several roles and inspect the result. |
| **Durable goal** | Goal workers use separate containerized workspaces, with recorded state, checks, and budgets. | Follow a longer task through a managed host. |

For a live browser view of a normal conversation, run `recode dashboard` and open its private
local link. After building, try `./target/debug/recode dashboard --demo` without an AI account.
The [dashboard and editor guide](docs/DASHBOARD.md) covers the controls, VS Code and Neovim
launchers, and their limits. The dashboard does not yet display swarm runs or durable goals.

The local swarm and durable goals are two workflows in Recodeing. Durable goals use the workspace
host's goal workers; they do not run the local swarm's agents inside those workspaces.
For a normal conversation, you can also opt into bounded [read-only helpers](docs/REFERENCE.md#read-only-delegated-investigations)
that can run in parallel with a shared request limit.
The normal agent and swarm builder can preview and make bounded exact edits in several places
across multiple existing files. Large previews can be read in pages. An optional review ID checks
that the inputs still match; writes are not atomic.
See the [reference](docs/REFERENCE.md).
You can also review a prepared edit yourself, without a model, using
`recode patch preview`; the reference shows the input format and paging commands.

## From task to proposal

![A task branches to two read-only scouts, then passes to a builder, an optional check, a reviewer, and the person's decision.](docs/assets/orb-workflow.svg)

For a **local swarm**, the code scout and test scout read a filtered project copy in parallel.
The builder makes changes in a separate copy. If you request a check, it runs separately; the
reviewer then reports concerns. You inspect the proposal and decide whether to apply it.

A review is not proof of correctness, and the check is optional. The
[plain-English explainer](docs/EXPLAINED.md) covers both workflows and their limits.

## Try it

You need **Rust 1.92 or newer**, Cargo, and a C/C++ toolchain. From the repository root:

```sh
cargo build --locked
RECODE_BIN="$PWD/target/debug/recode"
"$RECODE_BIN" --doctor
```

Cargo may need network access to fetch dependencies. `--doctor` checks local configuration and
probes the native command sandbox; it does not validate a model provider.

To use a real model, set `OPENAI_API_KEY` or `ANTHROPIC_API_KEY` in your environment and choose a
model available to your account. With `RECODE_BIN` set in the same shell:

```sh
cd /path/to/your/project
"$RECODE_BIN" --provider openai --model YOUR_OPENAI_MODEL --gate ask --booth required
```

Enter a task such as `Explain this project` and use `/quit` to leave. This starts an interactive
session that requests approval for changes under its gate rules and requires a sandbox for shell
commands. The sandbox restricts command writes and network, not reads. See
[getting started](docs/GETTING_STARTED.md) for providers and permission settings.
To use a running OpenAI-compatible local model server, pass `--provider local --model MODEL_ID`.
OpenRouter is also available with `--provider openrouter --model PROVIDER/MODEL` and
`OPENROUTER_API_KEY`. The chat adapter has been tested with a scripted local server, not a real
model or gateway; server compatibility varies.

<details>
<summary>More ways to use Recodeing</summary>

You can also choose a reviewed project playbook with `--skill path/to/SKILL.md`; see
[selected skills](docs/REFERENCE.md#selected-skills) for the limits and an offline example.
Use `recode skills list` to find project candidates, then `recode skills inspect path/to/SKILL.md`
to review its redacted snapshot and optionally bind
the selection to the report's ID. To select all project candidates at startup instead, use
`recode --discover-skills -x "Review this project"`. Discovery is opt-in, project-only, and stops
if the scan is incomplete or any candidate is invalid; it does not review the skills for you.
To continue from an earlier saved conversation in the same project, find its ID with
`recode --search-takes QUERY`, then use `recode --context-take TAKE_ID -x "Continue the work"`.
The agent receives a bounded, text-only snapshot; see the
[handoff limits](docs/REFERENCE.md#conversation-handoff).
You can also allow the agent to search bounded previews of saved work in this project with
`recode --allow-history-search -x "Find earlier work on this problem"`; see the
[history search limits](docs/REFERENCE.md#agent-history-search). Add `--allow-history-read` to
let it read bounded pages of visible conversations it finds.
For a long saved conversation, you can review and apply your own summary or ask a model to draft
one while keeping the original history. Preview what a draft would send with
`recode compact source TAKE_ID`, or inspect a longer context with `recode compact page TAKE_ID`;
`recode compact plan-paged TAKE_ID` shows the request plan before `draft-paged` prepares a
bounded multi-request draft for review. See
[manual compaction](docs/REFERENCE.md#manually-compact-a-saved-conversation).
For scripts, a one-shot run can emit [JSON lines](docs/REFERENCE.md#json-output-for-scripts).
The [Python live-session example](docs/REFERENCE.md#python-live-session-example) shows how a
client can display questions and request single-call approval without hand-writing JSON.
Live JSON sessions can also [steer a running turn or finish it before shutdown](docs/REFERENCE.md#json-output-for-scripts).
Try those controls without writing JSON in the [interactive live console](docs/REFERENCE.md#interactive-live-console-example).
For small, repeatable checks, [compare two agents' fixture results](docs/REFERENCE.md#compare-two-agents-fixture-results)
with an offline report of the supplied run conditions and separately graded work.
An opt-in [editable helper](docs/REFERENCE.md#editable-helper-proposals) can propose a diff in a
temporary copy for review; the interactive console can page through its latest bounded report.
With a separate opt-in, [parallel editable helpers](docs/REFERENCE.md#parallel-editable-helper-proposals)
can produce independent proposals from the same starting snapshot. Use `/proposal compare` in the
live console to review their reported changes and overlaps. They do not apply those proposals.
Use [`recode mcp list` and `recode mcp inspect`](docs/REFERENCE.md#inspect-mcp-configuration)
to review configured MCP servers and manage project approvals without connecting. To use a
personal server, list them with `recode mcp list --personal`, review one with
`recode mcp inspect NAME --personal`, then run
`recode --mcp-server NAME --mcp-review-id REVIEW_ID --gate workspace`.
The CLI starts only the servers you name. You can also use a project server after separately
trusting the project's MCP settings and approving that server's reviewed definition. See the
[personal setup](docs/REFERENCE.md#use-a-personal-mcp-server) and
[project setup and limits](docs/REFERENCE.md#trust-project-mcp-settings), or follow the
[step-by-step MCP guide](docs/MCP_GUIDE.md).

</details>

## Offline demo

After building, try the browser dashboard with no AI account or model call:

```sh
./target/debug/recode dashboard --demo
```

Open its private link and choose **Try the demo**. Its answers are scripted and its project is
temporary; see the [dashboard guide](docs/DASHBOARD.md) for setup and limits.

You can also run a scripted swarm:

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

The original file still says `before`. The swarm prints the location of its retained workspace and
proposal; inspect it there and remove the workspace when finished. Fixed responses exercise the
workflow, not model quality.

To try a scripted multi-file edit in another temporary directory:

```sh
mkdir -p "$RECODE_DEMO/multi"
printf 'first and third\n' > "$RECODE_DEMO/multi/a.txt"
printf 'second\n' > "$RECODE_DEMO/multi/b.txt"
cd "$RECODE_DEMO/multi"
"$RECODE_CHECKOUT/target/debug/recode" --no-save \
  --mock "$RECODE_CHECKOUT/examples/mock-multifile-edit.json" -x "Update both files"
cat a.txt b.txt
```

The files should now say `one and 3` and `two`. This scripted example calls no model; inspect the files
and the tool result rather than relying on its fixed final message.

## Run a local swarm

From the project you want to work on, with `RECODE_BIN` and your provider credentials set:

```sh
"$RECODE_BIN" --provider openai --model YOUR_OPENAI_MODEL \
  --swarm -x "Fix the login bug"
```

Add `--swarm-check "YOUR_TEST_COMMAND"` to request a check; it requires the operating-system
sandbox or an explicitly configured VM. `--swarm-review-repair` enables one optional
review-and-repair round. On Linux, inspect a completed workspace and create an explicit apply plan:

```sh
"$RECODE_BIN" --swarm-inspect /path/to/swarm-workspace
"$RECODE_BIN" --swarm-plan /path/to/swarm-workspace
```

Review the diff, conflicts, and printed plan ID before choosing whether to apply it. Applying
multiple files is not atomic, so stop other editors and inspect an interrupted attempt before
retrying. The [swarm guide](docs/SWARM_GUIDE.md) and [handoff reference](docs/REFERENCE.md#review-and-apply-a-swarm-proposal)
cover the complete process. Add `--swarm-plan-json` to the plan command for a versioned JSON
handoff with file hashes and a bounded diff.

## Work with durable goals

Recodeing can run a four-role goal with separate workspaces and explicit
spending limits. To prepare it you need a workspace host, a supervisor, four distinct orbs for the
same project, real model IDs, budgets, and meaningful project checks. Its host setup requires
Linux and Docker.

From the repository root, with `RECODE_BIN` set as in [Try it](#try-it), you can inspect the
example plan without contacting a model:

```sh
"$RECODE_BIN" imorb plan examples/imorb-swarm.json
```

The example uses placeholders; edit a copy before creating a real goal. Starting a goal requires
an explicit `--confirm-spend`. Its reviewer produces findings, but that review is not a blocking
semantic approval gate. See the [workspace guide](docs/IMORB.md) for setup, the lifecycle,
evidence, and limitations.

## Documentation

| Guide | What it covers |
| --- | --- |
| [Recodeing, explained](docs/EXPLAINED.md) | The whole project, in plain language |
| [Getting started](docs/GETTING_STARTED.md) | Build, try the offline demo, and configure permissions |
| [Swarm guide](docs/SWARM_GUIDE.md) | Follow a local task from investigation to handoff |
| [Workspace guide](docs/IMORB.md) | Set up and follow durable goals |
| [Live dashboard and editors](docs/DASHBOARD.md) | Run the local dashboard and launch it from VS Code or Neovim |
| [Product direction](docs/PRODUCT_DIRECTION.md) | The everyday experience we are aiming for and how to measure it |
| [Safety and boundaries](docs/SAFETY.md) | Permissions, copies, model providers, and data |
| [FAQ](docs/FAQ.md) · [CLI reference](docs/REFERENCE.md) | Answers, commands, and implementation limits |
| [Architecture](docs/ARCHITECTURE.md) · [Contributing](docs/CONTRIBUTING.md) | Internals, contracts, and validation |
| [Launch checklist](docs/LAUNCH_CHECKLIST.md) | Review the remaining steps before a public launch |
| [Documentation index](docs/README.md) | All guides, including remote-execution notes |

The [Fumadocs site](docs-site/README.md) brings the guides, search, artwork, and interactive
field guide together. With Node.js 22 or newer and npm installed:

```sh
cd docs-site
npm ci
npm run dev
```

Open <http://localhost:3000>. The [interactive field guide](docs/explorer.html) is also available
offline after cloning the repository. It is a simulation, not a live agent dashboard.

## Boundaries

- **Copies are filtered, not complete.** Ignored, sensitive, oversized, binary, and other files
  can be omitted. A project copy is not an operating-system sandbox.
- **Permissions matter.** Normal mode defaults to `free`; interactive `--gate ask` requests
  approval for changes. `--booth required` restricts command writes and network, not reads.
- **Providers receive data.** Relevant project content can be sent to your selected model provider;
  redaction cannot identify every secret.
- **Evidence needs judgment.** Reports and generated diffs may be incomplete or misleading; checks
  and model reviews cannot guarantee correctness.
- **The local swarm is local.** Recodeing has an optional remote runner, but `recode imorb`
  does not currently dispatch its goal steps to that runner.

See the [full safety guide](docs/SAFETY.md), [workspace limits](docs/IMORB.md#limits), and
[reference](docs/REFERENCE.md#limits) before deciding where to use it.

## License

The Recodeing workspace package metadata declares `MIT OR Apache-2.0`. This checkout does not
currently include root license text files; review the bundled runtime's own metadata and
attribution before redistribution.

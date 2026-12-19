<div align="center">

# Recodeing

**The frontier coding agent you actually own.**

Run autonomous repo tasks, Cloud Orbs, and full-stack app previews on any model or the AI plans you already pay for—OS-sandboxed, budget-capped, and open source across CLI, native Mac app, Browser Studio, and phone.

[![Release v1.9.0](https://img.shields.io/badge/Release-v1.9.0-10b981?style=flat-square)](https://github.com/New1Direction/Recodeing/releases/tag/v1.9.0)
[![Rust 1.92+](https://img.shields.io/badge/Rust-1.92%2B-orange?style=flat-square&logo=rust)](Cargo.toml)
[![Unsafe Forbidden](https://img.shields.io/badge/unsafe-denied-brightgreen?style=flat-square)](Cargo.toml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-blue?style=flat-square)](LICENSE-MIT)

[Website](https://new1direction.github.io/Recodeing/) · [Docs](https://new1direction.github.io/Recodeing/docs/) · [Browser App](https://new1direction.github.io/Recodeing/app/) · [Install](#install) · [Quickstart](#quickstart) · [Models](#models-and-plans) · [Tour](#a-tour-of-the-app) · [Swarms](#swarms) · [Benchmarks](#benchmarks)

<br/>

<img src="docs/assets/terminal-ui.png" alt="Recodeing's terminal UI in the Studio Black theme: the request to fix an off-by-one, the model's reasoning, a file read, a one-line patch shown as a diff, cargo test passing inside the sandbox, and the reply, above the prompt with the model, mode and gate on its border." width="100%">

<sub>The terminal UI (<code>recode</code>) fixing an off-by-one, with <code>cargo test</code> run inside the sandbox. Theme: Studio Black.</sub>

</div>

---

## Leave it running

```sh
cd your-project
recode --full-auto -p "make the failing tests pass"
```

`--full-auto` lets the agent edit files and run commands without asking, inside these limits:

| Limit | What it means |
| --- | --- |
| **Commands run in the OS sandbox** | Seatbelt on macOS, confinement on Linux. A command can write only in the project, the temp folder and folders you list in `booth.writable`. If the sandbox can't be applied, the command does not run. |
| **No network** | Commands get no network unless you pass `--booth-network loopback` (macOS) or `--booth-network allow`, or set `booth.network`. |
| **Credential stores unreadable** | On macOS, commands can't read `~/.ssh`, `~/.aws`, `~/.config/gh`, Recodeing's saved keys and the other credential stores in your home folder. The file tools also refuse a project's `.env*` and key files, but a script can still read those. On Linux the sandbox can't hide a file at all, and with `--booth-network allow` a command can reach the keychain and your ssh agent ([details](docs/SAFETY.md#permissions-are-separate-from-isolation)). |
| **No push** | `git push` is blocked, so nothing leaves your machine until you have looked at it. |
| **A spend ceiling** | Set `limits.max_cost_micro_usd` and a request is sent only when the most it could cost still fits, with what the run has spent and what its other requests in flight could cost. The rule that decides is model-checked with Kani ([the claims and their evidence](docs/KERNEL.md)). |
| **A log the model can't rewrite** | Every message, tool call and result goes into Recodeing's history, and its database refuses to change or delete any of them. The model's file tools can't write to Recodeing's data folder in any mode but the dashboard's Full Access, and its commands write only where the first row allows. The log is not tamper-evident: you can still edit the file, and so could a command run with `--booth off`. |

Without `--full-auto`, Recodeing asks before each edit and command, and commands still run in the sandbox. The sandbox does not limit reads, and MCP servers run outside it; see [Safety and limits](#safety-and-limits).

### Unplugged

```sh
recode --unplugged --full-auto -p "make the failing tests pass"
```

`--unplugged` leaves the decisions to the model and keeps the limits above: a short prompt that describes the runtime and sets no rules, one tool (`execute_command`), a meter line after each step (context, tokens, cost against your ceiling, time), and the model's own context as a file it can edit. Your messages stay pinned, and stored history is never changed. In the dashboard and the Mac app, turn it on under Permissions, Unplugged. Built for frontier models; not benchmarked yet. See [UNPLUGGED.md](docs/UNPLUGGED.md).

---

## Install

One command, for macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh
```

This installs `recode` into `~/.local/bin` (adding it to `PATH` in your shell startup file) and, on macOS, puts `Recodeing.app` in `~/Applications`. Every download is verified against its release SHA-256 checksum before installation. Releases since v1.5.2 also carry signed build provenance: `gh attestation verify <file> --repo New1Direction/Recodeing` shows the commit and workflow run that built a file ([more](docs/RELEASING.md#checking-a-download)).

Already installed? Upgrade both `recode` and `Recodeing.app` in place:

```sh
recode update          # upgrade CLI + Mac app to the latest release
recode update --check  # check without installing
```

<details>
<summary><strong>More install options: installer settings, Homebrew, and building from source</strong></summary>

### Installer settings

Put a setting before `sh`, for example `curl -fsSL … | RECODE_NO_APP=1 sh`.

| Setting | What it does |
| --- | --- |
| `RECODE_VERSION=v1.9.0` | Install that release instead of the latest. |
| `RECODE_INSTALL_DIR=~/bin` | Put `recode` in another folder. |
| `RECODE_NO_MODIFY_PATH=1` | Leave your shell's startup files alone. |
| `RECODE_NO_APP=1` | On a Mac, install only the command. |

### Homebrew

From a checkout of this repository:

```sh
brew install --formula packaging/homebrew/recode.rb
```

### Build from Source

Requires **Rust 1.92+**, Cargo, and a C/C++ toolchain:

```sh
git clone https://github.com/New1Direction/Recodeing.git
cd Recodeing
cargo build --release -p recode --bin recode
./target/release/recode --doctor
```

The Mac app is built with `scripts/build-macos-app.sh`; see [the Mac app](docs/DASHBOARD.md#the-mac-app).

</details>

---

## Quickstart

```sh
recode           # in your project folder
```

The first run looks for a Claude, ChatGPT or Gemini plan you are already signed in to on this
computer, connects it, and keeps it as your default: no API key and no flags. With none found, it
asks one question: which plan to sign in to, or an API key. `recode setup` asks it again whenever
you want to change.

```sh
recode open      # the desktop app
recode --doctor  # check versions, credentials, plans and the sandbox
```

No account? Run a model on your own machine with [Ollama](https://ollama.com):

```sh
OLLAMA_CONTEXT_LENGTH=32768 ollama serve   # leave it running: the default window is too small
ollama pull qwen3:8b                       # then, in a second terminal
recode --provider local --model qwen3:8b
```

With the Ollama app, set its context length to 32k in its settings instead of running `ollama serve`. A small local model is slower than a hosted one and makes more mistakes. On a 16 GB M4 Mac, `qwen3:8b` fixed a one-line bug with `--full-auto` in about eight minutes. If the window is too small, Recodeing stops and says so rather than letting the model answer a request it only partly read.

Want to look around with no API key first? Run `recode desktop --demo` (or `recode dashboard --demo`), or try the zero-install [Browser OS](https://new1direction.github.io/Recodeing/app/). See [Try it in five minutes](docs/TRY_IT.md).

The Mac app does the same on its first launch: it connects a plan you are signed in to and asks for a project folder. With no plan found, it opens the demo until you pick a project with **File › Open Project…** (`⌘O`), drag a folder onto its Dock icon, or run `recode open --project /path/to/repo` ([how](docs/DASHBOARD.md#the-mac-app)).

<details>
<summary><strong>Power-user CLI recipes</strong></summary>

```sh
# Connect your Gemini plan or Claude plan with zero API keys
recode --provider gemini-agent --gate dev --booth required
recode --provider claude-agent --model opus --gate dev --booth required

# Safe daily driver: OS sandbox, dev command list, secrets unreadable, no git push
recode --provider anthropic --model claude-sonnet-5-5 --gate dev --booth required --no-push

# Faster: a fast model for small steps, and checks before the agent says it is done
recode --ultraspeed --fast-model claude-haiku-5-5 --verify-before-done --gate dev --booth required

# Several independent tasks at once, each in its own git worktree, merged at the end
recode --ultraspeed --full-auto \
  --worktree-task "Add unit tests for parser" \
  --worktree-task "Optimize search hot path" \
  --worktree-merge

# Keep the Markdown memory in a synced folder
RECODE_MEMORY_DIR=~/Syncthing/recode-memory recode dashboard --project /path/to/repo

# Live spend, cache hit rate, and channel cost monitor
recode top
```

</details>

---

## Models and plans

![Diagram showing Claude plan, Gemini plan, ChatGPT plan, direct cloud API keys, and local Ollama/LM Studio servers feeding into Recodeing's unified Provider layer, gate, sandbox, and UI surfaces.](docs/assets/auth-and-providers.svg)

| Account Type | Connection | How to Connect | Guide |
| --- | --- | --- | --- |
| **Claude plan** | `claude-agent` | Sign in with `claude auth login` → **Models → Connect Claude Code** | [CLAUDE_AGENT.md](docs/CLAUDE_AGENT.md) |
| **Gemini plan** | `gemini-agent` | Sign in with `gemini` (**Login with Google**) → **Models → Connect Gemini CLI** | [GEMINI_AGENT.md](docs/GEMINI_AGENT.md) |
| **ChatGPT plan** | `chatgpt` | **Models → Continue with ChatGPT** (official OAuth sign-in) | [CHATGPT_PLAN.md](docs/CHATGPT_PLAN.md) |
| **Cloud API Keys** | `anthropic`, `gemini`, `openai`, `openrouter` | `recode setup` or **Models** (`0600` local lockbox / env vars) | [TRY_IT.md](docs/TRY_IT.md) |
| **Local Servers** | `local` | Ollama (`11434`), LM Studio (`1234`), or `RECODE_LOCAL_CHAT_URL`; give the model a context window of at least 32,768 tokens | [TRY_IT.md](docs/TRY_IT.md#a-local-model) |

---

## Two models at once (Opus 5.5 + Gemini 4 Neon)

![Diagram showing Opus 5.5 + Gemini 4 Neon picked in the composer, Lead and Partner working through the Recodeing sandbox and gate, the Plan-to-Execute handoff, and the Second Ear diff review.](docs/assets/sota-orchestration.svg)

Pair two models so one leads, the other helps and takes over when needed, and every edit gets a review from the model that didn't write it:

- **In the app:** open the `Smart ▾` menu or the **Model switcher** and pick **Opus 5.5 + Gemini 4 Neon** or **Gemini 4 Neon + Opus 5.5**. If an account isn't connected yet, Recodeing opens **Models** with guided setup.
- **Plan, then hand off:** draft a plan on one model, then click **`Execute on <partner>`** on the approval bar. The planner stays on as the **`Second Ear`** reviewer.
- **From the terminal:**
  ```sh
  recode --pair opus+neon          # terminal UI with Lead, Helper and Second Ear wired up
  recode open --pair neon+opus     # desktop app with Gemini 4 Neon leading and Opus 5.5 backing up
  ```
  `--pair` uses your connected **Claude plan (`claude-agent`)** or **Gemini plan (`gemini-agent`)** when no API keys are set. Run `/pair` in the app or the terminal UI at any time.

---

## What's new in v1.5

Recodeing **`v1.9.0`** is the latest release. New in v1.5: a redesigned terminal UI with the near-black **Studio Black** theme, network access for sandboxed commands when you ask for it (`--booth-network deny|loopback|allow`), and extra writable folders (`booth.writable`). See [CHANGELOG.md](CHANGELOG.md) for every release and [the v1.0 notes](docs/V1_RELEASE.md) for the baseline.

| Area | What you get |
| --- | --- |
| **Two models at once** | **Opus 5.5 + Gemini 4 Neon** or the reverse from the composer or `--pair`, Plan → **`Execute on <partner>`** handoffs, and **`Second Ear`** diff reviews ([how](#two-models-at-once-opus-55--gemini-4-neon)). |
| **Models and plans** | Your Claude, Gemini or ChatGPT plan with no API key (`claude-agent`, `gemini-agent`, `chatgpt`), API keys for Anthropic, OpenAI, Gemini and OpenRouter, or a local server (Ollama, LM Studio). |
| **Swarms** | `/swarm <goal>` (or **Swarms** in the app) runs a coordinator and workers across providers, each in its own git worktree, with a live `@mention` board, **Verify & Merge** checks and a graph of who did what ([guide](docs/SWARM_GUIDE.md)). |
| **Sandbox and checks** | Seatbelt on macOS, confinement on Linux (`--booth required`, network off unless you pass `--booth-network`), `--gate dev`, `--no-push`, `--verify-before-done`, a grade of whether each take's last check passed (`rl_grade`), and 7 portable `.agents/skills/*/SKILL.md` skills. |
| **Where it runs** | The Mac app (**Recodeing.app**), the terminal UI (**`recode`**), a dashboard on `127.0.0.1` (`recode dashboard`), the [browser version](https://new1direction.github.io/Recodeing/app/) with nothing to install, editors through ACP (`recode acp`), and VS Code and Neovim launchers. |
| **Memory and history** | Local Markdown memory (`/recall`), **Trace Vault** exports with secrets scrubbed (`/vault`), spend and cache figures in `recode top`, Bots, Pressings, 12 Looks, 24 live wallpapers, and `recode update` checked against SHA-256 sums. |

<details>
<summary><strong>Full feature overview</strong></summary>

- **Any model, any plan.** Connect your **Claude plan** (`claude auth login`), **Gemini plan** (`gemini` Google login) or **ChatGPT plan** (OAuth sign-in), paste API keys into your `0600` lockbox, or point at Ollama or LM Studio. Plan bridges isolate the CLI's built-in tools and strip API keys, so billing stays on the plan you picked.
- **Two models at once.** Pair **Claude Opus 5.5** and **Gemini 4 Neon** (`XHIGH` thinking, 1M context, fallback escalation) with one click in the composer, `/pair` in chat or the terminal UI, or `recode --pair opus+neon`. When Lead and Helper differ, **`Second Ear`** reviews the changed diffs before the turn finishes.
- **Runs on your machine.** History, memory and published pages stay local. Replies are indexed as plain Markdown for `/recall`, and **Trace Vault** exports scrubbed preference-pair `.zip` archives when you ask or on a schedule.
- **A real sandbox (`--booth`) and file permissions (`--gate`).** Commands run inside the OS sandbox (Seatbelt on macOS, confinement on Linux). `--gate dev` refuses reads of `.ssh`, `.aws` and `.env*`, `--no-push` blocks `git push`, and `--full-auto` turns all three on.
- **Shows its work.** Edits to Python, JavaScript and Rust files get a syntax or build check as they land. With `--verify-before-done`, an agent that tries to finish with edits and no passing check is sent back once.
- **Side by side, and Swarms.** Split the window into chat plus Swarms, files, a browser, Bots, Pressings or a terminal, or start isolated **CLI Swarm Proposals** (`--swarm`).
- **Small and private.** The release binary went from `67.5 MB` to `37 MB`, wallpapers load lazily (`-57%` first-load dashboard JS), `recode update` checks SHA-256 sums, and there is no analytics telemetry (`RECODE_NO_UPDATE_CHECK=1` turns off the daily release check).

</details>

---

## A tour of the app

<div align="center">

[![The Recodeing Mac app cycling through live wallpapers and looks, plus the Bots, Pressings, and Files & Editor tabs.](docs/assets/demo.gif)](https://github.com/New1Direction/Recodeing/releases/download/v0.9.3/recodeing-demo.mp4)

<sub>The Mac app showing 12 looks, 24 live wallpapers, Bots, Pressings, and Files & Editor. Click to watch the 25-second film.</sub>

</div>

The dashboard runs on `127.0.0.1` only. The Mac app (`Recodeing.app`) and [Browser Studio](https://new1direction.github.io/Recodeing/app/) share the same interface, including **Home**, **App Studio (`✨ New App` + `RecodeDB`)**, **Cloud Orb Fleet**, **2-Second QR Phone Pairing**, **Swarms**, **Bots**, **Pressings**, and **Files**.

![Four v1.9 Studio surfaces: Home with the Studio menu open, Browser Studio running Live Split App Preview and RecodeDB, Cloud Orb Fleet, and 2-Second QR Phone Pairing.](docs/assets/studio-showcase.jpg)

![Architecture of Recodeing v1.9 App Studio, OS-sandboxed Work Receipts and E2E video, Cloud Orb Fleet dirty-tree teleport, Multiplayer Rooms, and 2-Second QR Phone Pairing.](docs/assets/studio-and-cloud.svg)

<table>
<tr>
<td width="50%" valign="top">
<img src="docs/assets/swarms-graph.png" alt="Interactive Multi-Agent Swarms Flow and Mentions Graph with live timeline scrubber, cluster rings, and member states.">
<br>
<b>Interactive Swarms.</b> Multi-provider teams with a live <code>@mention</code> board, isolated worktrees, Captures, Inspector diffs, and <b>Verify &amp; Merge</b>. <a href="docs/SWARM_GUIDE.md">Swarm guide</a>
</td>
<td width="50%" valign="top">
<img src="docs/assets/sota-composer.png" alt="Composer Orchestrator popover showing Agent modes alongside 1-click Opus 5.5 + Gemini 4 Neon and Gemini 4 Neon + Opus 5.5 presets.">
<br>
<b>Two models at once.</b> Switch between <b>Opus 5.5 + Gemini 4 Neon</b> or <b>Gemini 4 Neon + Opus 5.5</b> from the composer, with <code>Second Ear</code> reviews.
</td>
</tr>
<tr>
<td width="50%" valign="top">
<img src="docs/assets/files-ide.png" alt="The Files view: a folder tree, a Python file with syntax highlighting, and a status bar.">
<br>
<b>Files.</b> A project tree with git status, find and replace, Markdown preview, and <code>⌘L</code> to send a selection to chat.
</td>
<td width="50%" valign="top">
<img src="docs/assets/history-threads.png" alt="The History view with the worktree thread command bar.">
<br>
<b>History and threads.</b> Background tasks on their own <code>recode/...</code> branches, with diffs, checkpoints and pull requests.
</td>
</tr>
<tr>
<td width="50%" valign="top">
<img src="docs/assets/pressings.jpg" alt="The Pressings gallery inside the app, showing three published pages as cards with small previews over the rain wallpaper.">
<br>
<b>Pressings.</b> Pages your agents publish, with every version kept. <a href="docs/PRESSINGS.md">Pressings guide</a>
</td>
<td width="50%" valign="top">
<img src="docs/assets/appearance.jpg" alt="The Appearance menu open over the chat, showing preset cards such as Midnight Rain, Gold Seam and Night Surf.">
<br>
<b>Appearance.</b> Pick a look, then change the theme, font, glass, hover or wallpaper under Customize. <a href="docs/MATERIALS.md">Looks guide</a>
</td>
</tr>
</table>

### Slash commands

| Command | What it does |
| --- | --- |
| `/pair [opus+neon\|neon+opus]` · `/sota` | Activate **Opus 5.5 + Gemini 4 Neon** (or reverse) with Helpers, Escalation & `Second Ear` (`/pair` also works in TUI) |
| `/catch-up` | Recover the project's verified state (git, tests, swarms) and the next move |
| `/swarm [goal]` | Open **Swarms** side-by-side or launch a cross-provider multi-agent Swarm |
| `/split [target\|off\|swap]` | Split the window side-by-side (`files`, `field`, `rl`, `cli`, `sandbox`, `swarms` or `sessions`) |
| `/vault [now\|all\|on\|off]` | Open **Trace Vault**, bundle a redacted `.zip` now, or toggle scheduled exports |
| `/recall [query]` | Search past conversations, with links back to the exact turn |
| `/perm [ask\|dev\|workspace\|full-auto\|full]` | Change the permission tier |
| `/mode [rush\|smart\|deep\|plan\|auto]` | Change how the agent works |
| `/checkpoint [note]` · `/rewind` | Save or rewind a git checkpoint |
| `/handoff [goal]` · `/new` | Start a fresh thread from a summary of this one |
| `/browser [url]` · `/claude` · `/codex` · `/pi` | Open the built-in browser, or Claude Code, Codex, or Pi in a terminal pane |

---

## Swarms

Recodeing offers two swarm modes described in [the Swarm guide](docs/SWARM_GUIDE.md):

1. **Interactive Multi-Agent Swarms (`/swarm` or the Swarms rail tab):** Launch a live Coordinator + specialist worker team with a public `@mention` board, reactive wakeups, isolated `share`/`branch` git worktrees, live tool streaming, visual **Captures**, an **Inspector** diff/merge drawer, and a live **Flow & Mentions Graph** with timeline playback (or **Load Live Demo Swarm** to try it offline).
2. **CLI Swarm Proposals (`--swarm`):** Send two read-only scouts over a filtered copy of the project (code + tests/risks), have a builder edit a separate copy, run an optional sandboxed check, and let a reviewer inspect the proposal before you plan and apply.

![Diagram of Recodeing v1.9 Interactive Multi-Agent Swarms (/swarm): Coordinator, public @mention board with reactive wakeups, parallel specialist workers in isolated git worktrees, and the Inspector Verify and Merge gate.](docs/assets/interactive-swarms.svg)

<details>
<summary><strong>CLI --swarm proposal pipeline diagram &amp; scripted recipes</strong></summary>

![A task branches to two read-only scouts, then passes to a builder, an optional check, a reviewer, and the person's decision.](docs/assets/orb-workflow.svg)

### Scripted offline examples (no model calls)

```sh
RECODE_CHECKOUT="$PWD"
RECODE_DEMO="$(mktemp -d)"
printf 'before\n' > "$RECODE_DEMO/hello.txt"
cd "$RECODE_DEMO"
"$RECODE_CHECKOUT/target/debug/recode" --no-save --gate workspace --swarm \
  --mock "$RECODE_CHECKOUT/examples/mock-swarm.json" \
  -x "Update hello.txt"
```

```sh
mkdir -p "$RECODE_DEMO/multi"
printf 'first and third\n' > "$RECODE_DEMO/multi/a.txt"
printf 'second\n' > "$RECODE_DEMO/multi/b.txt"
cd "$RECODE_DEMO/multi"
"$RECODE_CHECKOUT/target/debug/recode" --no-save --gate workspace \
  --mock "$RECODE_CHECKOUT/examples/mock-multifile-edit.json" -x "Update both files"
cat a.txt b.txt
```

### Local swarm and Linux plan/apply

```sh
recode --provider openai --model YOUR_OPENAI_MODEL --gate workspace --swarm --swarm-check "cargo test" -x "Fix the login bug"
recode --swarm-inspect /path/to/swarm-workspace
recode --swarm-plan /path/to/swarm-workspace --swarm-plan-json
```

### Durable goals in containers (`recode imorb`, Linux and Docker)

```sh
recode imorb plan examples/imorb-swarm.json
```

Starting a durable goal requires an explicit `--confirm-spend`. See the [workspace guide](docs/IMORB.md).

### More

- Pick skills with `--skill path/to/SKILL.md` or `--discover-skills` ([reference](docs/REFERENCE.md#selected-skills))
- Manage personal and reviewed project MCP servers with `recode mcp list` and `recode mcp inspect` ([MCP guide](docs/MCP_GUIDE.md))
- Script sessions with `-x --output-format stream-json` ([JSON reference](docs/REFERENCE.md#json-output-for-scripts))

</details>

---

## Git-native teams & Proof-first PRs

No tool-credit tax, no paywalled governance, and no proprietary team cloud required. One engineer commits guardrails and skills into Git; every teammate inherits them on `git pull` with SHA-256 trust protection:

```sh
# Commit hard spend caps, OS sandbox defaults, secret guards, and .agents/skills/ into Git
recode team init --max-usd 5 --gate dev --network deny
recode team status --json          # inspect active limits, held-back keys & SHA-256 review ID
recode team trust                  # explicitly approve hooks or elevated project settings

# Run checks, scan the diff for secrets, compute SHA-256 patch digest + real spend/cache %,
# and stamp a Verified Proof Receipt directly onto your GitHub PR (fails closed on errors):
recode proof --verify auto --pr
```

Combine with **`--pair opus+neon`** (**Second Ear** cross-model diff review) and optional self-hosted cloud (`bash scripts/cloud-setup.sh`) when you want 24/7 unattended execution from your phone. See [Git-Native Team Governance & Proof-First PRs](docs/TEAM_AND_PROOF.md).

---

## Benchmarks

> [!NOTE]
> **These numbers are rough.** The runs are from 2 December 2026, before the graders were checked against reference solutions ([#88](https://github.com/New1Direction/Recodeing/pull/88), [#91](https://github.com/New1Direction/Recodeing/pull/91)) and before the Codex runner fix ([#85](https://github.com/New1Direction/Recodeing/pull/85)). Six tasks were graded too loosely. They stay rough until a rerun; see [`RESULTS_V2.md`](RESULTS_V2.md).

![Visual summary chart of Recodeing's 62-task V2 benchmark efficiency (100% on regression floor with 44% fewer tokens, 59.87% on hard suite), 2.70x APFS CoW staging speed, and reproducible v1.9 recode bench -67.5% spend and 83.0% prompt-cache hit rate.](docs/assets/release-and-benchmarks.svg)

Evaluated on the frozen **62-task V2 suite** (`30` regression floor + `32` hard long-horizon / 50k-file / rollback / truncated-search tasks, `1,521` interleaved Sonnet trials with paired bootstrap 95% CIs) alongside external CLI baselines. Full methodology, confidence intervals, and caveats live in [`RESULTS_V2.md`](RESULTS_V2.md) and [`RESULTS.md`](RESULTS.md).

| Benchmark / Metric | Recodeing | External CLI Reference | Notes |
| --- | --- | --- | --- |
| **30-Task Regression Floor (`sonnet`)** | **100.0%** (`baseline`, `52.8k` tok, `22.26s`) · **97.97%** (`p2_dryrun`) | `claude_code` **100.0%** (`95.1k` tok, `22.90s`) · `codex_cli` `76.71%*` | `recode baseline` used **44% fewer tokens** than `claude_code` |
| **32-Task Hard Suite (`sonnet`)** | **59.87%** (`p2_dryrun`, `pass^5` **43.75%**) | `claude_code` **57.59%** (`pass^5` **43.75%**) | 0/1,521 turn-cap hits across `--max-requests 60` |
| **VM Sandbox Staging (`node`, 57k files)** | **12.32 s** (APFS `clonefile` CoW) | `33.30 s` (`cp -R`) | **2.70× faster**, O(1) copy-on-write storage |

<sub>\*See [`RESULTS_V2.md`](RESULTS_V2.md) for runner caveats (`codex_cli` `0/24` mid-task mutation hook, `codex_cli` `0/25` rollback hook, and `baseline` vs `head` trade-offs prior to recent search/checkpoint fixes).</sub>

### Reproducible Harness Cost & Cache Benchmark (`recode bench`)

Every developer can reproduce Recodeing's harness efficiency locally in ~1 second (zero API spend) or live against their own model with `recode bench`:

```sh
recode bench --offline --price-as claude-sonnet-5-5 --markdown
recode bench --provider deepseek --model deepseek-flash --max-usd 1.0 --markdown
```

| Metric (`3/3` on-disk graded multi-file tasks) | Naive Loop | Recodeing Stack | Delta |
| --- | ---: | ---: | ---: |
| **Total Input Tokens** (`offline_prefix_simulated`) | 489,868 | 323,045 | **-34.1%** |
| **Prompt Cache Hit Rate** (64-tok LCP blocks) | 60.4% | 83.0% | **+22.6 pp** |
| **Mid-Turn Cache Busts** (`effort` prefix drift) | 7 | 0 | **-7** |
| **Tool Output Context Bytes** | 370,473 B | 272,522 B | **-26.4%** |
| **Projected Spend (`claude-sonnet-5-5` / `opus-5-5` / `deepseek-flash`)** | `$0.5186` / `$1.0372` / `$0.0604` | `$0.1685` / `$0.3370` / `$0.0186` | **-67.5% / -67.5% / -69.2%** |

<sub>See [Reproducible Cost & Token-Efficiency Benchmarks](docs/BENCHMARKS.md) for methodology, receipt SHA-256 digests, and offline-vs-live limits.</sub>

---

## Documentation

Browse the searchable [**Recodeing Documentation Site**](https://new1direction.github.io/Recodeing/docs/) — or jump directly to a guide below:

| Category | Guides |
| --- | --- |
| **Start Here** | [**2-Minute Quickstart**](docs/TRY_IT.md) · [**Use a Claude Plan**](docs/CLAUDE_AGENT.md) · [**Use a ChatGPT Plan**](docs/CHATGPT_PLAN.md) · [**Use a Gemini Plan**](docs/GEMINI_AGENT.md) · [**Recodeing, Explained**](docs/EXPLAINED.md) · [**FAQ**](docs/FAQ.md) · [**Changelog (v1.9.0)**](CHANGELOG.md) |
| **Studio, Cloud & Team** | [**App Studio, Cloud Orbs & Phone**](docs/STUDIO_AND_CLOUD.md) · [**Mac App & Live Dashboard**](docs/DASHBOARD.md) · [**Swarm Guide (`/swarm` & `--swarm`)**](docs/SWARM_GUIDE.md) · [**Background Bots**](docs/BOTS.md) · [**Self-Hosted Cloud Server**](docs/CLOUD.md) · [**Team Governance & Proof PRs**](docs/TEAM_AND_PROOF.md) |
| **CLI, Editors & Customization** | [**CLI Reference**](docs/REFERENCE.md) · [**ACP Editors (Zed & T3 Code)**](docs/ACP.md) · [**MCP Guide**](docs/MCP_GUIDE.md) · [**Unplugged Mode**](docs/UNPLUGGED.md) · [**Pressings**](docs/PRESSINGS.md) · [**Looks & Materials**](docs/MATERIALS.md) · [**Wallpapers**](docs/WALLPAPERS.md) · [**Themes & Mods**](docs/THEMES_AND_MODS.md) |
| **Safety, Benchmarks & Reference** | [**Safety & Boundaries**](docs/SAFETY.md) · [**Instant Sandbox (Wasm Linux)**](docs/SANDBOX.md) · [**Cost Benchmarks (`recode bench`)**](docs/BENCHMARKS.md) · [**Benchmarks (V2)**](RESULTS_V2.md) · [**Memory & Trace Vault**](docs/MEMORY_AND_VAULT.md) · [**Offline Demo & Build from Source**](docs/GETTING_STARTED.md) · [**Architecture**](docs/ARCHITECTURE.md) · [**Tool Contracts**](docs/TOOLS.md) · [**Decision Kernel**](docs/KERNEL.md) · [**Docs Hub**](docs/README.md) |

You can also run the documentation portal locally from [`docs-site/`](docs-site/README.md) or try the [offline interactive workflow simulator](docs/explorer.html).

---

## Safety and limits

- **Permissions matter.** The command line starts in `workspace` mode with commands in the sandbox and no network: it edits files and runs commands inside the project without asking, and asks before writing outside the project or running destructive or outward-facing commands; a one-shot run that cannot ask refuses those and ends with an error naming the flag to pass. Pass `--gate ask` to be asked before every change and command, `--gate free --booth off` to act without questions or the sandbox, as before v0.9.0, or `--full-auto` for sandboxed autonomy. `gate.mode` and `booth.mode` in your own settings file set your default. The dashboard starts at `Guarded · Ask`.
- **What the sandbox covers.** The booth limits writes and network. The project and temp folders stay writable, plus any folders you list in `booth.writable`. Commands have no network unless you pass `--booth-network loopback` (macOS only) or `allow`; see [the reference](docs/REFERENCE.md). With `--gate dev` and `--full-auto`, the file tools refuse known credential files (`.ssh`, `.aws`, `.env*` and others), and on macOS the booth also keeps the credential stores in your home folder unreadable to commands ([which ones](docs/SAFETY.md#permissions-are-separate-from-isolation)). Commands can still read a project's `.env` and key files, and on Linux any file you can. MCP servers are not confined.
- **Redaction is a second line, not a guarantee.** Known API keys, tokens, emails, IPs, and home paths are scrubbed before anything is stored, searched, written to memory, or exported. A secret in a format it doesn't know can get through.
- **Checks don't replace review.** Receipts and `--verify-before-done` run real syntax, build, and test checks. Read the diff or inspect worker branches before you merge or ship.
- **Pressings are local.** Links open only on this Mac for now. The gallery runs pages in a sandboxed frame; see [Pressings limits](docs/PRESSINGS.md#limits).
- **What the installer changes.** One line in your shell's startup file (`RECODE_NO_MODIFY_PATH=1` skips it) and, on a Mac, `~/Applications/Recodeing.app`, which it replaces. Checksums verify integrity against the release archives. The Mac app is signed ad hoc unless Apple Developer ID signing secrets are used; the installer's copy opens normally, and a copy downloaded from Releases in a browser needs **Open Anyway** once. Windows isn't supported.
- **No analytics telemetry.** Recodeing sends no analytics or crash reports. Interactive sessions run at most one cached daily bare `HEAD` check to `github.com/New1Direction/Recodeing/releases/latest` (no identifying headers; skipped in CI, non-TTY pipes, `--mock`, and `--demo`; disable with `RECODE_NO_UPDATE_CHECK=1` or `ui.check_updates = false`). It contacts only the model provider you choose, and external services only when you use a feature that needs them ([the full list](docs/SAFETY.md#no-telemetry)).
- **Benchmarks are one suite.** The numbers above are Sonnet runs on our own 62 tasks. See the caveats in [`RESULTS_V2.md`](RESULTS_V2.md).

See [`docs/SAFETY.md`](docs/SAFETY.md) and [`SECURITY.md`](SECURITY.md) for the full picture.

---

## License

Dual-licensed under the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT License](LICENSE-MIT), at your option. Adopted procedures under `orbd/agent/skills/` retain their own [MIT notice](orbd/agent/skills/LICENSE).

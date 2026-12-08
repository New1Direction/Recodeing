<div align="center">

# Recodeing

**A coding agent that works with any model, runs on your machine and shows its work.**

[![Release v1.5.1](https://img.shields.io/badge/Release-v1.5.1-10b981?style=flat-square)](https://github.com/New1Direction/Recodeing/releases/tag/v1.5.1)
[![Rust 1.92+](https://img.shields.io/badge/Rust-1.92%2B-orange?style=flat-square&logo=rust)](Cargo.toml)
[![Unsafe Forbidden](https://img.shields.io/badge/unsafe-denied-brightgreen?style=flat-square)](Cargo.toml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-blue?style=flat-square)](LICENSE-MIT)
[![V2 Evals](https://img.shields.io/badge/V2%20Evals-1%2C521%20Trials-blueviolet?style=flat-square)](RESULTS_V2.md)

[Install](#install) · [What's New in v1.5](#whats-new-in-v15) · [SOTA Orchestration](#sota-orchestration-opus-55--gemini-4-neon) · [Providers](#providers--subscriptions) · [Quickstart](#quickstart) · [Tour](#a-tour-of-the-app) · [Swarms](#swarms) · [Benchmarks](#benchmarks) · [Docs](#documentation)

<br/>

<img src="docs/assets/terminal-ui.png" alt="Recodeing's terminal UI in the Studio Black theme: the request to fix an off-by-one, the model's reasoning, a file read, a one-line patch shown as a diff, cargo test passing inside the sandbox, and the reply, above the prompt with the model, mode and gate on its border." width="100%">

<sub>The terminal UI (<code>recode</code>) fixing an off-by-one, with <code>cargo test</code> run inside the sandbox. Theme: Studio Black.</sub>

</div>

---

## What's New in v1.5

Recodeing **`v1.5.1`** brings together a local-first agent runtime, **1-click cross-model SOTA orchestration (Opus 5.5 + Gemini 4 Neon)**, all three major subscription bridges (**Claude plan**, **Gemini plan**, and **ChatGPT plan**), **Interactive Multi-Agent Swarms**, automatic **`Second Ear` diff audits**, and OS-sandboxed tool execution across Mac, Linux, TUI, and browser. New in `v1.5`: a redesigned terminal UI with the near-black **Studio Black** theme, and booth network access (`--booth-network deny|loopback|allow`) and extra writable folders (`booth.writable`) that now reach the sandbox. See [CHANGELOG.md](CHANGELOG.md) and [the v1.0 baseline release notes](docs/V1_RELEASE.md).

| Area | What you get |
| --- | --- |
| **SOTA Orchestration** | 1-click **Opus 5.5 + Gemini 4 Neon** and **Gemini 4 Neon + Opus 5.5** from the composer (`Smart ▾` popover or Model switcher), `--pair opus+neon\|neon+opus`, Plan → **`Execute on <partner>`** handoffs, and automatic **`Second Ear`** diff reviews ([orchestration flow](#sota-orchestration-opus-55--gemini-4-neon)). |
| **Models & Subscriptions** | Connect existing subscriptions with zero API keys (**Claude plan `claude-agent`**, **Gemini plan `gemini-agent`**, **ChatGPT plan `chatgpt`**) or API keys / local servers (Anthropic, OpenAI, Gemini, OpenRouter, Ollama, LM Studio). |
| **Interactive Swarms** | Run `/swarm <goal>` (or open **Swarms**) for cross-provider Coordinator + worker teams with a live `@mention` board, isolated Git worktrees, live `--partial-messages` streaming, **Verify & Merge** checks, visual Captures, and an animated Flow & Mentions Graph ([Swarm guide](docs/SWARM_GUIDE.md)). |
| **Skills, Sandbox & Receipts** | 7 on-demand portable `.agents/skills/*/SKILL.md` engineering skills, OS Seatbelt / Linux confinement (`--booth required`, with network off unless you pass `--booth-network`), `--gate dev`, `--no-push`, `--verify-before-done`, and verified per-turn receipts. |
| **Surfaces Everywhere** | Native Mac app (**Recodeing.app**), terminal UI (**`recode`**, redesigned in v1.5), loopback browser dashboard (`recode dashboard`), zero-install [Browser OS](https://new1direction.github.io/Recodeing/app/), ACP editor integration (`recode acp`), and VS Code & Neovim launchers. |
| **Memory, Vault & Telemetry** | Local Markdown memory (`/recall`), **Trace Vault** redacted `.zip` dataset exports (`/vault`), `recode top` spend/cache telemetry, Bots, Pressings, 12 Looks, 24 live wallpapers, and SHA-256 verified `recode update`. |

<details>
<summary><strong>Full feature overview</strong></summary>

- **Any model, any subscription.** Connect **Claude plan** (`claude auth login`), **Gemini plan** (`gemini` Google login), or **ChatGPT plan** (OAuth sign-in), or paste API keys into your `0600` lockbox or point at Ollama / LM Studio. CLI plan bridges isolate built-in CLI tools and strip API keys so billing always stays on the plan you selected.
- **Cross-model SOTA by default.** Pair **Claude Opus 5.5** and **Gemini 4 Neon** (with native `XHIGH` thinking, 1M context, and fallback escalation) using one click in the composer, `/pair` in chat or TUI, or `recode --pair opus+neon` on the CLI. When Lead and Helper differ, **`Second Ear`** automatically audits modified diffs after edits before finishing.
- **Runs on your machine.** Your history, memory, and published pages live locally. Replies index to plain Markdown for `/recall`, and **Trace Vault** exports scrubbed preference-pair `.zip` archives on demand or on schedule.
- **A real sandbox (`--booth`) and file permissions (`--gate`).** Commands run inside the OS sandbox (Seatbelt on macOS, confinement on Linux). `--gate dev` blocks `.ssh`, `.aws`, and `.env*` reads, `--no-push` blocks `git push`, and `--full-auto` turns all three on.
- **Shows its work.** Edits to Python, JavaScript, and Rust files get a syntax or build check as they land. With `--verify-before-done`, an agent that tries to finish with edits and no passing check is sent back once.
- **Work side by side & Swarms.** Split the window into chat plus Swarms, files, a browser, Bots, Pressings, or a terminal, or launch isolated **CLI Swarm Proposals** (`--swarm`).
- **Lean footprint & zero analytics.** Release binary trimmed from `67.5 MB` to `37 MB` (`-45%`), lazy wallpaper loading (`-57%` first-load dashboard JS), SHA-256 verified `recode update`, and zero analytics telemetry (`RECODE_NO_UPDATE_CHECK=1` to disable daily release version check).

</details>

---

## SOTA Orchestration (Opus 5.5 + Gemini 4 Neon)

![Diagram showing 1-click Opus 5.5 + Gemini 4 Neon composer selection, Lead and Partner execution through the Recodeing sandbox gate, Plan-to-Execute handoff, and automatic Second Ear diff audit.](docs/assets/sota-orchestration.svg)

Use two frontier models together so one builds, the partner executes helpers/escalation, and edits never ship without an adversarial check:

- **In the composer:** Open the `Smart ▾` Orchestrator menu or the bottom **Model switcher** dropdown (`SOTA Orchestration`) and click **Opus 5.5 + Gemini 4 Neon** or **Gemini 4 Neon + Opus 5.5**. If an account isn't connected yet, Recodeing opens **Models** directly with guided setup.
- **Plan → Execute cross-handoff:** Draft a plan on Opus 5.5 (or Neon), then click **`Execute on <partner>`** right on the approval bar — keeping the original planner as **`Second Ear`** reviewer.
- **From CLI or TUI:**
  ```sh
  recode --pair opus+neon          # Terminal UI with Lead + Helper + Second Ear wired automatically
  recode open --pair neon+opus     # Desktop app with Gemini 4 Neon leading and Opus 5.5 backing up
  ```
  `--pair` automatically uses your connected **Claude plan (`claude-agent`)** or **Gemini plan (`gemini-agent`)** whenever API keys aren't set. Run `/pair` inside dashboard chat or TUI anytime.

---

## Providers & Subscriptions

![Diagram showing Claude plan, Gemini plan, ChatGPT plan, direct cloud API keys, and local Ollama/LM Studio servers feeding into Recodeing's unified Provider layer, gate, sandbox, and UI surfaces.](docs/assets/auth-and-providers.svg)

| Account Type | Connection | How to Connect | Guide |
| --- | --- | --- | --- |
| **Claude plan** | `claude-agent` | Sign in with `claude auth login` → **Models → Connect Claude Code** | [CLAUDE_AGENT.md](docs/CLAUDE_AGENT.md) |
| **Gemini plan** | `gemini-agent` | Sign in with `gemini` (**Login with Google**) → **Models → Connect Gemini CLI** | [GEMINI_AGENT.md](docs/GEMINI_AGENT.md) |
| **ChatGPT plan** | `chatgpt` | **Models → Continue with ChatGPT** (official OAuth sign-in) | [CHATGPT_PLAN.md](docs/CHATGPT_PLAN.md) |
| **Cloud API Keys** | `anthropic`, `gemini`, `openai`, `openrouter` | `recode setup` or **Models** (`0600` local lockbox / env vars) | [TRY_IT.md](docs/TRY_IT.md) |
| **Local Servers** | `local` | Ollama (`11434`), LM Studio (`1234`), or `RECODE_LOCAL_CHAT_URL` | [TRY_IT.md](docs/TRY_IT.md) |

---

## Install

One command, for macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh
```

This installs `recode` into `~/.local/bin` (adding it to `PATH` in your shell startup file) and, on macOS, puts `Recodeing.app` in `~/Applications`. Every download is verified against its release SHA-256 checksum before installation. Releases also carry signed build provenance: `gh attestation verify <file> --repo New1Direction/Recodeing` shows the commit and workflow run that built a file ([more](docs/RELEASING.md#checking-a-download)).

Already installed? Upgrade both `recode` and `Recodeing.app` in place:

```sh
recode update          # upgrade CLI + Mac app to the latest release
recode update --check  # check without installing
```

<details>
<summary><strong>More install options: Homebrew, npx/bunx, environment settings, and source build</strong></summary>

### Installer settings

Put a setting before `sh`, for example `curl -fsSL … | RECODE_NO_APP=1 sh`.

| Setting | What it does |
| --- | --- |
| `RECODE_VERSION=v1.5.1` | Install that release instead of the latest. |
| `RECODE_INSTALL_DIR=~/bin` | Put `recode` in another folder. |
| `RECODE_NO_MODIFY_PATH=1` | Leave your shell's startup files alone. |
| `RECODE_NO_APP=1` | On a Mac, install only the command. |

### Launcher & Homebrew

```sh
npx recodeing --help                                 # Node wrapper (or `bunx recodeing --help`)
brew install --formula packaging/homebrew/recode.rb  # From a local checkout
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
recode setup               # connect API keys, subscription CLIs, or detect Ollama/LM Studio
recode open                # open the Recodeing desktop app (or `recode open --pair opus+neon`)
recode --pair opus+neon    # or launch terminal UI with Opus 5.5 + Gemini 4 Neon + Second Ear
recode --doctor            # check versions, credentials, CLI plans, and sandbox readiness
```

Want to look around with no API key first? Run `recode desktop --demo` (or `recode dashboard --demo`), or try the zero-install [Browser OS](https://new1direction.github.io/Recodeing/app/). See [Try it in five minutes](docs/TRY_IT.md).

The Mac app opens the same demo until you pick a project with **File › Open Project…** (`⌘O`), drag a folder onto its Dock icon, or run `recode open --project /path/to/repo` ([how](docs/DASHBOARD.md#the-mac-app)).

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

## A tour of the app

<div align="center">

[![The Recodeing Mac app cycling through live wallpapers and looks, plus the Bots, Pressings, and Files & Editor tabs.](docs/assets/demo.gif)](https://github.com/New1Direction/Recodeing/releases/download/v0.9.3/recodeing-demo.mp4)

<sub>The Mac app showing 12 looks, 24 live wallpapers, Bots, Pressings, and Files & Editor. Click to watch the 25-second film.</sub>

</div>

The dashboard runs on `127.0.0.1` only. The Mac app shows the same interface in its own window, including **Swarms**, **Bots**, **Pressings**, **Files**, **History**, **Browser**, **RL Studio**, and **Climb**.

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
<b>1-click SOTA pairing.</b> Switch between <b>Opus 5.5 + Gemini 4 Neon</b> or <b>Gemini 4 Neon + Opus 5.5</b> right from the composer with automatic <code>Second Ear</code> reviews.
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
| `/catch-up` · `/brief` | Summarize recent commits, modified files, and diffs with the `catch-up` / `pr-brief` skills |
| `/swarm [goal]` | Open **Swarms** side-by-side or launch a cross-provider multi-agent Swarm |
| `/split [target\|off\|swap]` | Split the window side-by-side (`swarms`, `files`, `field`, `bots`, `pressings`, etc.) |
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

![Diagram of Recodeing v1.4 Interactive Multi-Agent Swarms (/swarm): Coordinator, public @mention board with reactive wakeups, parallel specialist workers in isolated git worktrees, and the Inspector Verify and Merge gate.](docs/assets/interactive-swarms.svg)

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

## Benchmarks

![Visual summary chart of Recodeing's 62-task V2 benchmark efficiency (100% on regression floor with 44% fewer tokens, 59.87% on hard suite), 2.70x APFS CoW staging speed, and v1.0 to v1.4 binary/JS footprint reduction.](docs/assets/release-and-benchmarks.svg)

Evaluated on the frozen **62-task V2 suite** (`30` regression floor + `32` hard long-horizon / 50k-file / rollback / truncated-search tasks, `1,521` interleaved Sonnet trials with paired bootstrap 95% CIs) alongside external CLI baselines. Full methodology, confidence intervals, and caveats live in [`RESULTS_V2.md`](RESULTS_V2.md) and [`RESULTS.md`](RESULTS.md).

| Benchmark / Metric | Recodeing | External CLI Reference | Notes |
| --- | --- | --- | --- |
| **30-Task Regression Floor (`sonnet`)** | **100.0%** (`baseline`, `52.8k` tok, `22.26s`) · **97.97%** (`p2_dryrun`) | `claude_code` **100.0%** (`95.1k` tok, `22.90s`) · `codex_cli` `76.71%*` | `recode baseline` used **44% fewer tokens** than `claude_code` |
| **32-Task Hard Suite (`sonnet`)** | **59.87%** (`p2_dryrun`, `pass^5` **43.75%**) | `claude_code` **57.59%** (`pass^5` **43.75%**) | 0/1,521 turn-cap hits across `--max-requests 60` |
| **VM Sandbox Staging (`node`, 57k files)** | **12.32 s** (APFS `clonefile` CoW) | `33.30 s` (`cp -R`) | **2.70× faster**, O(1) copy-on-write storage |

These runs are from 2 December 2026, before the graders were checked against reference solutions ([#88](https://github.com/New1Direction/Recodeing/pull/88), [#91](https://github.com/New1Direction/Recodeing/pull/91)) and before the Codex runner fix ([#85](https://github.com/New1Direction/Recodeing/pull/85)). Treat them as rough until a rerun; see [`RESULTS_V2.md`](RESULTS_V2.md).

<sub>\*See [`RESULTS_V2.md`](RESULTS_V2.md) for runner caveats (`codex_cli` `0/24` mid-task mutation hook, `codex_cli` `0/25` rollback hook, and `baseline` vs `head` trade-offs prior to recent search/checkpoint fixes).</sub>

---

## Documentation

| Category | Guides |
| --- | --- |
| **Start Here** | [**Changelog (v1.5.1)**](CHANGELOG.md) · [**v1.0 Notes**](docs/V1_RELEASE.md) · [**Try it in 5 Minutes**](docs/TRY_IT.md) · [**Getting Started**](docs/GETTING_STARTED.md) · [**Explained**](docs/EXPLAINED.md) · [**FAQ**](docs/FAQ.md) |
| **Subscriptions & Plans** | [**Use a Claude plan (`claude-agent`)**](docs/CLAUDE_AGENT.md) · [**Use a Gemini plan (`gemini-agent`)**](docs/GEMINI_AGENT.md) · [**Use a ChatGPT plan**](docs/CHATGPT_PLAN.md) |
| **Multi-Agent & Workflows** | [**Swarm Guide (`/swarm` & `--swarm`)**](docs/SWARM_GUIDE.md) · [**Bots**](docs/BOTS.md) · [**Workspace Goals**](docs/IMORB.md) · [**MCP Guide**](docs/MCP_GUIDE.md) · [**ACP Editors**](docs/ACP.md) |
| **App & Customization** | [**Dashboard & Mac App**](docs/DASHBOARD.md) · [**Pressings**](docs/PRESSINGS.md) · [**Looks & Materials**](docs/MATERIALS.md) · [**Wallpapers**](docs/WALLPAPERS.md) · [**Themes & Mods**](docs/THEMES_AND_MODS.md) |
| **Operations & Benchmarks** | [**Safety & Boundaries**](docs/SAFETY.md) · [**Monitor & Worktrees (`recode top`)**](docs/MONITOR.md) · [**Harness Hygiene**](docs/HARNESS.md) · [**Memory & Trace Vault**](docs/MEMORY_AND_VAULT.md) · [**Uphill & Climb**](docs/UPHILL.md) · [**Benchmarks (V2)**](RESULTS_V2.md) |
| **Reference & Engineering** | [**CLI Reference**](docs/REFERENCE.md) · [**Architecture**](docs/ARCHITECTURE.md) · [**Tool Contracts**](docs/TOOLS.md) · [**QA TUI & `mcp serve`**](docs/AGENT_TUI.md) · [**Contributing**](docs/CONTRIBUTING.md) · [**Releasing**](docs/RELEASING.md) · [**Docs Index**](docs/README.md) |

You can also browse the [hosted Fumadocs site](https://new1direction.github.io/Recodeing/docs) (or run it locally from [docs-site](docs-site/README.md)), inspect the [offline interactive field guide](docs/explorer.html), or check [launch readiness](docs/LAUNCH_CHECKLIST.md).

---

## Safety and limits

- **Permissions matter.** The command line starts in `ask` mode with commands in the sandbox: it asks before changes and commands, and a one-shot run that cannot ask refuses them and ends with an error naming the flag to pass. Pass `--gate workspace` to work inside the project without asking, `--gate free --booth off` to act without questions or the sandbox, as before v0.9.0, or `--full-auto` for sandboxed autonomy. `gate.mode` and `booth.mode` in your own settings file set your default. The dashboard starts at `Guarded · Ask`.
- **What the sandbox covers.** The booth limits writes and network, not reads. The project and temp folders stay writable, plus any folders you list in `booth.writable`. Commands have no network unless you pass `--booth-network loopback` (macOS only) or `allow`; see [the reference](docs/REFERENCE.md). `--gate dev` and `--full-auto` also refuse reads of known credential folders (`.ssh`, `.aws`, `.env*`, and others). MCP servers are not confined.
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

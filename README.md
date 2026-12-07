<div align="center">

# Recodeing

**A coding agent that works with any model, runs on your machine and shows its work.**

[![Rust 1.92+](https://img.shields.io/badge/Rust-1.92%2B-orange?style=flat-square&logo=rust)](Cargo.toml)
[![Unsafe Forbidden](https://img.shields.io/badge/unsafe-denied-brightgreen?style=flat-square)](Cargo.toml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-blue?style=flat-square)](LICENSE-MIT)
[![V2 Evals](https://img.shields.io/badge/V2%20Evals-1%2C521%20Trials-blueviolet?style=flat-square)](RESULTS_V2.md)

[Install](#install) · [What you get](#what-you-get) · [Quickstart](#quickstart) · [Tour](#a-tour-of-the-app) · [Benchmarks](#benchmarks) · [Docs](#documentation)

<br/>

[![The Recodeing Mac app cycling through live wallpapers and looks, plus the Bots, Pressings, and Files & Editor tabs.](docs/assets/demo.gif)](https://github.com/New1Direction/Recodeing/releases/download/v0.9.3/recodeing-demo.mp4)

<sub>The Mac app showing 12 looks, 24 live wallpapers, Bots, Pressings, and Files & Editor. Click to watch the 25-second film.</sub>

</div>

---

## What you get

- **Any model.** Claude, OpenAI, Gemini, OpenRouter or a local OpenAI-compatible server. You can also sign in with a ChatGPT plan, or use a Claude plan through Claude Code.
- **Runs on your machine.** Your history, memory and published pages live on your own computer. Conversations are never thrown away. Each reply is written to plain Markdown that `/recall` searches and that you can sync between machines. Exportable archives (**Trace Vault**) pack your redacted work into dataset `.zip` files, now or on a schedule you turn on.
- **A real sandbox (`--booth`) and file permissions (`--gate`).** By default, commands run inside the OS sandbox (Seatbelt on macOS, confinement on Linux), which limits writes and network. If it cannot start, the command does not run and the error names `--booth off`. `--gate dev` refuses reads of `.ssh`, `.aws` and `.env*`, and `--no-push` blocks `git push`. `--full-auto` turns all three on.
- **Shows its work.** Edits to Python, JavaScript and Rust files get a syntax or build check as they land. With `--verify-before-done`, an agent that tries to finish with edits and no passing check is sent back once. Every finished turn gets a receipt saying whether a check ran and passed.
- **Work side by side & Swarms.** Run tasks in separate git worktrees, split the window into chat plus files, a browser or a terminal, or launch **Multi-Agent Swarms** (`/swarm`) with a public `@mention` board, isolated worker worktrees, diff/merge inspector, and an animated Flow & Mentions Graph ([Swarm guide](docs/SWARM_GUIDE.md)).
- **Bots.** Persistent coding agents that watch a project, hand isolated tasks to workers, verify their changes, and queue pull requests or decisions for your review ([Bots guide](docs/BOTS.md)).
- **MCP.** Give the agent tools from MCP servers you choose. `recode mcp list` and `recode mcp inspect` manage personal and reviewed project servers ([MCP guide](docs/MCP_GUIDE.md)).
- **Published pages (Pressings).** Agents publish pages for you: a report, a chart, a small tool. Every version is kept, and the gallery opens inside the app. Claude Code, Codex and other MCP agents publish through `recode press mcp`.
- **Desktop app or terminal.** Use the **Recodeing** Mac app for a graphical window, or run **`recode`** in your terminal — both are the same tool and share your saved history. Includes automatic update notices (`recode update` / `recode update --check`), live spend and cache telemetry (`recode top`), a browser dashboard (`recode dashboard`), scriptable JSON output, and ACP editors such as Zed and T3 Code via `recode acp` ([ACP](docs/ACP.md)).
- **Live UI.** Point the dashboard or the Mac app at a checkout and the page loads from disk, so a change to Recodeing's own page shows on the next reload. No rebuild.
- **Themes and wallpapers (Looks).** 12 presets that set the theme, font, glass and one of 24 live wallpapers in one click. Adjust any part, or ⌥-click the page to restyle it.

![Four of the 12 looks: Event Horizon, Koi Pond, Northern Lights and Night Surf.](docs/assets/looks.jpg)

<sub>Four of the 12 looks: Event Horizon, Koi Pond, Northern Lights and Night Surf.</sub>

---

## Install

One command, for macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh
```

It puts `recode` in `~/.local/bin` and adds that folder to PATH in your shell's startup file. On a Mac it also puts `Recodeing.app` in `~/Applications`. Every download is checked against its SHA-256 checksum before anything is installed.

The Mac app is called **Recodeing** and the terminal command is **`recode`** — they are the same tool and share your history and settings. Open a new terminal and start:

```sh
recode setup    # connect a model (or skip to try the offline demo)
recode open     # open the Recodeing desktop app
recode          # or start right in your terminal
```

Want to look around with no model first? Run `recode desktop --demo` (or `recode dashboard --demo`), or [try the browser version](https://new1direction.github.io/Recodeing/app/) with a sample project and nothing to install.

The Mac app opens the same demo until you pick a project with **File › Open Project…** (`⌘O`), drag a folder onto its Dock icon, or run `recode open --project /path/to/repo`; see [the Mac app](docs/DASHBOARD.md#the-mac-app). The copy the install command puts in `~/Applications` opens without a macOS warning. The app is not notarized by Apple, so a copy you download from the Releases page in a browser is blocked the first time: try to open it, then choose **Open Anyway** in System Settings, Privacy & Security.

New here? [Try it in five minutes](docs/TRY_IT.md): the demo, a model, one real task, then a one-minute [feedback form](https://github.com/New1Direction/Recodeing/issues/new?template=first-run.yml).

<details>
<summary>Installer settings</summary>

Put a setting before `sh`, for example `curl -fsSL … | RECODE_NO_APP=1 sh`.

| Setting | What it does |
| --- | --- |
| `RECODE_VERSION=v0.9.8` | Install that release instead of the latest. |
| `RECODE_INSTALL_DIR=~/bin` | Put `recode` in another folder. |
| `RECODE_NO_MODIFY_PATH=1` | Leave your shell's startup files alone. |
| `RECODE_NO_APP=1` | On a Mac, install only the command. |

</details>

### Build from Source

Requires **Rust 1.92+**, Cargo, and a C/C++ toolchain:

```sh
git clone https://github.com/New1Direction/Recodeing.git
cd Recodeing
cargo build --release -p recode --bin recode
./target/release/recode --doctor
```

The Mac app is built with `scripts/build-macos-app.sh`; see [the Mac app](docs/DASHBOARD.md#the-mac-app).

---

## Quickstart

```sh
recode setup     # connect a provider or detect local models (Ollama / LM Studio)
recode open      # open the Recodeing desktop app (or `recode open --project .`)
recode           # or start the terminal UI in the current project
recode --doctor  # check versions, credentials, and sandbox readiness
recode update    # update both the `recode` CLI and Recodeing.app together
```

<details>
<summary><strong>Power-user CLI recipes</strong></summary>

```sh
# A safe daily driver: OS sandbox, dev command list, secrets unreadable, no git push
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

# The dashboard for a project in your browser
recode dashboard --project /path/to/repo --gate dev --booth required
```

</details>

---

## A tour of the app

The dashboard runs on `127.0.0.1` only. The Mac app shows the same page in its own window.

<table>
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
| `/vault [now\|all\|on\|off]` | Open **Trace Vault**, bundle a redacted `.zip` now, or turn the schedule on or off |
| `/recall [query]` | Search past conversations, with links back to the exact turn |
| `/perm [ask\|dev\|workspace\|full-auto\|full]` | Change the permission tier |
| `/mode [rush\|smart\|deep\|plan\|auto]` | Change how the agent works |
| `/checkpoint [note]` · `/rewind` | Save or rewind a git checkpoint |
| `/handoff [goal]` · `/new` | Start a fresh thread from a summary of this one |
| `/browser [url]` · `/claude` · `/codex` · `/pi` | Open the built-in browser, or Claude Code, Codex or Pi in a terminal pane |

---

## Benchmarks

Evaluated on the frozen **62-task V2 suite** (`30` regression floor + `32` hard long-horizon / 50k-file / rollback / truncated-search tasks, `1,521` interleaved Sonnet trials with paired bootstrap 95% CIs) alongside external CLI baselines. Full methodology, confidence intervals, and caveats live in [`RESULTS_V2.md`](RESULTS_V2.md) and [`RESULTS.md`](RESULTS.md).

| Benchmark / Metric | Recodeing | External CLI Reference | Notes |
| --- | --- | --- | --- |
| **30-Task Regression Floor (`sonnet`)** | **100.0%** (`baseline`, `52.8k` tok, `22.26s`) · **97.97%** (`p2_dryrun`) | `claude_code` **100.0%** (`95.1k` tok, `22.90s`) · `codex_cli` `76.71%*` | `recode baseline` used **44% fewer tokens** than `claude_code` |
| **32-Task Hard Suite (`sonnet`)** | **59.87%** (`p2_dryrun`, `pass^5` **43.75%**) | `claude_code` **57.59%** (`pass^5` **43.75%**) | 0/1,521 turn-cap hits across `--max-requests 60` |
| **VM Sandbox Staging (`node`, 57k files)** | **12.32 s** (APFS `clonefile` CoW) | `33.30 s` (`cp -R`) | **2.70× faster**, O(1) copy-on-write storage |

These runs are from 2 December 2026, before the graders were checked against reference solutions ([#88](https://github.com/New1Direction/Recodeing/pull/88), [#91](https://github.com/New1Direction/Recodeing/pull/91)) and before the Codex runner fix ([#85](https://github.com/New1Direction/Recodeing/pull/85)). Treat them as rough until a rerun; see [`RESULTS_V2.md`](RESULTS_V2.md).

<sub>\*See [`RESULTS_V2.md`](RESULTS_V2.md) for runner caveats (`codex_cli` `0/24` mid-task mutation hook, `codex_cli` `0/25` rollback hook, and `baseline` vs `head` trade-offs prior to recent search/checkpoint fixes).</sub>

---

## Swarms

![A task branches to two read-only scouts, then passes to a builder, an optional check, a reviewer, and the person's decision.](docs/assets/orb-workflow.svg)

For a risky change, `--swarm` sends two read-only scouts over a filtered copy of the project, one for the code and one for tests and risks. A builder works in a separate copy, an optional check runs in a sandbox or VM, and a reviewer reads the result. You get a diff and an apply plan to accept or drop.

<details>
<summary><strong>More CLI workflows: scripted runs, durable goals, JSON, MCP</strong></summary>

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

## Documentation

| Guide | What it covers |
| --- | --- |
| [**Getting Started**](docs/GETTING_STARTED.md) · [**Explained**](docs/EXPLAINED.md) | Install, providers, permissions, and a plain-English tour |
| [**Dashboard and Mac app**](docs/DASHBOARD.md) | The dashboard, the Mac app, live UI, VS Code and Neovim launchers, Climb |
| [**Pressings**](docs/PRESSINGS.md) | Pages agents publish, the gallery, and the MCP tools for other agents |
| [**Looks and materials**](docs/MATERIALS.md) · [**Wallpapers**](docs/WALLPAPERS.md) · [**Themes and mods**](docs/THEMES_AND_MODS.md) | Presets, glass, hover, Pick and Set, the 24 wallpapers, and custom themes |
| [**Monitor, Worktrees & Omarchy**](docs/MONITOR.md) | `recode top` live dashboard, Waybar `--bar` status, Omarchy themes, and worktree pruning |
| [**Split-screen QA TUI & `mcp serve`**](docs/AGENT_TUI.md) | Side-by-side Markdown QA checklist pane, `checklist_update` tools, and `recode mcp serve` (`snapshot`/`act`/`find`/`cell`) |
| [**Harness hygiene & config sync**](docs/HARNESS.md) | 6 KB output cap with auto-pruned logs, giant-dump blocker, and `recode config` Git sync |
| [**Memory, receipts and Trace Vault**](docs/MEMORY_AND_VAULT.md) | Markdown memory, compaction without a model, checkpoints, and dataset archives |
| [**Swarm guide**](docs/SWARM_GUIDE.md) · [**Workspace goals**](docs/IMORB.md) · [**Bots**](docs/BOTS.md) | Multi-agent work, durable goals in containers, and long-running bots (behind a flag) |
| [**Safety**](docs/SAFETY.md) · [**CLI reference**](docs/REFERENCE.md) | Sandboxing, redaction, limits, and every flag |
| [**Benchmarks (V2)**](RESULTS_V2.md) · [**V1 log**](RESULTS.md) · [**Uphill scores**](docs/UPHILL.md) | The 1,521-trial suite, its caveats, and the scores Recodeing keeps on itself |
| [**Architecture**](docs/ARCHITECTURE.md) · [**Tools**](docs/TOOLS.md) · [**Docs index**](docs/README.md) | Crate boundaries, tool specs, MCP setup, and contributing |

There is also a local [Fumadocs site](docs-site/README.md) (`cd docs-site && npm ci && npm run dev`) and an offline [interactive field guide](docs/explorer.html).

---

## Safety and limits

- **Permissions matter.** The command line starts in `ask` mode with commands in the sandbox: it asks before changes and commands, and a one-shot run that cannot ask refuses them and ends with an error naming the flag to pass. Pass `--gate workspace` to work inside the project without asking, `--gate free --booth off` to act without questions or the sandbox, as before v0.9.0, or `--full-auto` for sandboxed autonomy. `gate.mode` and `booth.mode` in your own settings file set your default. The dashboard starts at `Guarded · Ask`.
- **What the sandbox covers.** The booth limits writes and network, not reads, and the project and temp folders stay writable. `--gate dev` and `--full-auto` also refuse reads of known credential folders (`.ssh`, `.aws`, `.env*` and others). MCP servers are not confined.
- **Redaction is a second line, not a guarantee.** Known API keys, tokens, emails, IPs and home paths are scrubbed before anything is stored, searched, written to memory or exported. A secret in a format it doesn't know can get through.
- **Checks don't replace review.** Receipts and `--verify-before-done` run real syntax, build and test checks. Read the diff before you merge or ship.
- **Pressings are local.** Links open only on this Mac for now. The gallery runs pages in a sandboxed frame; see the [Pressings limits](docs/PRESSINGS.md#limits).
- **What the installer changes.** One line in your shell's startup file (`RECODE_NO_MODIFY_PATH=1` skips it) and, on a Mac, `~/Applications/Recodeing.app`, which it replaces. The checksums come from the same GitHub release as the files, so they catch a broken download, not a tampered release. The Mac app is signed ad hoc, not notarized by Apple; the installer's copy opens normally, and a copy downloaded in a browser needs **Open Anyway** once. Windows isn't supported.
- **No analytics telemetry.** Recodeing sends no analytics or crash reports. Interactive sessions run at most one cached daily bare `HEAD` check to `github.com/New1Direction/Recodeing/releases/latest` (no identifying headers; skipped in CI, non-TTY pipes, `--mock`, and `--demo`; disable with `RECODE_NO_UPDATE_CHECK=1` or `ui.check_updates = false`). It contacts only the model provider you choose, and external services only when you use a feature that needs them. [The full list](docs/SAFETY.md#no-telemetry).
- **Benchmarks are one suite.** The numbers above are Sonnet runs on our own 62 tasks. See the caveats in [`RESULTS_V2.md`](RESULTS_V2.md).

See [`docs/SAFETY.md`](docs/SAFETY.md) and [`SECURITY.md`](SECURITY.md) for the full picture.

---

## License

Dual-licensed under the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT License](LICENSE-MIT), at your option. Adopted procedures under `orbd/agent/skills/` retain their own [MIT notice](orbd/agent/skills/LICENSE).

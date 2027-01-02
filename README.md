<div align="center">

# Recodeing

**Give your coding agent a task and walk away.**

Open-source Rust coding agent for macOS and Linux. Its commands run in your operating system's sandbox with the network off, it can't push to your remote, and a spend ceiling you set holds back any request that would pass it. Use the Claude, ChatGPT or Gemini plan you already pay for, an API key, or a local model.

[![Release v1.40.0](https://img.shields.io/badge/Release-v1.40.0-10b981?style=flat-square)](https://github.com/New1Direction/Recodeing/releases/tag/v1.40.0)
[![Rust 1.92+](https://img.shields.io/badge/Rust-1.92%2B-orange?style=flat-square&logo=rust)](Cargo.toml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-blue?style=flat-square)](LICENSE-MIT)

</div>

```sh
curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh
# or install the CLI with Homebrew (macOS & Linux):
brew install New1Direction/tap/recode
```

<img src="docs/assets/readme-hero.webp" alt="A pier at night in the rain. Recodeing-chan, a small figure in a hood with cat ears, sits under a clear umbrella on top of a big screen. Behind them stands a lit phone booth with the name recodeing. The screen shows Recodeing's terminal: the request to add a retry limit to an upload queue, the files the agent read and edited, and its answer that all 5 tests pass." width="100%">

<sub>Recodeing-chan keeps watch while you're away. The terminal is a real recording: the edits and the sandboxed <code>cargo test</code> ran, the model's words were scripted.</sub>

[Leave it running](#leave-it-running) · [Install](#install) · [Models](#models-and-plans) · [Swarms](#swarms) · [Benchmarks](#benchmarks) · [Docs](#documentation) · [Website](https://new1direction.github.io/Recodeing/)

---

## Project coordinator

Open `recode dashboard --project .` to delegate a goal, review decisions and monitor pull requests from the [project board](docs/PROJECT_BOARD.md).

**Limits** — The local board opens by default on fresh live links. Remote agents and opt-in external drivers have separate safety policies.

## Leave it running

```sh
cd your-project
recode --full-auto -p "make the failing tests pass"
```

`--full-auto` lets the agent edit files and run commands without asking, inside these limits:

| Limit | What it means |
| --- | --- |
| **Commands run in the OS sandbox** | Seatbelt on macOS, Landlock and seccomp on Linux. A command can write only in the project, the temp folder and folders you list in `booth.writable`. That includes the project's `.git`, so a command can commit; on macOS git's hooks and settings stay read-only and no command can make a repository of its own, in the project or in the temp folder, and on Linux the sandbox can't protect them. If the sandbox can't be applied, the command does not run. A command that needs more can ask to run outside it, and does only if you approve that call ([leaving the sandbox](docs/SAFETY.md#leaving-the-sandbox)). |
| **No network** | Commands get no network unless you pass `--booth-network loopback` (macOS) or `--booth-network allow`, set `booth.network`, [allow it for the folder](docs/SAFETY.md#the-network-of-a-folder), or approve a command to run outside the sandbox. |
| **Credential stores unreadable** | On macOS, commands can't read `~/.ssh`, `~/.aws`, `~/.config/gh`, Recodeing's saved keys and the other credential stores in your home folder. The file tools also refuse a project's `.env*` and key files, but a script can still read those. On Linux the sandbox can't hide a file at all, and with `--booth-network allow` a command can reach the keychain and your ssh agent ([details](docs/SAFETY.md#permissions-are-separate-from-isolation)). |
| **No push** | `git push` is blocked, so nothing leaves your machine until you have looked at it. |
| **A spend ceiling** | Set `limits.max_cost_micro_usd` and a request is sent only when the most it could cost still fits, with what the run has spent and what its other requests in flight could cost. The rule that decides is model-checked with Kani ([the claims and their evidence](docs/KERNEL.md)). |
| **A history the model can't rewrite** | Every message goes into Recodeing's history with the model's tool calls and their results, and the database refuses to change or delete a stored message. Run records and token and cost totals are ordinary rows that are updated as a run goes on. The history is not tamper-evident: you can still edit the file, and so could a command run with `--booth off`. |

Without `--full-auto`, Recodeing asks before each edit and command, and commands still run in the sandbox. The sandbox does not limit reads, and MCP servers run outside it; see [Safety and limits](#safety-and-limits).

These limits are the command line's. The Mac app's newer features keep fewer of them: see [Also in this repository](#also-in-this-repository).

### Live Walk-Away proof (`v1.32.0`)

Unscripted run on `recode 1.32.0` (`claude-sonnet-5-5`, macOS Seatbelt): `--max-cost 0.10` stops pre-flight at `0` requests; `--full-auto --max-cost 2.00` fixes two bugs to `3/3` passing tests for `$0.0296` while blocking `.env`, `curl https://example.com`, and `git push`; `recode proof --verify auto` prints the verified diff/test/spend receipt; and `recode undo` / `recode redo` rolls the turn back and re-applies it ([reproduce this run & full receipt](docs/WALKAWAY_PROOF.md)).

<img src="docs/assets/walkaway-proof.gif" alt="Live terminal recording of Recodeing v1.32.0 enforcing a pre-flight spend ceiling, fixing a rate-limiter bug offline in Seatbelt while blocking .env, curl, and git push, printing a verified proof receipt, and rolling back and restoring the turn with recode undo and recode redo." width="100%">

### Built-in skills

```sh
recode -p "/research which of these three queues loses messages on restart? cite the source"
```

| Skill | What it does |
| --- | --- |
| `/research` | Reads in parallel and keeps a claim only if the program finds its quote in the source |
| `/design` | Builds pages and opens them at desktop and phone size to look at them and measure them |
| `/visualize` | Draws charts and diagrams from your data, so the marks match the numbers |
| `/cinematic` | Builds layered scroll stories, with pictures from Gemini if you have a key and drawn ones if not |
| `/autoresearch` | Runs experiments against a score and keeps only what beats the noise |
| `/investigate-mistakes` | Finds what you reported as wrong more than once, says why, and proposes the smallest fix |

For design, charts and scroll stories you can also just ask: a request that fits is matched. `/research` and `/autoresearch` cost more, and `/investigate-mistakes` reads your notes, so these run only when you type them; Recodeing tells you when a request fits. Until one is used, all six together add about 1,000 characters to a request. Turn them off with `"riffs": {"builtin": false}`. How they work, and where they fall short, is in [Built-in skills](docs/RIFFS.md).

### Unplugged

```sh
recode --unplugged --full-auto -p "make the failing tests pass"
```

`--unplugged` leaves the decisions to the model and keeps the limits above: a short prompt that describes the runtime and sets no rules, one tool (`execute_command`), a meter line after each step (context, tokens, cost against your ceiling, time), and the model's own context as a file it can edit. Built for frontier models; not benchmarked yet. See [UNPLUGGED.md](docs/UNPLUGGED.md).

---

## Install

The `curl` command at the top installs `recode` into `~/.local/bin` and, on a Mac, `Recodeing.app` into `~/Applications`. Or install the CLI directly with Homebrew (`brew install New1Direction/tap/recode`). Each archive is checked against its release SHA-256 checksum and carries signed GitHub build provenance (`gh attestation verify <file> --repo New1Direction/Recodeing`; [details](docs/RELEASING.md#checking-a-download)).

```sh
cd your-project
recode                  # uses the Claude, ChatGPT or Gemini plan you are signed in to
recode open             # the Mac app, on this project
recode update           # upgrade the command and the app in place
```

Then follow the [quickstart](docs/TRY_IT.md).

**Limits:** macOS and Linux only. There is no Windows build; `install.ps1` puts the Linux build inside WSL2 and has not been run on Windows in CI. The Mac app is signed ad hoc, not notarized. The npm package is not published yet.

<details>
<summary><strong>Installer settings, the editor extension, local models, and building from source</strong></summary>

### Installer settings

Pass environment variables before `sh` (for example `curl -fsSL … | RECODE_NO_APP=1 sh`):

| Setting | What it does |
| --- | --- |
| `RECODE_VERSION=v1.40.0` | Install an exact release tag instead of latest. |
| `RECODE_INSTALL_DIR=~/bin` | Install `recode` into a custom directory. |
| `RECODE_NO_MODIFY_PATH=1` | Do not edit shell startup files. |
| `RECODE_NO_APP=1` | On macOS, install only the `recode` CLI binary. |

### VS Code, Cursor and Windsurf

Build the extension from a checkout and install it:

```sh
python3 scripts/package_vscode.py && code --install-extension integrations/vscode/dist/recodeing-1.40.0.vsix
```

### Local models (Ollama / LM Studio)

```sh
OLLAMA_CONTEXT_LENGTH=32768 ollama serve
ollama pull qwen3:8b
recode --provider local --model qwen3:8b
```

### Build from Source

Requires **Rust 1.92+**, Cargo, and a C/C++ toolchain:

```sh
git clone https://github.com/New1Direction/Recodeing.git
cd Recodeing
cargo build --release -p recode --bin recode
./target/release/recode --doctor
```

Build the macOS app bundle with `scripts/build-macos-app.sh` ([guide](docs/DASHBOARD.md#the-mac-app)).

</details>

---

## Models and plans

![Diagram showing Claude plan, Gemini plan, ChatGPT plan, direct cloud API keys, and local Ollama/LM Studio servers feeding into Recodeing's unified Provider layer, gate, sandbox, and UI surfaces.](docs/assets/auth-and-providers.svg)

| Account Type | Provider ID | Setup | Guide |
| --- | --- | --- | --- |
| **Claude plan** | `claude-agent` | `claude auth login` → auto-detected (or **Models → Connect Claude Code**) | [CLAUDE_AGENT.md](docs/CLAUDE_AGENT.md) |
| **Gemini plan** | `gemini-agent` | `gemini` Google login → auto-detected (or **Models → Connect Gemini CLI**) | [GEMINI_AGENT.md](docs/GEMINI_AGENT.md) |
| **ChatGPT plan** | `chatgpt` | **Models → Continue with ChatGPT** (official OAuth sign-in) | [CHATGPT_PLAN.md](docs/CHATGPT_PLAN.md) |
| **Cloud API Keys** | `anthropic`, `gemini`, `openai`, `openrouter`, `deepseek` | `recode setup` or **Models** (`0600` local lockbox / env vars) | [TRY_IT.md](docs/TRY_IT.md) |
| **Local Servers** | `local` | Ollama (`:11434`), LM Studio (`:1234`), or `RECODE_LOCAL_CHAT_URL` (`>=32k` context) | [TRY_IT.md](docs/TRY_IT.md#a-local-model) |

### One task for up to a day (GPT-6.3 Astra)

```sh
recode --full-auto --provider openai --model gpt-6.3-astra --effort persistent --max-cost 20 \
  -p "Move the billing code to the new API and make every test pass."
```

In its persistent mode, GPT-6.3 Astra decides itself how long it works on your task, up to 24 hours. In the app it is **Persistent** in the effort menu. It works with an OpenAI API key, and with a ChatGPT plan (`--provider chatgpt`) when OpenAI's [Codex](https://github.com/openai/codex) program is on your computer and signed in: OpenAI has this mode on a plan only in its own programs, so Recodeing sends these requests through Codex, with Recodeing's own tools and sandbox.

**Limits:** It can cost much more than the other efforts, and it is a beta at OpenAI. It waits while there is no connection for its next request, but with an API key a connection that drops in the middle of a reply ends the turn, and your next message goes on from there. With a ChatGPT plan it was tried for real with one small task and a short chat, with an API key only against a local stand-in so far ([how it works](docs/PERSISTENT_MODE.md)).

## Two models at once (Opus 5.6 + Gemini 4 Neon)

![Diagram showing Opus 5.6 + Gemini 4 Neon picked in the composer, Lead and Partner working through the Recodeing sandbox and gate, the Plan-to-Execute handoff, and the Second Ear diff review.](docs/assets/sota-orchestration.svg)

Pair two frontier providers so one leads, the partner assists or takes over on failure, and **`Second Ear`** audits the git diff before the turn completes:

```sh
recode --pair opus+neon          # Claude Opus 5.6 leads + Gemini 4 Neon Second Ear
recode open --pair neon+opus     # Desktop app with Gemini 4 Neon leading + Opus 5.6 Second Ear
```

## Swarms

Coordinate multi-agent teams across isolated Git worktrees ([Swarm guide](docs/SWARM_GUIDE.md)):

1. **Interactive Multi-Agent Swarms (`/swarm` or Swarms tab):** Live Coordinator + specialist workers across providers (`claude-agent`, `gemini-agent`, `chatgpt`, API keys), public `@mention` board with zero-polling wakeups, isolated `share`/`branch` worktrees, visual **Captures**, Flow & Mentions Graph playback, and 1-click **Verify & Merge**.
2. **CLI Swarm Proposals (`recode --swarm`):** Two parallel read-only scouts inspect a frozen snapshot, a builder edits an isolated work copy, an optional sandboxed check runs, and a reviewer audits the proposal before you apply.

![Diagram of Recodeing v1.9 Interactive Multi-Agent Swarms (/swarm): Coordinator, public @mention board with reactive wakeups, parallel specialist workers in isolated git worktrees, and the Inspector Verify and Merge gate.](docs/assets/interactive-swarms.svg)

<img src="docs/assets/swarms-graph.png" alt="Interactive Multi-Agent Swarms Flow and Mentions Graph showing 6 active members, dispatch lanes, and live timeline scrubber." width="100%">

<details>
<summary><strong>CLI <code>--swarm</code> proposal diagram, scripted offline demos &amp; durable containers</strong></summary>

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

### Local swarm and durable container goals (`recode imorb`)

```sh
recode --provider openai --model YOUR_OPENAI_MODEL --gate workspace --swarm --swarm-check "cargo test" -x "Fix the login bug"
recode imorb plan examples/imorb-swarm.json
```

See the [workspace guide](docs/IMORB.md), [skills reference](docs/REFERENCE.md#selected-skills), and [MCP guide](docs/MCP_GUIDE.md).

</details>

### Slash commands

| Command | What it does |
| --- | --- |
| `/pair [opus+neon\|neon+opus]` · `/sota` | Activate **Opus 5.6 + Gemini 4 Neon** (or reverse) with Helpers, Escalation & `Second Ear` (`/pair` also works in TUI) |
| `/catch-up` | Recover the project's verified state (git, tests, swarms) and the next move |
| `/swarm [goal]` | Open **Swarms** side-by-side or launch a cross-provider multi-agent Swarm |
| `/split [target\|off\|swap]` | Split the window side-by-side (`files`, `field`, `rl`, `cli`, `sandbox`, `swarms` or `sessions`) |
| `/vault [now\|all\|on\|off]` | Open **Trace Vault**, bundle a redacted `.zip` now, or toggle scheduled exports |
| `/recall [query]` | Search past conversations, with links back to the exact turn |
| `/perm [ask\|dev\|workspace\|full-auto\|full]` | Change the permission tier |
| `/mode [quick\|standard\|thorough\|plan\|auto]` | Thorough and Auto add helpers. Plan asks before every change. In the terminal only Plan changes something |
| `/checkpoint [note]` · `/rewind` | Save the project's files, or go back to a saved checkpoint |
| `/handoff [goal]` · `/new` | Start a fresh thread from a summary of this one |
| `/browser [url]` · `/claude` · `/codex` · `/pi` | Open the built-in browser, or Claude Code, Codex, or Pi in a terminal pane |

---

## Teams and proof on pull requests

Commit a team's limits into the repository, and attach test and spend receipts to a pull request ([guide](docs/TEAM_AND_PROOF.md)):

```sh
recode team init --max-usd 5 --gate dev --network deny
recode github init --max-usd 5 --verify auto --provider anthropic
recode proof --verify auto --pr
```

---

## Benchmarks

**Against Claude Code.** No measured difference. On 20 December 2026, Recodeing 1.23.1 and Claude Code 2.1.353 each ran the 32-task hard suite twice with Claude Sonnet 5.5. Recodeing passed 45 of 64 trials and Claude Code passed 48 of 64: a difference of −4.7 points, with a 95% interval from −14.1 to +4.7. Tokens and time show no difference outside their intervals either. **Limits:** one run on one Mac, both tools on a Claude plan, and no trial came near the request limit, so this says nothing about long turns. Numbers, per-task results, the trial records and every limit are in [`RESULTS_2026-12-20.md`](RESULTS_2026-12-20.md).

**With and without the built-in skills.** No measured gain in correct answers. On 24 December 2026 Claude Opus 5.6 did 47 tasks twice each way: 96% correct both ways, 2 points more quality checks passed (95% interval 0 to 5), about a fifth dearer. `/visualize` was 30% faster there at the same cost, but not on four tasks written later. Every number, by skill, with the losses, is in [`RESULTS_RIFFS_2026-12-24.md`](RESULTS_RIFFS_2026-12-24.md).

**`recode bench` is a simulation.** `recode bench --offline` replays scripted tool calls through the real agent loop and estimates tokens as bytes divided by four. It compares Recodeing with its own savings turned off, not with another tool, and it calls no model. Use it to catch a change that breaks prompt caching; it does not tell you what a real task costs ([method and limits](docs/BENCHMARKS.md)).

```sh
recode bench --offline --price-as claude-sonnet-5-5 --markdown
recode bench --provider anthropic --model claude-sonnet-5-5 --suite all --unplugged --max-usd 2.0 --markdown
```

---

## Also in this repository

Recodeing **`v1.40.0`** also carries newer features built on the same agent: an app builder with a live preview (App Studio), remote agents (an agent on another machine for each task), Walk Away runs, phone pairing and shared rooms. The guide is [STUDIO_AND_CLOUD.md](docs/STUDIO_AND_CLOUD.md).

[**Recodeing Solo**](docs/SOLO.md) (`solo/`) is a second agent in one small native C++20 program, built from source. It is new and has been tested only against a scripted model.

**Limits:** these have had far less use and testing than the command line, and they keep fewer of the limits in the table at the top. Phone pairing, shared rooms, jam links and preview links are off until you turn them on, on the dashboard's Labs page or with `RECODE_LABS=1`:

- An opt-in external Walk Away run with Codex cannot be stopped at its limit, since Codex says what it used only when it is done.
- Phone pairing listens on every network interface for as long as it is on.
- Anyone who has a shared room's link can read that thread and post to it.
- Anyone who has a [jam](docs/SWARM_GUIDE.md#jam-one-canvas-for-agents-and-people) link can watch that canvas, and draw on it if you allowed that. A link for another machine opens a port on every network interface, over plain HTTP.
- A preview link's page is served on the dashboard's own origin.

The rest are on without a switch:

- A live preview runs on its own origin (`localhost`, where the dashboard is `127.0.0.1`), so the app being previewed cannot read the dashboard's session token. This rests on the browser's same-origin rule, and previews do not load when the dashboard is opened under a remote host name.
- The dashboard's shell pane runs commands outside the sandbox.
- Publishing a site through the hosted gateway is switched off.

---

## Documentation

Browse the [documentation site](https://new1direction.github.io/Recodeing/docs/), or go straight to a guide:

| Category | Guides |
| --- | --- |
| **Start here** | [Quickstart](docs/TRY_IT.md) · [Live Walk-Away proof](docs/WALKAWAY_PROOF.md) · [Use a Claude plan](docs/CLAUDE_AGENT.md) · [Use a ChatGPT plan](docs/CHATGPT_PLAN.md) · [Use a Gemini plan](docs/GEMINI_AGENT.md) · [Recodeing, explained](docs/EXPLAINED.md) · [FAQ](docs/FAQ.md) · [Changelog (v1.40.0)](CHANGELOG.md) |
| **Safety and reference** | [Safety and boundaries](docs/SAFETY.md) · [What a taken-over model can do](docs/SAFETY_SUITE.md) · [Decision kernel](docs/KERNEL.md) · [CLI reference](docs/REFERENCE.md) · [Architecture](docs/ARCHITECTURE.md) · [Tool contracts](docs/TOOLS.md) · [Unplugged mode](docs/UNPLUGGED.md) · [Memory and Trace Vault](docs/MEMORY_AND_VAULT.md) |
| **Working with it** | [Built-in skills](docs/RIFFS.md) · [Swarm guide](docs/SWARM_GUIDE.md) · [Team limits and proof PRs](docs/TEAM_AND_PROOF.md) · [Background Bots](docs/BOTS.md) · [MCP guide](docs/MCP_GUIDE.md) · [ACP editors (Zed and T3 Code)](docs/ACP.md) · [Mac app and dashboard](docs/DASHBOARD.md) · [Thread Debugger](docs/DEBUGGER.md) · [Persistent mode](docs/PERSISTENT_MODE.md) · [Themes and mods](docs/THEMES_AND_MODS.md) |
| **Benchmarks** | [`recode bench` method and limits](docs/BENCHMARKS.md) · [20 December comparison with Claude Code](RESULTS_2026-12-20.md) · [Built-in skills, with and without](RESULTS_RIFFS_2026-12-24.md) |
| **Newer features** | [App Studio, remote agents and phone](docs/STUDIO_AND_CLOUD.md) · [Self-hosted cloud server](docs/CLOUD.md) · [Instant sandbox (Wasm Linux)](docs/SANDBOX.md) · [Offline demo and build from source](docs/GETTING_STARTED.md) · [Docs hub](docs/README.md) |

Run the docs portal locally from [`docs-site/`](docs-site/README.md).

---

## Safety and limits

- **Permissions & sandbox defaults:** The CLI starts in `workspace` mode with `--booth required` (OS sandbox on, network off) and asks before writing outside the project or running destructive/outward-facing commands. The dashboard starts the same way (`Workspace Auto`), and always with the sandbox on, whatever `booth.mode` your settings choose. Pass `--gate ask` to confirm every edit/command, or `--full-auto` for sandboxed autonomy. The booth restricts writes and network (plus macOS home credential stores), not arbitrary project `.env` reads by shell scripts, and external MCP servers run outside the command booth ([details](docs/SAFETY.md)).
- **Pattern-based redaction & human review:** Known API keys, tokens, emails, IPs, and home paths are scrubbed before storage or export, and checks verify real syntax/test exit codes, but novel secret formats or logic bugs still require reviewing diffs before merging or shipping.
- **Loopback-first Phone Bridge & local App DB:** `recode dashboard` binds `127.0.0.1` (`0` LAN ports open) until you explicitly start **Pair Phone** (60-minute ephemeral bridge + single-use 5-minute QR ticket). `/recode-app-sdk.js` is a local single-node JSON/KV store (`0600`) built for prototypes, personal apps, and internal tools.
- **Installer & privacy:** `install.sh` adds `~/.local/bin` to `PATH` (`RECODE_NO_MODIFY_PATH=1` skips) and installs `~/Applications/Recodeing.app` on macOS (Windows uses `install.ps1` with WSL2). Recodeing sends **zero analytics or crash telemetry** (`RECODE_NO_UPDATE_CHECK=1` disables the daily release tag `HEAD` check).

See [`docs/SAFETY.md`](docs/SAFETY.md) and [`SECURITY.md`](SECURITY.md) for the complete security model.

---

## License

Dual-licensed under the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT License](LICENSE-MIT), at your option. Adopted procedures under `orbd/agent/skills/` retain their own [MIT notice](orbd/agent/skills/LICENSE).

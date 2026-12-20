<div align="center">

# Recodeing

**Build and launch real apps you actually own.**

Run autonomous repo tasks, Cloud Orbs, and full-stack app previews on any model or the AI plans you already pay for—OS-sandboxed, budget-capped, and open source across CLI, native Mac app, Browser Studio, and phone.

[![Release v1.18.0](https://img.shields.io/badge/Release-v1.18.0-10b981?style=flat-square)](https://github.com/New1Direction/Recodeing/releases/tag/v1.18.0)
[![Rust 1.92+](https://img.shields.io/badge/Rust-1.92%2B-orange?style=flat-square&logo=rust)](Cargo.toml)
[![Unsafe Forbidden](https://img.shields.io/badge/unsafe-denied-brightgreen?style=flat-square)](Cargo.toml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-blue?style=flat-square)](LICENSE-MIT)

[Website](https://new1direction.github.io/Recodeing/) · [Docs](https://new1direction.github.io/Recodeing/docs/) · [Browser Studio](https://new1direction.github.io/Recodeing/app/) · [Install](#install) · [Studio & Cloud](#app-studio-cloud-orbs--phone-remote) · [Models](#models-and-plans) · [Swarms](#swarms) · [Benchmarks](#benchmarks)

<br/>

<img src="docs/assets/hero-demo.gif" alt="Recodeing live walkthrough: open-canvas Home, 1-click Client Quotes & Invoices app in Live Split Preview with persisted RecodeDB & CSV export, 0ms turbo glass Appearance Presets, and 1-click live HTTPS publishing." width="100%">

<sub><code>Recodeing.app</code> (macOS) &amp; Browser Studio — 1-click working business apps in <code>&lt;1s</code>, <code>0ms</code> glass Appearance Presets, CSV export, and 1-click live HTTPS publishing.</sub>

</div>

---

## Install

One command on macOS and Linux:

```sh
# macOS & Linux (verified SHA-256 CLI + native macOS Recodeing.app):
curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh

# Windows (PowerShell 5.1 / 7+ with WSL2 Linux bwrap/Landlock sandbox & recode.cmd on PATH):
# irm https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.ps1 | iex
```

Installs `recode` into `~/.local/bin` and, on macOS, puts `Recodeing.app` (with the `◉` menu bar orb) into `~/Applications`. Every archive is verified against its release SHA-256 checksum and carries signed GitHub build provenance (`gh attestation verify <file> --repo New1Direction/Recodeing`; [details](docs/RELEASING.md#checking-a-download)).

```sh
cd your-project
recode                  # auto-connects your signed-in Claude, ChatGPT, or Gemini plan
recode open             # open the native desktop app / Studio on this project
recode update           # upgrade CLI + Recodeing.app in place
```

Want to explore right now with nothing installed? Open [**Browser Studio**](https://new1direction.github.io/Recodeing/app/) or follow the [**2-Minute Quickstart**](https://new1direction.github.io/Recodeing/docs/docs/try-it).

<details>
<summary><strong>Installer flags, Homebrew, local Ollama, and building from source</strong></summary>

### Installer settings

Pass environment variables before `sh` (for example `curl -fsSL … | RECODE_NO_APP=1 sh`):

| Setting | What it does |
| --- | --- |
| `RECODE_VERSION=v1.18.0` | Install an exact release tag instead of latest. |
| `RECODE_INSTALL_DIR=~/bin` | Install `recode` into a custom directory. |
| `RECODE_NO_MODIFY_PATH=1` | Do not edit shell startup files. |
| `RECODE_NO_APP=1` | On macOS, install only the `recode` CLI binary. |

### Zero-Install (`npx`), Homebrew & VS Code / Cursor / Windsurf

```sh
npx recodeing@latest
brew install New1Direction/tap/recode
python3 scripts/package_vscode.py && code --install-extension integrations/vscode/dist/recodeing-1.18.0.vsix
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

## Leave it running in the OS sandbox

```sh
cd your-project
recode --full-auto -p "make the failing tests pass"
```

<img src="docs/assets/terminal-ui.png" alt="Recodeing's terminal UI in the Studio Black theme fixing an off-by-one bug and running cargo test inside the OS sandbox." width="100%">

`--full-auto` lets the agent edit files and run commands autonomously inside hard operating-system boundaries:

| Guardrail | How it is enforced |
| --- | --- |
| **OS command sandbox (`--booth`)** | macOS Seatbelt or Linux confinement. Commands can write only inside the project, temp dir, and `booth.writable`. If confinement cannot start, commands refuse to run. |
| **Network off by default** | Commands get zero network unless you opt in with `--booth-network loopback` (macOS) or `--booth-network allow`. |
| **Credential stores unreadable** | On macOS, commands cannot read `~/.ssh`, `~/.aws`, `~/.config/gh`, or Recodeing's lockbox. File tools also refuse `.env*` and private keys ([details](docs/SAFETY.md#permissions-are-separate-from-isolation)). |
| **Blocked `git push`** | Outbound `git push` is blocked so nothing leaves your machine until you review and ship. |
| **Kani-verified USD spend ceiling** | Set `limits.max_cost_micro_usd` and requests dispatch only when worst-case in-flight spend fits within budget ([kernel proofs](docs/KERNEL.md)). |
| **Append-only receipt ledger** | Every message, tool call, diff, and check exit code is recorded in `recode.db`, which refuses mutation or deletion. |

Prefer minimal harness prompting for frontier models? Pass `recode --unplugged --full-auto -p "..."` to expose a 250-word runtime description, `execute_command`, a live per-step spend/token meter, and self-editable context while keeping every sandbox and budget rule above ([UNPLUGGED.md](docs/UNPLUGGED.md)).

---

## App Studio, Cloud Orbs & Phone Remote

Recodeing **`v1.18.0`** unifies terminal autonomy with a full-stack visual **App Studio**, zero-mutation **Cloud Orb Fleet**, **Live Multiplayer Rooms**, and **2-Second QR Phone Pairing** ([full guide](docs/STUDIO_AND_CLOUD.md)):

![Recodeing v1.9 architecture connecting App Studio and RecodeDB to the OS-sandboxed Rust core, Cloud Orb Fleet, Multiplayer Rooms, and 2-Second QR Phone Pairing.](docs/assets/studio-and-cloud.svg)

| Capability | What you can do |
| --- | --- |
| **✨ Zero-Repo App Studio & `RecodeDB`** | Click **New App** to scaffold a web app with **Live Split Preview**, **🎯 Tap-to-Edit** DOM targeting, closed-loop runtime error auto-fix, and built-in `/recode-app-sdk.js` JSON collections + KV + live SSE sync. |
| **☁️ Cloud Orb Fleet & Dirty-Tree Teleport** | Offload tasks to **Fly.io VMs**, **SSH Docker hosts**, or **local worktrees** via temporary-index Git bundles (exporting tracked *and* untracked edits with zero working-tree mutation) or GitHub/Linear/HMAC webhooks. |
| **📱 2-Second QR Phone Pairing** | Scan a locally generated ISO 18004 SVG QR code over Tailscale MagicDNS or LAN (`0` open LAN ports by default; single-use 5m ticket → revocable `HttpOnly` Pocket Remote) to test live apps on real iOS/Android hardware or steer from the couch. |
| **👥 Multiplayer, Librarian & 5-Chapter Tour** | Share `/shared/{token}` live SSE rooms with co-steering, query upstream repos read-only via `/librarian owner/repo`, and review diffs in 5 architectural chapters with `<100ms` Cursor / VS Code / Zed / Xcode jumps. |
| **🧾 Work Receipts, E2E Video & Pins** | Scrub Playwright/Cypress/Maestro videos inline over HTTP `206`, grab video frames into chat, pin UI/shell invariants with **📌 Behavioral Pins**, and publish via **🚀 1-Click Ship** after a pre-flight secret scan. |

<img src="docs/assets/cloud-orbs-and-phone.png" alt="Cloud Orb Fleet modal launching isolated Fly.io or SSH Docker Orbs with a $5 Spend Fuse beside 2-Second QR Phone Pairing with a local ISO 18004 SVG QR code." width="100%">

<br/>

<img src="docs/assets/history-threads.png" alt="Walk Away parallel isolated Git worktree fleet showing a $0.07 / $2.00 hard spend cap, 10 passing tests, and 2x Race proof comparison." width="100%">

<br/>

<img src="docs/assets/files-ide.png" alt="Recodeing v1.9 built-in Files and Editor IDE editing src/cache.py with syntax highlighting, git change badges, and 1-click Ask Chat." width="100%">

<br/>

<img src="docs/assets/looks.jpg" alt="Recodeing v1.9 in four of its 12 glass and material presets: Event Horizon, Koi Pond, Northern Lights, and Night Surf." width="100%">

<sub>Four of Recodeing's 12 material presets and 24 GPU wallpapers: <b>Event Horizon</b>, <b>Koi Pond</b>, <b>Northern Lights</b>, and <b>Night Surf</b> (<a href="docs/MATERIALS.md">Looks guide</a>).</sub>

<details>
<summary><strong>Zero-install Browser Studio (WebAssembly + OPFS + RecodeDB)</strong></summary>

<br/>

<img src="docs/assets/browser-os.png" alt="Zero-install Browser Studio running in WebAssembly + OPFS with Live Split App Preview and RecodeDB." width="100%">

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

## Two models at once (Opus 5.5 + Gemini 4 Neon)

![Diagram showing Opus 5.5 + Gemini 4 Neon picked in the composer, Lead and Partner working through the Recodeing sandbox and gate, the Plan-to-Execute handoff, and the Second Ear diff review.](docs/assets/sota-orchestration.svg)

Pair two frontier providers so one leads, the partner assists or takes over on failure, and **`Second Ear`** audits the git diff before the turn completes:

```sh
recode --pair opus+neon          # Claude Opus 5.5 leads + Gemini 4 Neon Second Ear
recode open --pair neon+opus     # Desktop app with Gemini 4 Neon leading + Opus 5.5 Second Ear
```

---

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

## Git-native teams & Proof-first PRs

Zero tool-credit markup and zero paywalled governance. Commit team guardrails directly into Git (`git pull` enforces stricter limits automatically while holding back hooks until SHA-256 trust approval) and stamp verifiable test + spend receipts onto PRs ([guide](docs/TEAM_AND_PROOF.md)):

```sh
recode team init --max-usd 5 --gate dev --network deny
recode github init --max-usd 5 --verify auto --provider anthropic
recode proof --verify auto --pr
```

---

## Benchmarks

### Reproducible Harness Spend & Prompt-Cache Benchmark (`recode bench`)

Reproduce Recodeing's wire-prefix prompt-cache stability, unchanged `read_file` deduplication, and 12 KiB output capping locally in ~1 second (`$0` API spend) or against a live provider ([methodology & limits](docs/BENCHMARKS.md)):

```sh
recode bench --offline --price-as claude-sonnet-5-5 --markdown
recode bench --offline --suite polyglot --unplugged --price-as claude-sonnet-5-5 --markdown
recode bench --provider anthropic --model claude-sonnet-5-5 --suite all --unplugged --max-usd 2.0 --markdown
```

| Metric (`3/3` graded multi-file tasks) | Naive Loop | Recodeing Stack | Delta |
| --- | ---: | ---: | ---: |
| **Total Input Tokens** (`offline_prefix_simulated`) | 489,868 | 323,045 | **-34.1%** |
| **Prompt Cache Hit Rate** (64-tok LCP blocks) | 60.4% | 83.0% | **+22.6 pp** |
| **Mid-Turn Cache Busts** (`effort` prefix drift) | 7 | 0 | **-7** |
| **Projected Spend (`sonnet-5-5` / `opus-5-5` / `deepseek-flash`)** | `$0.5186` / `$1.0372` / `$0.0604` | `$0.1685` / `$0.3370` / `$0.0186` | **-67.5% / -67.5% / -69.2%** |

![Visual summary chart of Recodeing's 62-task V2 benchmark efficiency, 2.70x APFS CoW staging speed, and reproducible v1.9 recode bench -67.5% spend and 83.0% prompt-cache hit rate.](docs/assets/release-and-benchmarks.svg)

<details>
<summary><strong>62-Task V2 Suite (1,521 Sonnet trials) &amp; APFS CoW staging numbers</strong></summary>

> [!NOTE]
> Runs below are from 2 December 2026 prior to grader tightening ([#88](https://github.com/New1Direction/Recodeing/pull/88), [#91](https://github.com/New1Direction/Recodeing/pull/91)) and Codex runner fix ([#85](https://github.com/New1Direction/Recodeing/pull/85)); see [`RESULTS_V2.md`](RESULTS_V2.md) and [`RESULTS.md`](RESULTS.md) for 95% confidence intervals and caveats.

| Benchmark / Metric | Recodeing | External CLI Reference | Notes |
| --- | --- | --- | --- |
| **30-Task Regression Floor (`sonnet`)** | **100.0%** (`52.8k` tok, `22.26s`) | `claude_code` **100.0%** (`95.1k` tok, `22.90s`) | **44% fewer tokens** than `claude_code` |
| **32-Task Hard Suite (`sonnet`)** | **59.87%** (`pass^5` **43.75%**) | `claude_code` **57.59%** (`pass^5` **43.75%**) | `0 / 1,521` turn-cap hits (`--max-requests 60`) |
| **VM Sandbox Staging (`node`, 57k files)** | **12.32 s** (APFS `clonefile` CoW) | `33.30 s` (`cp -R`) | **2.70× faster**, O(1) copy-on-write blocks |

</details>

---

## Documentation

Browse the searchable [**Recodeing Documentation Site**](https://new1direction.github.io/Recodeing/docs/) — or jump directly to a guide:

| Category | Guides |
| --- | --- |
| **Start Here** | [**2-Minute Quickstart**](docs/TRY_IT.md) · [**Use a Claude Plan**](docs/CLAUDE_AGENT.md) · [**Use a ChatGPT Plan**](docs/CHATGPT_PLAN.md) · [**Use a Gemini Plan**](docs/GEMINI_AGENT.md) · [**Recodeing, Explained**](docs/EXPLAINED.md) · [**FAQ**](docs/FAQ.md) · [**Changelog (v1.18.0)**](CHANGELOG.md) |
| **Studio, Cloud & Team** | [**App Studio, Cloud Orbs & Phone**](docs/STUDIO_AND_CLOUD.md) · [**Mac App & Live Dashboard**](docs/DASHBOARD.md) · [**Swarm Guide (`/swarm` & `--swarm`)**](docs/SWARM_GUIDE.md) · [**Background Bots**](docs/BOTS.md) · [**Self-Hosted Cloud Server**](docs/CLOUD.md) · [**Team Governance & Proof PRs**](docs/TEAM_AND_PROOF.md) |
| **CLI, Editors & Customization** | [**CLI Reference**](docs/REFERENCE.md) · [**ACP Editors (Zed & T3 Code)**](docs/ACP.md) · [**MCP Guide**](docs/MCP_GUIDE.md) · [**Unplugged Mode**](docs/UNPLUGGED.md) · [**Pressings**](docs/PRESSINGS.md) · [**Looks & Materials**](docs/MATERIALS.md) · [**Wallpapers**](docs/WALLPAPERS.md) · [**Themes & Mods**](docs/THEMES_AND_MODS.md) |
| **Safety, Benchmarks & Reference** | [**Safety & Boundaries**](docs/SAFETY.md) · [**Instant Sandbox (Wasm Linux)**](docs/SANDBOX.md) · [**Cost Benchmarks (`recode bench`)**](docs/BENCHMARKS.md) · [**Benchmarks (V2)**](RESULTS_V2.md) · [**Memory & Trace Vault**](docs/MEMORY_AND_VAULT.md) · [**Offline Demo & Build from Source**](docs/GETTING_STARTED.md) · [**Architecture**](docs/ARCHITECTURE.md) · [**Tool Contracts**](docs/TOOLS.md) · [**Decision Kernel**](docs/KERNEL.md) · [**Docs Hub**](docs/README.md) |

Run the docs portal locally from [`docs-site/`](docs-site/README.md) or try the [offline interactive workflow simulator](docs/explorer.html).

---

## Safety and limits

- **Permissions & sandbox defaults:** The CLI starts in `workspace` mode with `--booth required` (OS sandbox on, network off) and asks before writing outside the project or running destructive/outward-facing commands. The dashboard starts at `Guarded · Ask`. Pass `--gate ask` to confirm every edit/command, or `--full-auto` for sandboxed autonomy. The booth restricts writes and network (plus macOS home credential stores), not arbitrary project `.env` reads by shell scripts, and external MCP servers run outside the command booth ([details](docs/SAFETY.md)).
- **Pattern-based redaction & human review:** Known API keys, tokens, emails, IPs, and home paths are scrubbed before storage or export, and checks verify real syntax/test exit codes, but novel secret formats or logic bugs still require reviewing diffs before merging or shipping.
- **Loopback-first Phone Bridge & local App DB:** `recode dashboard` binds `127.0.0.1` (`0` LAN ports open) until you explicitly start **Pair Phone** (60-minute ephemeral bridge + single-use 5-minute QR ticket). `/recode-app-sdk.js` is a local single-node JSON/KV store (`0600`) built for prototypes, personal apps, and internal tools.
- **Installer & privacy:** `install.sh` adds `~/.local/bin` to `PATH` (`RECODE_NO_MODIFY_PATH=1` skips) and installs `~/Applications/Recodeing.app` on macOS (Windows is not supported). Recodeing sends **zero analytics or crash telemetry** (`RECODE_NO_UPDATE_CHECK=1` disables the daily release tag `HEAD` check).

See [`docs/SAFETY.md`](docs/SAFETY.md) and [`SECURITY.md`](SECURITY.md) for the complete security model.

---

## License

Dual-licensed under the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT License](LICENSE-MIT), at your option. Adopted procedures under `orbd/agent/skills/` retain their own [MIT notice](orbd/agent/skills/LICENSE).

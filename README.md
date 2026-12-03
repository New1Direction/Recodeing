<div align="center">

# Recodeing

**A fast, local-first Rust coding agent with Bitter-Lesson memory, sandboxed autonomy, parallel git worktrees, live verification receipts, and one-click RL-grade trace exports.**

[![Rust 1.92+](https://img.shields.io/badge/Rust-1.92%2B-orange?style=flat-square&logo=rust)](Cargo.toml)
[![Unsafe Forbidden](https://img.shields.io/badge/unsafe-denied-brightgreen?style=flat-square)](Cargo.toml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-blue?style=flat-square)](LICENSE-MIT)
[![V2 Evals](https://img.shields.io/badge/V2%20Evals-1%2C521%20Trials-blueviolet?style=flat-square)](RESULTS_V2.md)

[Install](#install) · [Quickstart & Recipes](#quickstart--daily-driver-recipes) · [Memory & Trace Vault](docs/MEMORY_AND_VAULT.md) · [Benchmarks](RESULTS_V2.md) · [Dashboard](docs/DASHBOARD.md) · [Safety](docs/SAFETY.md)

<br/>

[![The Recodeing Mac app with a finished agent turn, live generative wallpaper, and glass surface materials.](docs/assets/demo.gif)](https://github.com/New1Direction/Recodeing/releases/download/v0.6.0/recodeing-demo.mp4)

<sub>Scripted offline Mac app demo (zero model calls) — click to watch the 37-second film.</sub>

</div>

---

## Why Recodeing

Most coding harnesses force a tradeoff between slow confirmation nagware, lossy LLM `/compact` amnesia, and locked-away telemetry. Recodeing is built in pure safe Rust (`#![deny(unsafe_code)]`) around six core ideas:

| Capability | What it actually does | Key flags / tools |
| --- | --- | --- |
| **Bitter-Lesson Memory** | Never deletes raw conversations (`recode.db`). Deterministically projects turns after every reply into redacted, deduplicated Markdown logs + `INDEX.md` (with `RECODE_MEMORY_DIR` for Syncthing/NAS sync) and searches them with native Rust regex + exact `take#seq` pointers. | `--compact-mode deterministic`, `recall_search`, `recall_read`, `/recall`, `--memory-dir` |
| **One-Click Trace Vault** | Automatically bundles your redacted work in the background (daily / every 3 days / weekly) into market- & lab-ready `.zip` archives (`trajectories.jsonl`, `sft_messages.jsonl`, SHA-256 `manifest.json`, `DATASET_CARD.md`) tagged with deterministic `rl_grade` verification outcomes. | **Trace Vault** UI pill, `/vault now`, `/vault on` |
| **Real Sandbox Autonomy** | Moves safety to the OS boundary: macOS Seatbelt / Linux confinement, automatic `.git` write protection, hard-denied secret paths (`.ssh`, `.aws`, `.env*`), and post-command shell diff detection. | `--full-auto`, `--gate dev`, `--no-push`, `--booth required` |
| **Verifiable Execution & Rollback** | Unified `patch` (`dry_run` + SHA-256 `review_id`) and `write_file` automatically run syntax/compile checks (`python3 ast.parse`, `node --check`, `cargo check -p <pkg>`). Agents can save/restore RAM `checkpoint`s and can be gated by `--verify-before-done`. | `patch`, `checkpoint`, `--verify-before-done`, Turn Verification Receipts |
| **UltraSpeed & Parallel Worktrees** | Keeps system prompts static for KV cache reuse, routes fast sub-tasks & sub-agents to a fast model, propagates `sccache`/`lld` env, and fans independent tasks across concurrent `git worktree` checkouts. | `--ultraspeed`, `--fast-model`, `--worktree-task`, `--worktree-merge` |
| **Multi-Provider + Live Dashboard** | Supports Anthropic, OpenAI, Gemini, OpenRouter, local OpenAI-compatible servers, ChatGPT plan auth, and Claude Code plan routing—inside a TUI, scriptable JSON CLI, macOS app, or strict-CSP dashboard with 24 generative WebGL wallpapers. | `recode dashboard`, `recode desktop`, `--provider`, `/mode`, `/model` |

---

## Benchmarks at a Glance

Evaluated on the frozen **62-task V2 suite** (`30` regression floor + `32` hard long-horizon / 50k-file / rollback / truncated-search tasks, `1,521` interleaved Sonnet trials with paired bootstrap 95% CIs) alongside external CLI baselines. Full methodology, confidence intervals, and caveats live in [`RESULTS_V2.md`](RESULTS_V2.md) and [`RESULTS.md`](RESULTS.md).

| Benchmark / Metric | Recodeing | External CLI Reference | Notes |
| --- | --- | --- | --- |
| **30-Task Regression Floor (`sonnet`)** | **100.0%** (`baseline`, `52.8k` tok, `22.26s`) · **97.97%** (`p2_dryrun`) | `claude_code` **100.0%** (`95.1k` tok, `22.90s`) · `codex_cli` `76.71%*` | `recode baseline` used **44% fewer tokens** than `claude_code` |
| **32-Task Hard Suite (`sonnet`)** | **59.87%** (`p2_dryrun`, `pass^5` **43.75%**) | `claude_code` **57.59%** (`pass^5` **43.75%**) | 0/1,521 turn-cap hits across `--max-requests 60` |
| **VM Sandbox Staging (`node`, 57k files)** | **12.32 s** (APFS `clonefile` CoW) | `33.30 s` (`cp -R`) | **2.70× faster**, O(1) copy-on-write storage |

<sub>\*See [`RESULTS_V2.md`](RESULTS_V2.md) for runner caveats (`codex_cli` `0/24` mid-task mutation hook, `codex_cli` `0/25` rollback hook, and `baseline` vs `head` trade-offs prior to recent search/checkpoint fixes).</sub>

---

## Install

### Prebuilt Binary (macOS & Linux)

```sh
curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh
```

The installer verifies SHA-256 checksums and installs `recode` into `~/.local/bin` (override with `RECODE_INSTALL_DIR` or pin with `RECODE_VERSION=v0.6.1`).

### Build from Source

Requires **Rust 1.92+**, Cargo, and a C/C++ toolchain:

```sh
git clone https://github.com/New1Direction/Recodeing.git
cd Recodeing
cargo build --release -p recode --bin recode
./target/release/recode --doctor
```

### Start with the Offline Demo (Zero API Keys)

```sh
recode dashboard --demo   # Browser UI on 127.0.0.1 with scripted mock responses
recode desktop --demo     # Native macOS/desktop app window
```

---

## Quickstart & Daily Driver Recipes

```sh
# 1. Safe autonomous daily driver (OS sandbox + dev allowlist + secret-read deny + no git push)
recode --provider anthropic --model claude-sonnet-5-5 --gate dev --booth required --no-push

# 2. Maximum speed + strict verification gate + Bitter-Lesson memory
recode --ultraspeed --fast-model claude-haiku-5-5 --verify-before-done --gate dev --booth required

# 3. Parallelize multiple independent tasks via isolated git worktrees and auto-merge
recode --ultraspeed --full-auto \
  --worktree-task "Add unit tests for parser" \
  --worktree-task "Optimize search hot path" \
  --worktree-merge

# 4. Sync Bitter-Lesson Markdown memory logs across machines via NAS / Syncthing / iCloud
RECODE_MEMORY_DIR=~/Syncthing/recode-memory recode dashboard --project /path/to/repo

# 5. Live Dashboard + Recodeing.app
recode dashboard --project /path/to/repo --gate dev --booth required
```

---

## Dashboard Tour & Slash Commands

The loopback-only dashboard (`127.0.0.1`) pairs a live agent workspace with **Continuous Project Main Chat**, **Git Worktree Threads**, **IDE File Editor**, **Trace Vault**, **Memory Search (`/recall`)**, and **24 generative live wallpapers**.

| Feature | View |
| --- | --- |
| **IDE File Explorer & Editor** — Project tree with Git status, find/replace, Markdown preview, and `⌘L` selection-to-chat. | ![The Files view: a folder tree, a Python file with syntax highlighting, and a status bar.](docs/assets/files-ide.png) |
| **Git Worktree Threads** — Isolate background tasks on `recode/...` branches, inspect diffs, checkpoints, and open GitHub PRs. | ![The History view with the worktree thread command bar.](docs/assets/history-threads.png) |
| **Rules, Skills & Safety Controls** — View `AGENTS.md`, `.recode/toolbox`, and switch permission tiers or `UltraSpeed` / `Block git push` live. | ![The Rules & Tools view listing AGENTS.md, workspace skills and toolbox scripts.](docs/assets/rules-tools.png) |

### Essential Slash Commands

| Command | Purpose |
| --- | --- |
| `/vault [now\|all\|on\|off]` | Open **Trace Vault**, immediately bundle a privacy-scrubbed RL `.zip`, or toggle background scheduling |
| `/recall [query]` | Open **Memory Search** over local Markdown transcripts with clickable `take#seq` pointers |
| `/perm [ask\|dev\|workspace\|full-auto\|full]` | Switch execution permission tier live |
| `/mode [rush\|smart\|deep\|plan\|auto]` | Switch agent orchestrator mode (`rush`, `smart`, `deep`, `plan`, `auto`) |
| `/checkpoint [note]` · `/rewind` | Save or rewind a Git workspace checkpoint |
| `/handoff [goal]` · `/new` | Distill current thread context into a fresh clean thread |
| `/browser [url]` · `/claude` · `/codex` · `/pi` | Open the embedded **Recode Aside** agent browser or embedded CLIs |

---

## Swarm Architecture (`--swarm`)

![A task branches to two read-only scouts, then passes to a builder, an optional check, a reviewer, and the person's decision.](docs/assets/orb-workflow.svg)

For risky changes, **local swarm** fans out two read-only scouts (code + tests/risks) over a filtered copy, runs a builder in a separate isolated copy, optionally verifies via sandbox/VM check, and runs a reviewer before presenting a reviewable diff and explicit apply plan.

---

<details>
<summary><strong>More CLI workflows (Swarms, Durable Goals, Scripted JSON, MCP, History)</strong></summary>

### Scripted Offline Examples (Zero Model Calls)

```sh
RECODE_CHECKOUT="$PWD"
RECODE_DEMO="$(mktemp -d)"
printf 'before\n' > "$RECODE_DEMO/hello.txt"
cd "$RECODE_DEMO"
"$RECODE_CHECKOUT/target/debug/recode" --no-save --swarm \
  --mock "$RECODE_CHECKOUT/examples/mock-swarm.json" \
  -x "Update hello.txt"
```

```sh
mkdir -p "$RECODE_DEMO/multi"
printf 'first and third\n' > "$RECODE_DEMO/multi/a.txt"
printf 'second\n' > "$RECODE_DEMO/multi/b.txt"
cd "$RECODE_DEMO/multi"
"$RECODE_CHECKOUT/target/debug/recode" --no-save \
  --mock "$RECODE_CHECKOUT/examples/mock-multifile-edit.json" -x "Update both files"
```

### Local Swarm & Linux Plan/Apply

```sh
recode --provider openai --model YOUR_OPENAI_MODEL --swarm --swarm-check "cargo test" -x "Fix the login bug"
recode --swarm-inspect /path/to/swarm-workspace
recode --swarm-plan /path/to/swarm-workspace --swarm-plan-json
```

### Durable Containerized Goals (`recode imorb`, Linux + Docker)

```sh
recode imorb plan examples/imorb-swarm.json
```

Starting a durable goal requires explicit `--confirm-spend`. See the [workspace guide](docs/IMORB.md).

### Additional References
- Pick specific skills via `--skill path/to/SKILL.md` / `--discover-skills` ([reference](docs/REFERENCE.md#selected-skills))
- Manage personal & reviewed project MCP servers via `recode mcp list` / `recode mcp inspect` ([MCP guide](docs/MCP_GUIDE.md))
- Run scriptable JSON sessions via `-x --output-format stream-json` ([JSON reference](docs/REFERENCE.md#json-output-for-scripts))

</details>

---

## Documentation

| Guide | What it covers |
| --- | --- |
| [**Memory, Receipts & Trace Vault**](docs/MEMORY_AND_VAULT.md) | Bitter-Lesson memory, zero-LLM compaction, Continuous Main Chat, `checkpoint` rollback, & RL `.zip` bundles |
| [**V2 Benchmarks (`RESULTS_V2.md`)**](RESULTS_V2.md) · [**V1 Log**](RESULTS.md) | 1,521-trial benchmark suite, ablations, CIs, and failure analysis |
| [**Getting Started**](docs/GETTING_STARTED.md) · [**Explained**](docs/EXPLAINED.md) | Installation, providers, permissions, and plain-English tour |
| [**Live Dashboard & Editors**](docs/DASHBOARD.md) | Mac app, VS Code / Neovim launchers, wallpapers, Trace Vault, & Browser OS |
| [**Swarm Guide**](docs/SWARM_GUIDE.md) · [**Workspace Goals**](docs/IMORB.md) | Multi-agent workflows and containerized durable goals |
| [**Safety & Boundaries**](docs/SAFETY.md) · [**CLI Reference**](docs/REFERENCE.md) | Sandboxing, credential redaction, limits, and complete flags |
| [**Architecture**](docs/ARCHITECTURE.md) · [**Tools**](docs/TOOLS.md) · [**Docs Index**](docs/README.md) | Crate boundaries, tool specs, MCP setup, and contributing |

You can also browse the local [Fumadocs site](docs-site/README.md) (`cd docs-site && npm ci && npm run dev`) or open the offline [interactive field guide](docs/explorer.html).

---

## Security & Scope Boundaries

- **Permissions matter:** Direct CLI invocation defaults to permissive execution unless you pass `--gate dev` / `--gate ask --booth required` (or `--full-auto`). The dashboard defaults to `Guarded · Ask`.
- **Sandbox scope:** Native OS sandboxes confine writes and network access; `--gate dev` / `--full-auto` hard-deny reading known credential directories (`.ssh`, `.aws`, `.env*`, etc.).
- **Redaction is defense-in-depth:** Deterministic scrubbing strips recognized API keys, tokens, emails, IPs, and local home paths before storage, search, memory projection, or Trace Vault `.zip` export, though pattern-based redaction cannot guarantee catching custom secret formats.
- **Verification needs judgment:** `auto_verify`, `--verify-before-done`, and Turn Verification Receipts run deterministic syntax/build/test checks, but review diffs before merging or shipping.

See [`docs/SAFETY.md`](docs/SAFETY.md) and [`SECURITY.md`](SECURITY.md) for full details.

---

## License

Dual-licensed under the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT License](LICENSE-MIT), at your option. Adopted procedures under `orbd/agent/skills/` retain their own [MIT notice](orbd/agent/skills/LICENSE).

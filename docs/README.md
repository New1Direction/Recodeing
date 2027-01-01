# Recodeing Documentation

**The frontier coding agent you actually own.** Recodeing ([Changelog (`v1.38.0`)](../CHANGELOG.md)) is an open-source command-line agent and Mac app, written in Rust. Its commands run in your operating system's sandbox with the network off, and a spend ceiling you set holds. Use the Claude, ChatGPT or Gemini plan you already pay for, an API key, or a local Ollama or LM Studio model.

```sh
curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh
```

---

## 1. Start

| Goal | Guide |
| --- | --- |
| Install `recode` + `Recodeing.app`, connect a model, and run your first task | [Quickstart](TRY_IT.md) |
| Watch and reproduce an unscripted `v1.32.0` Walk-Away run (spend cap, sandbox blocks, proof receipt, `recode undo`/`redo`) | [Live Walk-Away Proof](WALKAWAY_PROOF.md) |
| Connect your existing **Claude**, **ChatGPT**, or **Gemini** subscription | [Claude plan](CLAUDE_AGENT.md) · [ChatGPT plan](CHATGPT_PLAN.md) · [Gemini plan](GEMINI_AGENT.md) |
| Understand how Recodeing works in plain English | [Recodeing, explained](EXPLAINED.md) · [FAQ](FAQ.md) |
| Try an offline scripted demo or build from source | [Offline demo & source build](GETTING_STARTED.md) |

---

## 2. Mac App, Swarms, Bots & Team Workflows

| Goal | Guide |
| --- | --- |
| Use the native Mac app, Browser Studio, inline E2E video player, and **Field** browser | [Mac App & Browser Dashboard](DASHBOARD.md) |
| See what an agent did step by step, go back to an earlier step, and try up to 30 other ways from there at once | [Thread Debugger](DEBUGGER.md) |
| Give GPT-6.3 Astra one task and let it work for up to a day | [Persistent mode](PERSISTENT_MODE.md) |
| Coordinate parallel multi-agent **Swarms** (`/swarm`) across isolated Git worktrees | [Multi-Agent Swarms](SWARM_GUIDE.md) |
| Run persistent background **Bots** for GitHub PR checks, Linear issues, and Slack | [Background Bots](BOTS.md) |
| Host a 24/7 private Linux + Tailscale HTTPS cloud server (`recode cloud serve`) | [Self-Hosted Cloud Server](CLOUD.md) |
| Enforce Git-committed team spend/sandbox rules and generate PR proof receipts | [Team Policies & PR Proofs](TEAM_AND_PROOF.md) |
| Research with checked quotes, design pages, draw charts and diagrams, build scroll stories, and run experiments (`/research`, `/design`, `/visualize`, `/cinematic`, `/autoresearch`, `/investigate-mistakes`) | [Built-in riffs](RIFFS.md) |
| Newer features, which keep fewer of the command line's limits: the app builder (`/recode-app-sdk.js`), **remote agents**, shared rooms and phone pairing | [App Studio, remote agents & Phone](STUDIO_AND_CLOUD.md) |

---

## 3. CLI, Editors & Customization

| Goal | Guide |
| --- | --- |
| See what acts differently after an update from 1.31.0 | [Upgrading](UPGRADING.md) |
| Look up every CLI flag (`--full-auto`, `--until`, `--on-refusal`, `--effort`) and slash command | [CLI Reference](REFERENCE.md) |
| Look up a setting, its default, or a `RECODE_*` environment variable | [Settings and environment variables](SETTINGS.md) |
| Run Recodeing inside **Zed**, **VS Code**, **Neovim**, or **T3 Code** | [Editor Integrations (ACP)](ACP.md) |
| Connect external **MCP** tool servers or publish versioned pages with **Pressings** | [MCP Guide](MCP_GUIDE.md) · [Pressings](PRESSINGS.md) |
| Run frontier models in minimal single-tool **Unplugged** mode | [Unplugged Mode](UNPLUGGED.md) |
| Try **Solo**, a second agent in one small native program, with file-and-conversation rewind, forks and swarms in one process | [Recodeing Solo](SOLO.md) |
| Customize the glass/material looks, your own wallpaper, and color themes | [Looks & Materials](MATERIALS.md) · [Wallpapers](WALLPAPERS.md) · [Themes](THEMES_AND_MODS.md) |

---

## 4. Safety, Benchmarks & Architecture

| Goal | Guide |
| --- | --- |
| Understand macOS Seatbelt / Linux sandboxing, blocked `git push`, secret redaction, and hard USD spend ceilings | [Safety & Boundaries](SAFETY.md) · [What a taken-over model can do](SAFETY_SUITE.md) · [OS Sandbox](SANDBOX.md) · [Decision Kernel](KERNEL.md) |
| Run the simulated cost benchmark (`recode bench --offline`): it calls no model and compares Recodeing with its own savings turned off | [Benchmark method and limits](BENCHMARKS.md) |
| See what Recodeing itself costs per edit, build and test loop, and measure it again | [Loop latency](LOOP_LATENCY.md) |
| See the working rules a coding agent should follow, measured from real Fable 5 and Opus 4.8 sessions | [Operating playbook](OPERATING_PLAYBOOK.md) |
| Inspect verified project lessons, context compaction, `recode top`, and Uphill targets | [Memory & Saved Sessions](MEMORY_AND_VAULT.md) · [Monitor](MONITOR.md) · [Uphill](UPHILL.md) |
| Explore the Rust workspace crates, tool contracts, and release pipeline | [Architecture](ARCHITECTURE.md) · [Tools](TOOLS.md) · [Contributing](CONTRIBUTING.md) · [Releasing](RELEASING.md) · [Launch Checklist](LAUNCH_CHECKLIST.md) |

---

## Limits

Recodeing defaults to `workspace` permission mode (edits and commands inside your project run without prompting while writes outside the project and destructive or outward-facing commands still ask) and runs shell commands inside the OS sandbox (`--booth required` — Seatbelt on macOS, namespace confinement on Linux, network off by default). Sandboxes do not restrict file reads on Linux, MCP servers run outside the command sandbox, and passing checks or second-model reviews do not guarantee bug-free software. See [Safety & Boundaries](SAFETY.md) and each feature guide's **Limits** section for exact guarantees.

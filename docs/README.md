# Recodeing Documentation

**The frontier coding agent you actually own.** Recodeing ([Changelog (`v1.23.0`)](../CHANGELOG.md)) gives you an open-source Rust CLI, native macOS app (`Recodeing.app` + `◉` menu bar orb), Browser Studio, Cloud Orb Fleet, and QR Pocket Remote — powered by any API key, local Ollama/LM Studio model, or the **Claude, ChatGPT, and Gemini plans** you already pay for.

```sh
curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh
```

---

## 1. Start in 2 Minutes

| Goal | Guide |
| --- | --- |
| Install `recode` + `Recodeing.app`, connect a model, and run your first task | [2-Minute Quickstart](TRY_IT.md) |
| Connect your existing **Claude**, **ChatGPT**, or **Gemini** subscription | [Claude plan](CLAUDE_AGENT.md) · [ChatGPT plan](CHATGPT_PLAN.md) · [Gemini plan](GEMINI_AGENT.md) |
| Understand how Recodeing works in plain English | [Recodeing, explained](EXPLAINED.md) · [FAQ](FAQ.md) |
| Try an offline scripted demo or build from source | [Offline demo & source build](GETTING_STARTED.md) |

---

## 2. App Studio, Cloud Orbs & Team Workflows

| Goal | Guide |
| --- | --- |
| Build full-stack apps (**✨ New App**, `/recode-app-sdk.js`), run **Cloud Orbs**, share **Multiplayer** rooms, or pair your phone via **QR** | [App Studio, Cloud Orbs & Phone](STUDIO_AND_CLOUD.md) |
| Use the native Mac app, Browser Studio, inline E2E video player, and **Field** browser | [Mac App & Browser Dashboard](DASHBOARD.md) |
| Coordinate parallel multi-agent **Swarms** (`/swarm`) across isolated Git worktrees | [Multi-Agent Swarms](SWARM_GUIDE.md) |
| Run persistent background **Bots** for GitHub PR checks, Linear issues, and Slack | [Background Bots](BOTS.md) |
| Host a 24/7 private Linux + Tailscale HTTPS cloud server (`recode cloud serve`) | [Self-Hosted Cloud Server](CLOUD.md) |
| Enforce Git-committed team spend/sandbox rules and generate PR proof receipts | [Team Policies & PR Proofs](TEAM_AND_PROOF.md) |

---

## 3. CLI, Editors & Customization

| Goal | Guide |
| --- | --- |
| Look up every CLI flag (`--full-auto`, `--until`, `--on-refusal`, `--effort`), slash command, and JSON setting | [CLI Reference](REFERENCE.md) |
| Run Recodeing inside **Zed**, **VS Code**, **Neovim**, or **T3 Code** | [Editor Integrations (ACP)](ACP.md) |
| Connect external **MCP** tool servers or publish versioned pages with **Pressings** | [MCP Guide](MCP_GUIDE.md) · [Pressings](PRESSINGS.md) |
| Run frontier models in minimal single-tool **Unplugged** mode | [Unplugged Mode](UNPLUGGED.md) |
| Customize the 12 glass/material looks, 24 live wallpapers, and color themes | [Looks & Materials](MATERIALS.md) · [Wallpapers](WALLPAPERS.md) · [Themes](THEMES_AND_MODS.md) |

---

## 4. Safety, Benchmarks & Architecture

| Goal | Guide |
| --- | --- |
| Understand macOS Seatbelt / Linux sandboxing, blocked `git push`, secret redaction, and hard USD spend ceilings | [Safety & Boundaries](SAFETY.md) · [OS Sandbox](SANDBOX.md) · [Decision Kernel](KERNEL.md) |
| Reproduce `-34.1%` token and `-67.5%` spend savings in 1 second (`recode bench --offline`) | [Token & Spend Benchmarks](BENCHMARKS.md) |
| Inspect verified project lessons, context compaction, `recode top`, and Uphill targets | [Memory & Saved Sessions](MEMORY_AND_VAULT.md) · [Monitor](MONITOR.md) · [Uphill](UPHILL.md) |
| Explore the Rust workspace crates, tool contracts, and release pipeline | [Architecture](ARCHITECTURE.md) · [Tools](TOOLS.md) · [Contributing](CONTRIBUTING.md) · [Releasing](RELEASING.md) · [Launch Checklist](LAUNCH_CHECKLIST.md) |

---

## Limits

Recodeing defaults to `workspace` permission mode (edits and commands inside your project run without prompting while writes outside the project and destructive or outward-facing commands still ask) and runs shell commands inside the OS sandbox (`--booth required` — Seatbelt on macOS, namespace confinement on Linux, network off by default). Sandboxes do not restrict file reads on Linux, MCP servers run outside the command sandbox, and passing checks or second-model reviews do not guarantee bug-free software. See [Safety & Boundaries](SAFETY.md) and each feature guide's **Limits** section for exact guarantees.

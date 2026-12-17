# Recodeing documentation

**Start with the idea, try it safely, then go as deep as you need.** Recodeing **`v1.4.0`** pairs a local coding agent (terminal, Mac app, browser dashboard, ACP editor agent) with **1-click Opus 5.5 + Gemini 4 Neon orchestration**, **Interactive Multi-Agent Swarms**, OS-sandboxed command execution, verified turn receipts, Bots, Pressings, and durable workspaces.

![A task moves from parallel scouts to a builder, an optional check, a reviewer, and your decision.](assets/orb-workflow.svg)

## Choose your path

### Start Here
| I want to… | Start here |
| --- | --- |
| See what's new in v1.5 & v1.0 | [Changelog (`v1.6.3`)](../CHANGELOG.md) · [v1.0 Release Notes](V1_RELEASE.md) |
| Try it in five minutes, then say what broke | [Try it](TRY_IT.md) |
| Build it and run an offline demo | [Getting started](GETTING_STARTED.md) |
| Understand Recodeing in plain English | [Recodeing, explained](EXPLAINED.md) |
| Explore the overall architecture & story | [Recodeing and its swarm](OVERVIEW.md) |
| Get quick answers | [Frequently asked questions](FAQ.md) |

### Multi-Agent & Workflows
| I want to… | Start here |
| --- | --- |
| Launch Interactive Swarms (`/swarm`) or CLI proposals (`--swarm`) | [Swarm guide](SWARM_GUIDE.md) |
| Keep a persistent coding bot on one project | [Bots](BOTS.md) |
| Use durable workspaces and goals | [Workspace guide](IMORB.md) |
| Connect tools from another program or service | [MCP guide](MCP_GUIDE.md) |
| Use Recodeing as the agent inside Zed or T3 Code | [ACP agent](ACP.md) |
| Use a Claude plan instead of an API key | [Use a Claude plan (`claude-agent`)](CLAUDE_AGENT.md) |
| Use a Gemini plan instead of an API key | [Use a Gemini plan (`gemini-agent`)](GEMINI_AGENT.md) |
| Use a ChatGPT plan instead of an API key | [Use a ChatGPT plan (`chatgpt`)](CHATGPT_PLAN.md) |

### App & Customization
| I want to… | Start here |
| --- | --- |
| Use the live dashboard, Mac app, and editor launchers | [Live dashboard and editors](DASHBOARD.md) |
| Publish pages from any agent, keep every version, and browse them | [Pressings](PRESSINGS.md) |
| Change looks, glass materials, buttons, and hover styles | [Appearance](MATERIALS.md) |
| Put a live wallpaper behind the dashboard, or write one | [Live wallpapers](WALLPAPERS.md) |
| Customize themes and mods | [Themes and mods](THEMES_AND_MODS.md) |
| Explore the workflow visually offline | [Interactive field guide](explorer.html) |

### Operations, Safety & Benchmarks
| I want to… | Start here |
| --- | --- |
| Understand sandboxing, permissions, redaction, and update checks | [Safety and boundaries](SAFETY.md) |
| Track live spend, cache hit rate, and worktrees (`recode top`) | [Monitor & Worktrees](MONITOR.md) |
| Learn harness output caps and config Git sync | [Harness hygiene & config sync](HARNESS.md) |
| Use Bitter-Lesson memory, RL receipts, or saved sessions | [Memory, receipts and saved sessions](MEMORY_AND_VAULT.md) |
| Score a project with Uphill, set exact targets, and climb them | [Uphill and Climb](UPHILL.md) |
| Read benchmark & ablation numbers | [V2 Benchmarks (`RESULTS_V2.md`)](../RESULTS_V2.md) · [V1 Results](../RESULTS.md) |

### Architecture & Reference
| I want to… | Start here |
| --- | --- |
| Look up flags, commands, JSON streaming, and limits | [CLI reference](REFERENCE.md) |
| Inspect split-screen QA TUI & headless `mcp serve` tools | [QA TUI & `mcp serve`](AGENT_TUI.md) |
| Understand the crates, tools, and kernel | [Architecture](ARCHITECTURE.md), [tools](TOOLS.md), [names and status](NAMES.md), [decision kernel](KERNEL.md) |
| Read product direction & remaining gaps | [Product direction](PRODUCT_DIRECTION.md) · [Competitive roadmap](COMPETITIVE_GAPS.md) |
| Change, verify, or release Recodeing | [Contributing](CONTRIBUTING.md) · [Releasing](RELEASING.md) · [Launch checklist](LAUNCH_CHECKLIST.md) |
| Review remote-worker design notes | [Remote execution note](REMOTE_EXECUTION.md) · [Combined project notes](MERGE_NOTES.md) |

## Interactive Field Guide

The interactive guide is a **local simulation**, not a live view of your agent. Open `docs/explorer.html` in a browser after cloning or downloading the repository, or serve it locally:

```sh
python3 -m http.server 8000 --bind 127.0.0.1 --directory docs
```

Then visit `http://127.0.0.1:8000/explorer.html` and stop the server with Ctrl-C when finished. This uses only your local loopback connection; the page does not contact a model or provider.

## The two Swarm modes at a glance

1. **Interactive Swarms (`/swarm` or **Swarms** tab):** Dynamic Coordinator + specialist workers communicating on a live `@mention` board, editing in optional isolated Git worktrees (`share` / `branch`) with live tool streaming, visual Captures, Inspector diff & merge, and an animated Flow & Mentions Graph.
2. **CLI Swarm Proposals (`--swarm`):** Fixed isolated workflow where two read-only investigators inspect code and tests, a builder edits a separate copy, an optional check runs in a sandbox or VM, and a reviewer inspects the diff before you plan and apply.

## Safety defaults and limits

Recodeing defaults to `workspace` permission mode (works inside the project without asking) and confines shell commands inside the OS sandbox (`--booth required` — Seatbelt on macOS, confinement on Linux). Pass `--gate ask`, `--gate dev` (unreadable `.ssh`, `.aws`, `.env*`), `--no-push`, or `--full-auto` when appropriate. Snapshots are not operating-system sandboxes, and neither model reviews, redaction rules, nor passing checks guarantee correctness. See [safety and boundaries](SAFETY.md) and the [CLI reference](REFERENCE.md) for the exact boundaries.

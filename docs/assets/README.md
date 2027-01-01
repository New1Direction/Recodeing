# Documentation visuals

| File | Purpose |
| --- | --- |
| `readme-hero.webp` | The README's first picture: a scene rendered in Blender (Cycles), with the project's own 3D model of Recodeing-chan and the phone booth of the [landing page](https://new1direction.github.io/Recodeing/). The screen in it is a screenshot of the terminal UI, recorded with VHS from the real program (main after `v1.38.0`, started without flags). The model is scripted (`--mock`) on a small Rust project; the file read, the edits and `cargo test` in the sandbox ran for real, and all 5 tests passed. |
| `walkaway-proof.gif` | Live, unscripted VHS terminal recording of `recode 1.32.0` (`claude-agent/claude-sonnet-5-5`, macOS Seatbelt) demonstrating pre-flight `--max-cost 0.10` refusal at 0 requests, a real `--full-auto --max-cost 2.00` fix (`$0.0296`) with `.env`, `curl`, and `git push` blocked, `recode proof --verify auto`, and `recode undo` / `recode redo`. Companion video: `walkaway-proof.mp4`; still of the receipt & undo/redo step: `walkaway-proof-receipt.png`. Reproducible via `examples/walkaway-proof/setup.sh` and `docs/WALKAWAY_PROOF.md`. |
| `orb-swarm-hero.png` | AI-generated conceptual artwork of a team around a shared workspace. |
| `orb-workspace.png` | AI-generated conceptual artwork for the plain-English explainer. |
| `hero-studio-v19.png` | Framed 2x Retina (`2000×1280`) hero screenshot of `v1.9` running a multi-file coding turn beside **Live Split App Preview** + `RecodeDB`. |
| `cloud-orbs-and-phone.png` | Framed 2x Retina (`2000×1140`) side-by-side showcase of the remote agents window and **QR Phone Pairing** (local ISO 18004 SVG QR). Taken before both were renamed: the windows in the picture are still titled "Cloud Orb Fleet" and "2-Second QR Phone Pairing". No test times phone pairing. |
| `live-dashboard.png` | Framed 2x Retina screenshot of the `v1.9` workspace dashboard with `Space Grotesk` typography, Studio top bar, and a completed multi-file turn. |
| `studio-showcase.jpg` | Four `v1.9` Studio screenshots: Home with the `✦ Studio` menu open, standalone Browser Studio running Live Split App Preview + `RecodeDB`, the remote agents window, and QR Phone Pairing. Taken before both were renamed: the picture still shows the old names, "Cloud Orb Fleet" and "2-Second QR Phone Pairing". |
| `swarms-graph.png` | Screenshot of the `v1.9` Interactive Swarms Flow & Mentions Graph over the offline demo swarm (`recode dashboard --demo`), showing member lanes and the timeline scrubber. |
| `sota-composer.png` | Screenshot of the `v1.9` composer Orchestrator popover over the offline demo (`recode dashboard --demo`), showing Agent modes and 1-click `Opus 5.5 + Gemini 4 Neon` presets. |
| `files-ide.png` | Screenshot of the multi-tab Files & Editor IDE with folder tree, syntax highlighting, `⌘F` Find & Replace, and `⌘L` Ask Chat. |
| `history-threads.png` | Screenshot of the frameless History & Parallel Worktree Threads view. |
| `rules-tools.png` | Screenshot of the frameless Rules & Tools view (`AGENTS.md`, skills, `.recode/toolbox`, routing, and hooks). |
| `browser-os.png` | Screenshot of standalone Browser Studio (`?mode=web`) running Live Split App Preview and built-in `RecodeDB` in-browser with zero server. |
| `looks.jpg` | Four screenshots of the offline demo (`recode dashboard --demo`), one per look: Event Horizon, Koi Pond, Northern Lights and Night Surf. |
| `appearance.jpg` | Screenshot of the Appearance menu over the offline demo, with the Night Surf look in use. |
| `pressings.jpg` | Screenshot of the Pressings gallery in a scripted dashboard (`--mock`) with the built-in Midnight Rain look, showing three sample pages as cards with their previews. |
| `studio-and-cloud.svg` | Diagram of `v1.9` App Studio (`/recode-app-sdk.js`), OS-sandboxed Work Receipts + inline E2E video, dirty-tree teleport to remote agents, Multiplayer Rooms, and QR Phone Pairing. |
| `everyday-journey.svg` | Diagram of the everyday `v1.9` flow from connecting a plan or key to App Studio or `/swarm`, OS sandbox + spend fuse execution, Work Receipts, and remote agent / QR Phone delivery. |
| `interactive-swarms.svg` | Diagram of `v1.9` Interactive Multi-Agent Swarms (`/swarm`): cross-provider Coordinator, `@mention` board, reactive wakeups, isolated git worktrees, and Inspector **Verify & Merge**. |
| `orb-workflow.svg` | Editable diagram of the CLI `--swarm` proposal flow (parallel scouts, builder, optional check, reviewer, and handoff). |
| `recodeing-hero.png` | Original AI-generated editorial artwork made for the documentation. It is conceptual, not an architecture diagram. |
| `swarm-flow.svg` | Editable diagram of the CLI `--swarm` pipeline stages (investigation, build, optional check, review, and handoff). |
| `copy-boundaries.svg` | Editable diagram of the original project, frozen base, builder work copy, and optional check copy. |
| `durable-swarm.svg` | Editable diagram of durable workspace goals (`recode imorb`), budget confirmation, parallel scouts, builder, and reviewer. |
| `mcp-flow.svg` | Editable diagram of external stdio/HTTP MCP servers and `127.0.0.1` loopback subscription bridges passing through Recodeing's permission gate. |
| `sota-orchestration.svg` | Diagram of Recodeing `v1.9` 1-click Opus 5.6 + Gemini 4 Neon orchestration, sandbox gate, and automatic `Second Ear` diff review. |
| `auth-and-providers.svg` | Diagram of all supported subscription plans (`claude-agent`, `gemini-agent`, `chatgpt`), API keys, and local servers converging into one runtime. |
| `release-and-benchmarks.svg` | Visual chart of 62-task V2 suite efficiency (`1,521` Sonnet trials), APFS CoW staging speed, reproducible `recode bench` `-67.5%` spend / `83.0%` prompt-cache hit rate, and `37 MB` binary footprint. No guide shows this chart. Its token means count a timed-out trial as 0 tokens, so they are low by an amount the records cannot recover (`RESULTS_V2.md`), and the `recode bench` figures are simulated. |

## SVG Design System (Linear × OpenCode)

All architecture diagrams and charts in this directory share a unified dark monochrome palette tuned for GitHub Dark (`#0d1117`) and `docs-site`:

| Token | Hex | Usage |
| --- | --- | --- |
| Canvas | `#09090b` | Outer card canvas (`rx="16"`, `1px` `#27272a` frame) with `24px` subtle dot grid |
| Surface | `#111114` | Standard diagram cards (`1px` `#27272a` stroke, `rx="12"`) |
| Elevated | `#16161b` | Terminal / highlighted cards (`1px` `#3f3f46` stroke, `#fafafa` CTA badge) |
| Primary Ink | `#fafafa` / `#a1a1aa` / `#71717a` | Headings, body copy, and monospace micro-eyebrows / footnotes |
| Active Signal | `#10b981` / `#34d399` | Primary flow lines, active adapters, and verified status pills (`#0b1f19` fill) |
| Audit / Loop Signal | `#818cf8` / `#a5b4fc` | Dashed feedback loops, `Second Ear` audits, and optional check branches (`#15152a` fill) |

Connector geometry rule: when 2+ source cards feed one target box, merge them on a shared vertical bus with a single junction dot and enter the target with **one single horizontal arrow** (never parallel colliding arrowheads).

The AI-generated artwork illustrates an idea; it is not a screenshot or evidence of capabilities.
`looks.jpg`, `appearance.jpg` and `pressings.jpg` were taken in the Mac app's engine (WebKit) at
twice the window size, in a scratch home with no account connected. They, `live-dashboard.png`
and `hero-demo.mp4` were taken before the built-in wallpaper scenes and the appearance presets
were removed, and still show them.
The SVGs use text, paths, and local system fonts only. Their descriptions are included inside the
files, and the accompanying guides explain the same flows in text. When behavior changes, update
the diagrams and their adjacent explanations together.

## Limits

The visuals simplify the implementation. In particular, a project copy is not an operating-system
sandbox, the local swarm's workers run on one machine, and a model review does not guarantee
correctness. Recodeing includes an optional remote runner; the `recode imorb` goal workflow
does not currently dispatch steps to it.
See [safety and boundaries](../SAFETY.md) and the [CLI reference](../REFERENCE.md).

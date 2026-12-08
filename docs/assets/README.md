# Documentation visuals

| File | Purpose |
| --- | --- |
| `orb-swarm-hero.png` | AI-generated conceptual artwork of a team around a shared workspace. |
| `orb-workspace.png` | AI-generated conceptual artwork for the plain-English explainer. |
| `live-dashboard.png` | Screenshot of the workspace dashboard with `Space Grotesk` typography, crystal orb controls, and a completed agent turn. |
| `files-ide.png` | Screenshot of the multi-tab Files & Editor IDE with folder tree, syntax highlighting, `⌘F` Find & Replace, and `⌘L` Ask Chat. |
| `history-threads.png` | Screenshot of the frameless History & Parallel Worktree Threads view. |
| `rules-tools.png` | Screenshot of the frameless Rules & Tools view (`AGENTS.md`, skills, `.recode/toolbox`, routing, and hooks). |
| `browser-os.png` | Screenshot of the zero-install Browser OS (`?mode=web`) running with in-browser OPFS edits. |
| `looks.jpg` | Four screenshots of the offline demo (`recode dashboard --demo`), one per look: Event Horizon, Koi Pond, Northern Lights and Night Surf. |
| `appearance.jpg` | Screenshot of the Appearance menu over the offline demo, with the Night Surf look in use. |
| `pressings.jpg` | Screenshot of the Pressings gallery in a scripted dashboard (`--mock`) with the built-in Midnight Rain look, showing three sample pages as cards with their previews. |
| `everyday-journey.svg` | Diagram of the proposed everyday experience for beginners and developers; not all steps are implemented. |
| `orb-workflow.svg` | Editable diagram of the local swarm's parallel scouts, builder, optional check, reviewer, and handoff. |
| `recodeing-hero.png` | Original AI-generated editorial artwork made for the documentation. It is conceptual, not an architecture diagram. |
| `swarm-flow.svg` | Editable diagram of the swarm's investigation, build, optional check, review, and handoff. |
| `copy-boundaries.svg` | Editable diagram of the original project, base, work, and optional check copies. |
| `sota-orchestration.svg` | Diagram of Recodeing v1.4 1-click Opus 5.5 + Gemini 4 Neon orchestration, sandbox gate, and automatic `Second Ear` diff review. |
| `auth-and-providers.svg` | Diagram of all supported subscription plans (`claude-agent`, `gemini-agent`, `chatgpt`), API keys, and local servers converging into one runtime. |
| `release-and-benchmarks.svg` | Visual chart of 62-task V2 suite efficiency (`1,521` Sonnet trials), APFS CoW staging speed, and `v1.0 → v1.4` binary/JS footprint. |

The AI-generated artwork illustrates an idea; it is not a screenshot or evidence of capabilities.
`looks.jpg`, `appearance.jpg` and `pressings.jpg` were taken in the Mac app's engine (WebKit) at
twice the window size, in a scratch home with no account connected.
The SVGs use text, paths, and local system fonts only. Their descriptions are included inside the
files, and the accompanying guides explain the same flows in text. When behavior changes, update
the diagrams and their adjacent explanations together.

## Limits

The visuals simplify the implementation. In particular, a project copy is not an operating-system
sandbox, the local swarm's workers run on one machine, and a model review does not guarantee
correctness. Recodeing includes an optional remote runner; the `recode imorb` goal workflow
does not currently dispatch steps to it.
See [safety and boundaries](../SAFETY.md) and the [CLI reference](../REFERENCE.md).

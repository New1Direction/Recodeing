# Names

This map describes the local `recode` CLI. Recodeing's workspace runtime also has names and
features, including orbs, receipts, and an optional remote runner; a status here does not describe
that runtime. See [Recodeing, explained](EXPLAINED.md) and the [workspace guide](IMORB.md).

Recodeing is the project. `recode` is the command. A **take** is one recorded conversation with the agent.

The name sounds like "recording", so every feature borrows a word from a recording studio. Each name below
comes with one plain sentence, because the studio word is flavor and the sentence is the contract.

This file maps selected Amp features to their Recodeing names. It is not an exhaustive or live
inventory of Amp. The **Status** column describes the original local CLI and is updated when code
lands, not before.

Status values: `built` (code and tests are in this repo), `partial` (works, with the listed gap), `planned`
(designed, not written), `not planned` (out of scope, with the reason).

## The product

| Amp | Recodeing | In plain words | Status |
| --- | --- | --- | --- |
| Amp | **Recodeing** (`recode`) | A coding agent that runs in your terminal. The CLI supports Anthropic, OpenAI Responses and text-and-tool chat with local servers or OpenRouter; see `README.md` for limits. | partial |
| ampcode.com web app | **Live dashboard** (`recode dashboard`) | One local live conversation with startup settings, questions, approvals and a partial event-based receipt; no saved takes or swarm view. | partial |
| Amp credits, Hobby / Megawatt / Gigawatt | none | You bring your own model keys. There is no billing. | not planned |
| Chronicle (news feed) | **Liner notes** | The changelog. | planned |

## Conversations

| Amp | Recodeing | In plain words | Status |
| --- | --- | --- | --- |
| Thread (`T-<uuid>`) | **Take** (`tk_<ulid>`) | A locally saved conversation; it can be resumed after a completed turn or a crash, not after a turn that failed or was stopped. | partial |
| Thread feed, Activity | **Reel** | The CLI lists recent takes and searches saved takes; richer browsing is not yet wired. | partial |
| Thread search DSL | **Reel search** | `--search-takes` searches indexed text and supports filters such as `label:`, `repo:` and `after:`; results omit snippets. | partial |
| Thread title | **Take title** | `--rename-take ID --title TEXT` names a saved conversation; lists show its title. | partial |
| Labels, pin | **Tags**, **pin** | Organize takes. | planned |
| Archive | **Shelve** | Hide a take from the reel without deleting it. | planned |
| Snooze | **Hold** | Hide a take until it needs you. | planned |
| `@file` mention | `@file` | `--context-file` includes a file with a new conversation's first prompt or a swarm task; inline mentions are not wired. | partial |
| `@@thread` mention | `@@take` | `--context-take` carries a bounded text snapshot from a named saved take in the same project; inline mentions are not wired. | partial |
| Read Thread | **Playback** | With separate opt-in, the agent reads bounded text pages from a visible take in the same project. | partial |
| Find Thread | **Find takes** | An opted-in agent searches indexed text from visible takes in the current project and receives bounded previews. | partial |
| Manual context compaction | **Reviewed bounce** | Review and apply a person's summary or optional single- or multi-request model draft, with offline source inspection, while preserving history and guidance. | partial |
| (no Amp equivalent) | **Comp** | In unplugged mode the model edits its own context through a checked file; edits are stored as copies behind a bounce point. | partial |
| Automatic compaction at 90% | **Bounce** | When context is nearly full, older turns are replaced by short chapter pointers (or a model summary with `bounce.mode` `llm`) and the take carries on. Starts at 90% of the window by default, earlier if the model charges more past a prompt size. | built |
| Handoff | **Splice** | Start a fresh take with a bounded snapshot from a named take; no summary is generated and the original provider history is not resumed. | partial |
| Fork (removed from Amp) | **Alt take** | Branch a take. The dashboard forks from any reply, and `/rewind` in the terminal UI and the plain session goes back to before any of your messages. The terminal has no fork, and the files are not branched. | partial |
| Thread import (Claude Code, Codex, ...) | **Remaster** | Import a conversation recorded by another agent. | planned |
| Thread export (`.md`, JSON) | **Export** | The CLI exports a redacted text-only Markdown reading aid; JSON and restorable exports are not wired. | partial |
| Share, visibility levels | **Share** | Who can see a take: `private`, `studio`, `link`. | planned |
| Multiplayer threads | **Jam** | Several agents and several people on one live canvas in a swarm. Not in one take's chat: a guest's message waits for the host, who passes it on. | partial |
| Artifacts | **Pressings** | Pages a take produces and publishes, with every version, in a gallery on this Mac. | partial |
| (no Amp equivalent) | **Tape** | A tamper-evident journal of everything a take did, in `korg-ledger@v1`. | planned |

## Talking to the agent

| Amp | Recodeing | In plain words | Status |
| --- | --- | --- | --- |
| The Dial: `low` `medium` `high` `ultra` | **Gain**: `clean` `warm` `hot` `overdrive` | How much model you put on the task. Fixed once a take starts. | planned |
| Speed: Standard, Fast, Plaid | **Tempo**: `steady` `brisk` | Pay more for faster output where the provider offers it. | planned |
| Claude Code mode | none | Runs another vendor's agent inside the product. | not planned |
| (no Amp equivalent; Codex `/goal`) | **Keep rolling** (`--until`) | A turn goes on until a check command passes, up to a time limit, or until the agent says it needs you. | partial |
| (no Amp equivalent) | **Unplugged** (`--unplugged`) | A short descriptive prompt, one shell tool, a meter after each step and comp, inside the same booth, gate and budget. Command line only. | partial |
| Steer | **Punch-in** | In live JSON sessions, a message sent mid-turn lands after the current model reply and its tool results. | partial |
| Queue | **Line-up** | In live JSON sessions, a message waits until the turn ends. | partial |
| Interrupt (`Esc Esc`) | **Cut** | Ctrl-C requests cancellation during normal turns and swarm runs; evaluation, standalone batches and resuming an interrupted turn are not yet wired. | partial |
| Command palette (`Ctrl+O`) | **Board** | One searchable list of every command. | planned |
| Status line, cost, context | **Meter** | Shared model-call limits and per-request JSON usage; warns near a known context limit, while missing counts and dollar cost remain unknown. | partial |
| Saved prompts, custom commands | **Presets** | Reusable prompts stored as Markdown files. | planned |
| Execute mode (`-x`) | **One-shot** (`recode -x`) | Run one prompt with no UI and print the answer; approval questions are unavailable. | partial |
| Stream JSON | **Line out** (`recode-line@v1`) | One JSON object per line for scripts. | Partial: live text input supports steering, cut, unsend and shutdown after a turn; live deltas planned |
| Capability discovery | **Capabilities** (`recode-cli-capabilities@v59`) | Describe built-in integration modes without a model call. | available |
| SDK (TypeScript, Python) | **librecode** | A C header and a Rust crate that drive `recode` over line out. | planned |
| IDE connect | **Editor launchers** | VS Code and Neovim can start the dashboard or terminal. VS Code can offer a selected excerpt for review before it is added to a task; Neovim does not send a selection. | partial |
| (no Amp equivalent) | **ACP agent** (`recode acp`) | Zed, T3 Code and other Agent Client Protocol editors run Recodeing over stdio: streamed answers, tool calls, permission requests, cancel, reopening a saved conversation, undo and redo. Not yet tried in those editors; no session list, images or client MCP servers. See [ACP.md](ACP.md). | partial |

## The agent's helpers

| Amp | Recodeing | In plain words | Status |
| --- | --- | --- | --- |
| Task (subagent) | **Overdub** | Opt-in read-only helpers investigate in parallel; editable helpers can return separate bounded proposals from temporary copies. Single helpers can run in the background during the turn. | partial |
| — | **Swarm** (`recode --swarm`) | Investigators, a builder and a reviewer work on a separate copy, with optional repair, a phase journal and reviewed handoff; see README for limits. | partial |
| — | **Evaluation** (`recode --eval`, `recode evaluate prepare`, `recode evaluate record`, `recode evaluate compare`) | Prepare and compare fixtures from two agents with self-reported conditions, or compare one builder with the swarm. | partial |
| — | **Worker batch** (`recode --worker-batch`, `--local-workers`) | Run bounded local snapshot reads explicitly or let an agent or swarm role request them; remote workers are not wired. | partial |
| Async Task | **Background overdub** | The parent keeps working while the helper runs. On a saved take, recovery delivers any committed report once and marks unfinished helpers lost. | built |
| Custom agents, agent modes | **Players** | Named agent definitions: a model, instructions and a tool list. | planned |
| Rush, Smart, Deep | **Quick**, **Standard**, **Thorough** | Which helpers the agent has in the dashboard: none in Quick and Standard, several in Thorough. In the terminal they work alike. `/mode quick` and `/mode rush` both work; settings and stored data keep the ids `rush`, `smart`, `deep`. | built |
| Oracle | **Second-model review** | A stronger model asked for a second opinion, a plan or a review. Called Second Ear before; `--pair` and the stored names are unchanged. | planned |
| Finder (search agent) | **Needle** | A fast helper that finds code by meaning, not just by text. | planned |
| Librarian | **Digger** | A helper that reads code in other repositories. | planned |
| Painter | **Sleeve** | Generates or edits an image. | planned |
| View Media (was Look At) | **Scope** | Looks at an image, PDF or screenshot. | planned |
| Ask User Choice | **Ask** | The agent stops and offers you two to five options. | planned |
| Agent-to-agent threads | **Crosstalk** | A take starts other takes, messages them and waits for them. | planned |
| Puck | **Producer** | An assistant that starts takes, watches them and reports. | planned |
| Spaces | **Lounge** | Team chat with a coordinating agent. | not planned |
| Huddle | **Intercom** | Voice calls. | not planned |

## Tools the model can call

Tool names are plain on purpose. The model reads them thousands of times; a clever name costs accuracy.

| Amp | Recodeing | In plain words | Status |
| --- | --- | --- | --- |
| `shell_command` | `execute_command` | Run a foreground shell command with a bounded timeout; background jobs are not yet wired. | partial |
| `shell_command_status` | `command_status` | Wait for a background command and read its new output. | planned |
| `shell_command_kill` | `stop_command` | Stop a background command and its children. | planned |
| `Read` | `read_file` | Read numbered pages and continue long lines in a UTF-8 project file; 8 MiB file limit, bounded output and no symlinks. | partial |
| `create_file` | `write_file` | Create or replace a project file; 256 KiB limit and no symlinks. | partial |
| `edit_file` | `patch` | Replace uniquely matched text in files up to 8 MiB, with whitespace-aware matching and a bounded diff; `replace_all` stops at 10,000 matches. | partial |
| Multi-file edits | `patch` | The same tool: up to 32 replacements across up to eight files, and creating or deleting a file, with preflight checks and explicit partial-outcome handling. It does not parse unified patches. | partial |
| — | `recode patch preview` | Read a prepared edit from stdin and inspect a bounded, guarded diff page without a model or file changes. | partial |
| Preview edits | `patch` with `dry_run: true` | Preview the same bounded edits without writing file contents and bind a later application to a review ID. The ID is not authentication or proof of review. | partial |
| (via `rg` in the shell) | `search_code` | Search with the native regex engine and ignore-aware walking; see README for limits. | partial |
| (via `rg --files`) | `find_files` | Find project files by glob, optionally rank names by fuzzy query, and report bounded or incomplete results. | partial |
| (via `ls`) | `list_files` | List one project directory; at most 1,000 entries. | partial |
| — | `batch_read` | When enabled, batch local snapshot reads with per-call results; temporary copies are a gated effect. | partial |
| `web_search` | `search_web` | Search the web through the service in `web.search`. A riff tool, off until `riffs.web` is on. | partial |
| `read_web_page` | `fetch_page` | Read a public page as text. A riff tool, off until `riffs.web` is on; no PDFs, no scripts. | partial |
| `view_media` | `inspect_media` | Scope. | planned |
| `painter` | `make_image` | Sleeve. A picture from Gemini when a key is set, or a drawn SVG plate. A riff tool. | partial |
| `skill` | `load_riff`, `use_riff_tool` | Load a built-in or personal riff in pieces, and run the tools it brings: `make_chart`, `make_diagram`, `make_scene`, `check_page`, `check_sources`, `research_parallel`, `read_corrections`, `run_trial` and the three above. | partial |
| `skill` | `list_riffs`, `load_riff` | List and load project skill snapshots selected by path or opt-in discovery. | partial |
| `Task` | `delegate_investigation`, `delegate_investigations`, `delegate_edit`, `delegate_edits` | When enabled, ask bounded local helpers for read-only reports or separate editable-copy proposals using the same model and shared request budget. | partial |
| `read_thread` | `playback_take` | Read bounded text pages from a visible same-project take after separate opt-in. | partial |
| `find_thread` | `find_takes` | Search visible saved takes in the current project after explicit opt-in. | partial |
| `create_thread` | `start_take` | Crosstalk. | planned |
| `send_thread_message` | `message_take` | Crosstalk. | planned |
| `get_thread_status` | `take_status` | Crosstalk. | planned |
| `wait_for_threads` | `wait_for_takes` | Crosstalk. | planned |
| `list_agent_modes` | `list_players` | List gain settings and players. | planned |
| `ask_user_choice` | `ask_choice` | Ask for a choice in a terminal or live JSON; a dismissed question ends the turn so the next message answers it, a lost answer stops the turn, and in a one-shot run with nobody to ask the agent is told to decide, say what it chose, and continue. | partial |
| `artifact` | `publish_pressing`, `edit_pressing`, `read_pressing`, `list_pressings`, `get_pressing`, `delete_pressing`, `pressing_guide` | Publish, edit, read and list pressings, and ask for one to be deleted. | partial |
| `tool_search` | `find_tools` | Look up tools that are not loaded yet (large MCP catalogs). | planned |
| `code_exec` (code mode) | none | Runs model-written JavaScript against MCP tools. Needs a JavaScript runtime. | not planned |
| `set_schedule` and friends | `set_loop` and friends | Sequencer. | planned |

## Making it yours

| Amp | Recodeing | In plain words | Status |
| --- | --- | --- | --- |
| `AGENTS.md` | **Charts** (`AGENTS.md`) | Initial user and ancestor guidance is saved as a snapshot; mentions, symlinks and subdirectory guidance are not yet loaded. | partial |
| Skills (`SKILL.md`) | **Riffs** | Run one by typing `/name`; list candidates, inspect and select snapshots, or opt in to project discovery. Explicit selections can be bound to a review ID; skill programs do not start automatically. | partial |
| Plugins (TypeScript, on Bun) | **Pedals** | Small programs in any language that sit in the signal chain: they see each tool call and can pass, change or block it. | planned |
| Plugin events | **Taps** | `take.start`, `turn.start`, `tool.call`, `tool.result`, `turn.end`. | planned |
| Toolboxes (legacy) | **Rack** | Drop an executable in a folder and it becomes a tool. | planned |
| MCP | MCP | Select personal servers with `--mcp-server NAME` or approved project servers with `--project-mcp-server NAME`. Rust callers can attach a hub. | partial |
| Workspace MCP approval | `recode mcp approve`, `recode mcp revoke` | Record or remove project-server approval without starting a server. Separate `recode mcp project-trust` commands manage MCP-only project trust; both decisions are needed to start a project server. | partial |
| Checks, `amp review` | **Soundcheck** | Review rules in Markdown, run against a diff. | planned |
| Permissions (rule engine) | **Gate** | File and command tools use the gate; CLI modes support interactive approvals. The CLI reads `gate.mode` and `booth.mode` from your own settings file and gate rules and hooks from both settings files. | partial |
| Secret redaction | **Bleep** | Recognized credential shapes are redacted before sending or storage; the policy cannot recognize every secret. | partial |
| Model routing | **Routing** | Which model each **channel** (`main`, `ear`, `needle`) is sent to. `bounce` labels summaries in the journal and has no route of its own. | planned |
| Settings (`amp.*`) | **Settings** | `~/.config/recode/settings.json` and `.recode/settings.json`. | planned |
| Keymap, leader key | **Keymap** | Rebind any key, with chords. | planned |
| Managed settings, SSO, SCIM | none | Enterprise administration. | not planned |

## Where the work runs

| Amp | Recodeing | In plain words | Status |
| --- | --- | --- | --- |
| Local executor | **Live room** | Tools run on your machine, in your checkout. | planned |
| Orb (cloud sandbox per thread) | **Sandbox** (`--booth`) | Commands can use OS write and network confinement; private worktrees and protected subpaths are not yet wired. Messages say "sandbox"; the flag and settings keep the name `booth`. | partial |
| Orb sizes, Amp-hosted compute | none | Recodeing does not rent you machines. A booth runs on hardware you own. | not planned |
| Orb, started from the web app | **Remote agent** | An agent the dashboard starts on a Fly.io machine, an SSH Docker host or a local worktree, one per task. Routes, branches and files keep the old word (`/api/orbs/`, `orb/<id>`, `orb-fleet.js`). | partial |
| `.agents/setup`, `.agents/resume` | the same files | Prepare a booth, and wake it. Setup never sees secrets. | planned |
| `.amp/services.yaml` | `.recode/services.yaml` | Long-running services a booth should keep up. | planned |
| Portal | **Preview link** | A private HTTPS link to a dev server port on your cloud host, with tap to comment. Cloud mode only (`recode cloud serve`); the URL path stays `/portal/`. | partial |
| (no Amp equivalent) | **Field** | An isolated Chrome in the dashboard, with Take Over and per-site permissions, that you and WebMCP agents in the dashboard's browser can drive; the agent in a take has no browser tools yet. | partial |
| Desktop (remote screen) | none | | not planned |
| (no Amp equivalent) | **Solo** (`recode-solo`) | A second, native agent in one small program: snapshots, waiting and many agents in one process. See [SOLO.md](SOLO.md). | partial |
| Runner (`amp --no-tui`) | **Deck** (`recode deck`) | A machine that waits for takes from the Control Room and plays them. | planned |
| Box (always-on app host) | **Always-on app** | A small web app kept running on your cloud server and changed by chat. Cloud mode only; the URL path stays `/box/`. | partial |
| macOS Satellite | **Build Mac** | A Mac connected over Tailscale that runs macOS and iOS builds. Cloud mode only. | partial |
| Secrets and env vars | **Lockbox** | Named secrets, stored `0600`, given to commands only as environment. | planned |
| Cross-Client Access (remote control) | **Talkback** | Send a message to a running take from the browser or another terminal. | planned |

## Shipping the change

| Amp | Recodeing | In plain words | Status |
| --- | --- | --- | --- |
| Changes pane | **Mix** | A local swarm has bounded previews, JSON inspection, and a versioned plan handoff; there is no general live changes pane. | partial |
| Ship | **Release** | Commit and open a pull request. | planned |
| Push to Branch | **Send** | Commit and push, no pull request. | planned |
| Review | **Audition** | Ask the agent to review the mix. | planned |
| Restack, Sync | **Align** | Rebase the take's branch onto its base. | planned |

## Scheduling

| Amp | Recodeing | In plain words | Status |
| --- | --- | --- | --- |
| Automations, schedules | **Sequencer** | A take that runs again on a schedule (`RRULE`). | planned |
| Plugin webhooks | **Triggers** | An HTTP call that starts or wakes a take. | planned |
| GitHub, GitLab, Linear, Slack subscriptions | **Feeds** | | not planned |
| Native apps (macOS, iOS, Android) | none | | not planned |

## Names we deliberately did not use

`orb`, `portal`, `puck`, `pilot`, `recall`, `receipt`, `seal`, `rewind`, `anchor`, `genome`, `campaign`,
`arena` already mean something in korg, korgex, the workspace runtime or another repo, or are Amp's own words.
`Rush`, `Smart`, `Deep`, `box` and `satellite` are Amp's words too, and no longer appear in the app; old ids,
flags and URL paths keep them so saved settings and links still work. The dashboard's "Cloud Orbs"
became remote agents for the same reason. Made-up names such as Rebot, Trace Vault, Second Ear and
UltraSpeed were replaced in the app by plain words: the assistant, Saved sessions, second-model review
and Faster runs.
`patch` was rejected for port forwarding because in a coding tool it already means a diff.
The agent browser was called Aside until another company shipped an AI browser by that name; it is now Field. The `aside` side-request channel, which nothing used, was removed.

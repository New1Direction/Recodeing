# Names

Recodeing is the project. `recode` is the command. A **take** is one recorded conversation with the agent.

The name sounds like "recording", so every feature borrows a word from a recording studio. Each name below
comes with one plain sentence, because the studio word is flavor and the sentence is the contract.

This file maps every Amp feature (as Amp exists in November 2026) to its Recodeing name. The **Status** column
says what is in this repository today. It is updated when code lands, not before.

Status values: `built` (code and tests are in this repo), `partial` (works, with the listed gap), `planned`
(designed, not written), `not planned` (out of scope, with the reason).

## The product

| Amp | Recodeing | In plain words | Status |
| --- | --- | --- | --- |
| Amp | **Recodeing** (`recode`) | A coding agent that runs in your terminal. The CLI supports Anthropic, OpenAI Responses and a small set of tools; see `README.md` for limits. | partial |
| ampcode.com web app | **Control Room** (`recoded`) | A local server you host yourself that shows takes in a browser. | planned |
| Amp credits, Hobby / Megawatt / Gigawatt | none | You bring your own model keys. There is no billing. | not planned |
| Chronicle (news feed) | **Liner notes** | The changelog. | planned |

## Conversations

| Amp | Recodeing | In plain words | Status |
| --- | --- | --- | --- |
| Thread (`T-<uuid>`) | **Take** (`tk_<ulid>`) | A locally saved conversation; completed turns can be resumed, interrupted ones cannot yet. | partial |
| Thread feed, Activity | **Reel** | The CLI lists recent takes; query and search UI are not yet wired. | partial |
| Thread search DSL | **Reel search** | `label:`, `repo:`, `after:` filters plus full-text search. | planned |
| Labels, pin | **Tags**, **pin** | Organize takes. | planned |
| Archive | **Shelve** | Hide a take from the reel without deleting it. | planned |
| Snooze | **Hold** | Hide a take until it needs you. | planned |
| `@file` mention | `@file` | Attach a file to your message. | planned |
| `@@thread` mention | `@@take` | Point the agent at another take. | planned |
| Read Thread | **Playback** | The agent reads another take and pulls out what matters. | planned |
| Find Thread | **Find takes** | The agent searches the reel. | planned |
| Automatic compaction at 90% | **Bounce** | When context is nearly full, the take is mixed down to a summary and carries on. | planned |
| Handoff | **Splice** | Start a fresh take that begins with a summary of this one. | planned |
| Fork (removed from Amp) | **Alt take** | Branch a take from any message. | planned |
| Thread import (Claude Code, Codex, ...) | **Remaster** | Import a conversation recorded by another agent. | planned |
| Thread export (`.md`, JSON) | **Export** | Write a take out as Markdown or JSON. | planned |
| Share, visibility levels | **Share** | Who can see a take: `private`, `studio`, `link`. | planned |
| Multiplayer threads | **Jam** | More than one person in the same take. | not planned |
| Artifacts | **Pressings** | Documents a take produces and publishes. | planned |
| (no Amp equivalent) | **Tape** | A tamper-evident journal of everything a take did, in `korg-ledger@v1`. | planned |

## Talking to the agent

| Amp | Recodeing | In plain words | Status |
| --- | --- | --- | --- |
| The Dial: `low` `medium` `high` `ultra` | **Gain**: `clean` `warm` `hot` `overdrive` | How much model you put on the task. Fixed once a take starts. | planned |
| Speed: Standard, Fast, Plaid | **Tempo**: `steady` `brisk` | Pay more for faster output where the provider offers it. | planned |
| Claude Code mode | none | Runs another vendor's agent inside the product. | not planned |
| Steer | **Punch-in** | A message sent mid-turn lands after the current step. | planned |
| Queue | **Line-up** | A message that waits until the turn ends. | planned |
| Interrupt (`Esc Esc`) | **Cut** | Stop the turn now. | planned |
| Command palette (`Ctrl+O`) | **Board** | One searchable list of every command. | planned |
| Status line, cost, context | **Meter** | Shared model-call and requested-output limits with observed token counts; dollar cost and context remain unknown. | partial |
| Saved prompts, custom commands | **Presets** | Reusable prompts stored as Markdown files. | planned |
| Execute mode (`-x`) | **One-shot** (`recode -x`) | Run one prompt with no UI and print the answer; approval questions are unavailable. | partial |
| Stream JSON | **Line out** (`recode-line@v1`) | One JSON object per line, in and out, for scripts. | planned |
| SDK (TypeScript, Python) | **librecode** | A C header and a Rust crate that drive `recode` over line out. | planned |
| IDE connect | **Tether** | The editor tells the agent which file and selection you are on. | not planned |

## The agent's helpers

| Amp | Recodeing | In plain words | Status |
| --- | --- | --- | --- |
| Task (subagent) | **Overdub** | A helper with its own context that does one job and reports back. | planned |
| (no Amp equivalent) | **Swarm** (`recode --swarm`) | Investigators, a builder and a reviewer work on a separate copy, with optional repair, a phase journal and reviewed handoff; see README for limits. | partial |
| (no Amp equivalent) | **Evaluation** (`recode --eval`) | Compare one builder and the swarm on small, versioned file-editing fixtures. | partial |
| (no Amp equivalent) | **Worker batch** (`recode --worker-batch`) | Run bounded read-only calls against two named local snapshot workers; remote workers are not wired. | partial |
| Async Task | **Background overdub** | The same, without waiting for it. | planned |
| Custom agents, agent modes | **Players** | Named agent definitions: a model, instructions and a tool list. | planned |
| Oracle | **Second Ear** | A stronger model asked for a second opinion, a plan or a review. | planned |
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
| `Read` | `read_file` | Read a UTF-8 project file, with line numbers; 256 KiB limit and no symlinks. | partial |
| `create_file` | `write_file` | Create or replace a project file; 256 KiB limit and no symlinks. | partial |
| `edit_file` | `edit_file` | Replace exact text with ambiguity checks; looser matching and diff output are not yet wired. | partial |
| `apply_patch` | `patch_files` | Apply a multi-file patch. | planned |
| (via `rg` in the shell) | `search_code` | Search with the native regex engine and ignore-aware walking; see README for limits. | partial |
| (via `rg --files`) | `find_files` | Find files by glob or fuzzy name. | planned |
| (via `ls`) | `list_files` | List one project directory; at most 1,000 entries. | partial |
| `web_search` | `search_web` | Search the web. | planned |
| `read_web_page` | `fetch_page` | Fetch a page as Markdown. | planned |
| `view_media` | `inspect_media` | Scope. | planned |
| `painter` | `make_image` | Sleeve. | planned |
| `skill` | `load_riff` | Load a riff into the conversation. | planned |
| `Task` | `overdub` | Start an overdub. | planned |
| `read_thread` | `playback_take` | Playback. | planned |
| `find_thread` | `find_takes` | Find takes. | planned |
| `create_thread` | `start_take` | Crosstalk. | planned |
| `send_thread_message` | `message_take` | Crosstalk. | planned |
| `get_thread_status` | `take_status` | Crosstalk. | planned |
| `wait_for_threads` | `wait_for_takes` | Crosstalk. | planned |
| `list_agent_modes` | `list_players` | List gain settings and players. | planned |
| `ask_user_choice` | `ask_choice` | Ask. | planned |
| `artifact` | `pressing` | Read, write and publish a pressing. | planned |
| `tool_search` | `find_tools` | Look up tools that are not loaded yet (large MCP catalogs). | planned |
| `code_exec` (code mode) | none | Runs model-written JavaScript against MCP tools. Needs a JavaScript runtime. | not planned |
| `set_schedule` and friends | `set_loop` and friends | Sequencer. | planned |

## Making it yours

| Amp | Recodeing | In plain words | Status |
| --- | --- | --- | --- |
| `AGENTS.md` | **Charts** (`AGENTS.md`) | Initial user and ancestor guidance is saved as a snapshot; mentions, symlinks and subdirectory guidance are not yet loaded. | partial |
| Skills (`SKILL.md`) | **Riffs** | Folders of instructions and scripts, loaded only when needed. Reads the standard `SKILL.md`. | planned |
| Plugins (TypeScript, on Bun) | **Pedals** | Small programs in any language that sit in the signal chain: they see each tool call and can pass, change or block it. | planned |
| Plugin events | **Taps** | `take.start`, `turn.start`, `tool.call`, `tool.result`, `turn.end`. | planned |
| Toolboxes (legacy) | **Rack** | Drop an executable in a folder and it becomes a tool. | planned |
| MCP | MCP | Open standard. The name stays. | planned |
| Workspace MCP approval | `recode mcp approve` | A repo's MCP servers do not start until you approve them. | planned |
| Checks, `amp review` | **Soundcheck** | Review rules in Markdown, run against a diff. | planned |
| Permissions (rule engine) | **Gate** | File and command tools use the gate; CLI modes support interactive approvals, but settings and hooks are not wired in. | partial |
| Secret redaction | **Bleep** | Recognized credential shapes are redacted before sending or storage; the policy cannot recognize every secret. | partial |
| Model routing | **Routing** | Which model each **channel** (`main`, `bounce`, `ear`, `needle`, `scope`, `sleeve`) is sent to. | planned |
| Settings (`amp.*`) | **Settings** | `~/.config/recode/settings.json` and `.recode/settings.json`. | planned |
| Keymap, leader key | **Keymap** | Rebind any key, with chords. | planned |
| Managed settings, SSO, SCIM | none | Enterprise administration. | not planned |

## Where the work runs

| Amp | Recodeing | In plain words | Status |
| --- | --- | --- | --- |
| Local executor | **Live room** | Tools run on your machine, in your checkout. | planned |
| Orb (cloud sandbox per thread) | **Booth** | Commands can use OS write and network confinement; private worktrees and protected subpaths are not yet wired. | partial |
| Orb sizes, Amp-hosted compute | none | Recodeing does not rent you machines. A booth runs on hardware you own. | not planned |
| `.agents/setup`, `.agents/resume` | the same files | Prepare a booth, and wake it. Setup never sees secrets. | planned |
| `.amp/services.yaml` | `.recode/services.yaml` | Long-running services a booth should keep up. | planned |
| Portal | **Window** | A local URL that reaches a service running inside a booth. | planned |
| Desktop (remote screen) | none | | not planned |
| Runner (`amp --no-tui`) | **Deck** (`recode deck`) | A machine that waits for takes from the Control Room and plays them. | planned |
| Box (always-on app host) | **Stage** | | not planned |
| macOS Satellite | none | | not planned |
| Secrets and env vars | **Lockbox** | Named secrets, stored `0600`, given to commands only as environment. | planned |
| Cross-Client Access (remote control) | **Talkback** | Send a message to a running take from the browser or another terminal. | planned |

## Shipping the change

| Amp | Recodeing | In plain words | Status |
| --- | --- | --- | --- |
| Changes pane | **Mix** | Everything a take changed, as a diff, in a sensible reading order. | planned |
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
`arena` already mean something in korg, korgex, ImOrb or another repo of ours, or are Amp's own words.
`patch` was rejected for port forwarding because in a coding tool it already means a diff.

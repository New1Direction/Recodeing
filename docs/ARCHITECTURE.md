# Architecture

**In the local Recodeing agent, the model proposes work, Rust coordinates it, C handles native
operations, and the C++ engine finds and changes text.** Recodeing's workspace runtime provides
durable goals through a host control plane; its legacy operating-system code is
documented in the [merge notes](MERGE_NOTES.md).

This document is the map. The two C headers and the `recode-core` crate are the contracts.

## Three languages, three jobs

| Layer | Language | Lives in | Job | Why this language |
| --- | --- | --- | --- | --- |
| Native | C11 | `native/` | Run processes (pipes, pty, process groups, timeouts) and say what they used, confine them (the booth), wait until a file was written to, say how tight memory is, make a copy of a folder that shares its data, and compute the tape's hashes | These are system-call jobs. C is the operating system's own interface, with no runtime between us and `posix_spawn`, Seatbelt or Landlock |
| Engine | C++20 | `engine/` | Regex, parallel code search, globs, fuzzy ranking, diff and patch, HTML to Markdown | CPU-heavy text work over many files: threads, tight loops over bytes, no I/O policy |
| Core | Rust | `crates/` | Everything else: models, the agent loop, tools, the gate, storage, MCP, the UI | Async I/O, strict types at every boundary, and one place where memory safety is the default |
| Workspace runtime | Rust and TypeScript | `orbd/` | Durable goals, host control, workspaces and the optional runner | The workspace host's control plane |

Within Recodeing's local crates, `recode-ffi` is the boundary to C and C++. The imported runtime
retains pre-existing `unsafe` OS calls; new unsafe code belongs in `recode-ffi`.

`solo/` is a second program beside the ones above: [`recode-solo`](SOLO.md), a complete agent in C++20 that links
`native/` and `engine/` and none of the crates. It is an exception to the table's division of labour.

## Crates

Every crate has a level: the contracts (`recode-core`, `recode-kernel`), the parts, the runtime (`recode-agent`), the
interfaces (`recode-tui`, `recode-server`, `recode-acp`) and the programs, `orbd` among them. A crate may depend on the
levels under its own, and parts on each other. Interfaces may not depend on each other, so a rule two of them need has
to live in a part. [`scripts/crate_deps.py`](../scripts/crate_deps.py) checks that, and keeps this drawing and the last
column of the table true. An arrow means that a crate of one level uses a crate of the other.

<!-- drawn by scripts/crate_deps.py --update -->
```mermaid
flowchart TD
    program["<b>Programs</b><br/>orbd, recode, wasm, xtask"]
    interface["<b>Interfaces</b><br/>acp (optional), server (optional), tui"]
    runtime["<b>Runtimes</b><br/>agent"]
    part["<b>Parts</b><br/>orbd-runner, bots (optional), debugger, decider, ext, ffi, gate, line, llm, mcp, press, store, studio (optional), tape, tools"]
    contract["<b>Contracts</b><br/>core, kernel"]
    native["<b>native/</b> in C11, <b>engine/</b> in C++20"]
    solo["<b>recode-solo</b>, an agent of its own in C++20"]
    program --> interface
    program --> runtime
    program --> part
    program --> contract
    interface --> runtime
    interface --> part
    interface --> contract
    runtime --> part
    runtime --> contract
    part --> contract
    part -- recode-ffi --> native
    solo --> native
```
<!-- end of the drawing -->

| Crate | Job | Depends on |
| --- | --- | --- |
| `recode-core` | Types and traits. No I/O | nothing |
| `recode-ffi` | Builds `native/` and `engine/`; safe wrappers | core |
| `recode-kernel` | Decisions as pure functions: no `std`, no heap, no `unsafe`, no dependencies. So far the run budget ([KERNEL.md](KERNEL.md)) | nothing |
| `recode-llm` | Provider adapters over raw HTTP (Anthropic, OpenAI Responses, Chat Completions, Gemini), ChatGPT plan sign-in (`chatgpt`), local Claude & Gemini CLI harnesses (`claude-agent`, `gemini-agent`), one provider setup for every front end (`connect`), the models each provider lists now (`live_models`), SSE framing and repair, routing, mock provider | core, gate |
| `recode-tape` | `korg-ledger@v1` writer and verifier, content refs, `recode-redact@v1`, the look at what a push sends, commits and merges that lose no work | core, ffi |
| `recode-store` | SQLite: takes, messages, runs, the reel, full-text search | core |
| `recode-gate` | The pipeline every tool call crosses | core, ffi |
| `recode-ext` | Settings files, charts, riffs (on disk and built in, with matching and composition), presets, pedals | core |
| `recode-studio` | The engines behind the built-in riffs: charts, diagrams, scroll scenes, page measurements, evidence checks, experiments, image providers, web reading. Decides no permission | core |
| `recode-mcp` | MCP client behind one small trait | core, ext, ffi, tape |
| `recode-debugger` | The Thread Debugger's data: the recording an agent writes while it works (`recode-trace@v1`), and the index that is made from it and from the journal | core, ext, ffi, store, tape |
| `recode-decider` | Adapter and offline evaluator for a local closed-choice server. The dashboard's `Auto` mode asks it which way to route a prompt; the agent does not use it. See its README for limits | core |
| `recode-tools` | The built-in tools (`docs/TOOLS.md`), and the browser that opens a project's pages | core, ext, ffi, gate, tape |
| `recode-press` | Pressings: pages agents publish, kept with every version and served sandboxed | core, tape |
| `recode-bots` | Persistent coding agents: one lasting conversation, a lead agent and a controller | core, ffi, tape |
| `recode-agent` | The loop: turns, dispatch, punch-in, bounce, overdubs, players | core, debugger, ext, ffi, gate, kernel, llm, mcp, press, store, studio (optional), tape, tools |
| `recode-line` | Line out (`recode-line@v1`) | core |
| `recode-tui` | The terminal UI | agent, core, ext, mcp, tape, tools |
| `recode-server` | Loopback-only, single-session browser bridge for the live line protocol | bots, core, debugger, decider, ext, ffi, gate, kernel, line, llm, mcp, press, store, tape, tools |
| `recode-acp` | Recodeing as an Agent Client Protocol agent, for editors, over stdio | agent, core, ext, gate, tape |
| `recode` | The binary: argument parsing and wiring | acp (optional), agent, bots (optional), core, ext, ffi, gate, line, llm, mcp, press, server (optional), store, tape, tools, tui |
| `recode-wasm` | The coding harness inside the in-browser build: files in memory, diffs, checkpoints | nothing |
| `xtask` | Build chores. None yet | nothing |
| `orbd` | The workspace runtime in `orbd/`: durable goals, host control and workspaces. Hides secrets and reads commands by the rules of the crates above; where it answers otherwise, `orbd/tests/shared_rules.rs` names the case | orbd-runner, core, gate, tape |
| `orbd-runner` | Runs allowlisted build and test jobs for `orbd` on another computer. Rust only, so that it builds there without a C compiler | nothing |

`recode-core::paths::sensitive_project_component` and `sensitive_project_path` supply conservative
shared checks for swarm copies and VM packaging. They are not exhaustive secret detectors; both
paths also scan file contents for recognized credentials before writing their copies.


## What keeps it so

CI runs those that need no build on every pull request and on every push to `main`, whatever changed
(`scripts/check-light.sh`), and the others when what they look at changed. `scripts/check.sh` runs all but `check-ui.sh` and the last
two here. Each names the file and says what to do. The tests of `orbd` that start containers need a computer that is
thrown away afterwards: [the Docker workflow](../.github/workflows/orbd-docker.yml) runs them on a disposable GitHub runner
for pull requests from this repository that change the runtime, its container image or the workflow. Maintainers
can also start it manually.

| Check | Fails when |
| --- | --- |
| [`crate_deps.py`](../scripts/crate_deps.py) | A crate depends on a level above its own, or an interface on another interface; the drawing or the table above is out of date |
| [`feature_map.py`](../scripts/feature_map.py), and a test in `crates/recode` | A command, flag, setting, tool, route, provider, crate or source file belongs to no feature in [features.json](features.json); something in the core depends on something experimental; a feature names the wrong part of the build, or no test |
| [`check-ui.sh`](../scripts/check-ui.sh), in CI | The page's TypeScript has a type error, or a built page file is not what its source gives. It needs `bun` and the network, so `check.sh` leaves it out |
| [`experimental_uses.py`](../scripts/experimental_uses.py) | Stable code begins to use a module that only experimental features have. It reads the source; the uses from before are [listed](../scripts/experimental-uses-baseline.txt), and that list may only get shorter |
| [`released_names.py`](../scripts/released_names.py) | A feature, a name that the last release gave people or other programs, or a member of Solo's protocol is gone without a word on what to use instead; a new optional or experimental feature states no limits or no test |
| [`page_calls.py`](../scripts/page_calls.py) | The dashboard page asks for an address that the server does not have |
| Solo's end-to-end tests, with [`spec.py`](../solo/tests/spec.py) | An event, a method or a receipt differs from [its specification](../spec/recode-solo-v1.md). `recode-line@v1` is held to its own by golden files |
| [`file_lines.py`](../scripts/file_lines.py) | A source, style or page file over 800 lines grows |
| [`test_error_codes.py`](../scripts/test_error_codes.py) | An error type has no code, or a crate gets one more function for others that answers with a plain text for an error |
| [`upgrade_check.py`](../scripts/upgrade_check.py), with a build | What an earlier release saved does not open, reads differently or cannot go on |
| [`budgets.py`](../bench/budgets.py), with a release build | A program got larger, uses more memory, sends a longer first request or starts slower. Every build that has figures in [budgets.json](../bench/budgets.json) is compared |

**To add a feature:** write its entry in [features.json](features.json): its tier, the part of the build that holds it,
what it depends on, its tests and, outside the core, its limits. If it can be left out of a build, it needs an entry in
`crates/recode/src/optional.rs` too, so that a build without it says so.

## One turn

1. A front end sends `AgentCommand::Send`. The agent appends a user message to the take.
2. The agent builds a `ModelRequest`: the system prompt (stable parts first), every message so
   far, the tool list in a fixed order. Assistant messages go back to the provider that wrote
   them exactly as they arrived (`Origin::wire`).
3. `recode-llm` sends the request once and receives `StreamEvent`s. The JSON CLI can report
   content-free response activity; it buffers the response text until the complete reply is checked.
   If a provider reports that another model answered, the agent records the substitution without
   its untrusted name or reply and stops before exposing the reply or running its tools. It checks
   stop details as well as message content for recognized credentials before storing either.
4. When the reply ends with tool calls, each call crosses the gate. The gate can allow it, change
   its input, block it with a reason, or ask the person.
5. Allowed calls run, in parallel where their effects allow. Commands go through the C process
   runner, inside a booth when one is configured. Searches and edits go through the C++ engine.
6. Every result goes back in **one** user message, in call order. In a live JSON session, queued
   punch-in messages are appended after those results and before the next request.
7. Steps 2 to 6 repeat until the model stops asking for tools, a limit is reached, or the person
   cuts the turn. A punch-in already waiting after a final reply can start another request in the
   same turn if a request slot remains.
8. Model and tool calls can be written to the tape where it is wired. When the next request would
   come near the model's context window, a summary takes the place of the older part of the
   conversation: between two of these steps, or after the turn
   ([Compaction](MEMORY_AND_VAULT.md#compaction)).

## Where things live on disk

| What | Path |
| --- | --- |
| User settings | `~/.config/recode/settings.json` |
| User riffs, presets | `~/.config/recode/{riffs,presets}/` |
| Project settings | `<project>/.recode/settings.json` |
| Project riffs, presets, checks | `<project>/.recode/{riffs,presets,checks}/`; skills can be inspected offline, selected by path, or discovered with an opt-in flag |
| Guidance | `AGENTS.md` in every directory from the working directory up to `$HOME`, plus `~/.config/recode/AGENTS.md` |
| The reel (index) | `~/.local/share/recode/recode.db` |
| One take | `~/.local/share/recode/takes/<take>/` with `tape.jsonl` and `blobs/` |
| Secrets (lockbox) | `~/.local/share/recode/secrets.json`, mode `0600` |
| ChatGPT plan sign-in | `~/.local/share/recode/chatgpt-auth.json`, mode `0600`; see `docs/CHATGPT_PLAN.md` |
| Claude plan state | `~/.local/share/recode/claude-agent.json`, mode `0600` (non-secret metadata only); see `docs/CLAUDE_AGENT.md` |
| Gemini plan state | `~/.local/share/recode/gemini-agent.json`, mode `0600` (non-secret metadata only); see `docs/GEMINI_AGENT.md` |
| Files made ready for another program, and profiles of page checks | `~/.local/share/recode/{work,browser}/`, each for as long as it is needed |
| Logs | `~/.cache/recode/logs/recode.log` |

`RECODE_HOME` moves all of it under one directory. Tests always set it.

## Contracts

| Contract | Where it is defined | Used for |
| --- | --- | --- |
| `korg-ledger@v1` | The korg repository's spec. Implemented from scratch in `native/src/tape*.c` and checked against the frozen vectors | The tape |
| `recode-redact@v1` | `crates/recode-tape/src/redact.rs`, and the same rules in `solo/src/redact.cpp`. Test cases for both: `crates/recode-tape/tests/recode-redact-v1.json` | Redaction before hashing: `korg-redact@v1`, the korg repository's spec, except that a reference to a secret and a number of up to four digits are left alone. A stricter look (`redact/strict.rs`, `strict_cases` in the same file) is for text made to be shown or searched: proof cards, the pull request of a walk away, the search index of `orbd` |
| `recode-guarded-files@v1` | `crates/recode-tape/tests/recode-guarded-files-v1.json`; the rules are in `crates/recode-gate/src/guarded.rs` and `solo/src/guard.cpp` | Test cases for both engines: which files the file tools may not write or read, and where the two differ |
| `recode-key-stores@v1` | `crates/recode-tape/tests/recode-key-stores-v1.json`; the same two files | Test cases for both engines: which files a command in the sandbox may not read |
| `recode-command-guard@v1` | `crates/recode-tape/tests/recode-command-guard-v1.json`; the rules are in `crates/recode-gate/src/command.rs` with its folder `command/`, and in `solo/src/harm.cpp` | Test cases for both engines: which command lines run, ask or are refused in each mode, and where the two differ |
| `recode-retries@v1` | `crates/recode-tape/tests/recode-retries-v1.json`; the rules are in `crates/recode-llm/src/http.rs` and `http/failure.rs` and `solo/src/client.cpp` | Test cases for both engines: whether a request that a provider answers with an error is sent again, after what wait, and where the two differ |
| `recode-prices@v1` | `crates/recode-tape/tests/recode-prices-v1.json`; the rules are in `crates/recode-llm/src/caps.rs` and `solo/src/models.cpp` | Test cases for both engines: what a request costs, from the counts a provider reports |
| `recode-dollars@v1` | `crates/recode-tape/tests/recode-dollars-v1.json`; the rules are in `crates/recode-core/src/dollars.rs`, `crates/recode-server/ui/dollars.js` and `solo/src/models.cpp` | Test cases for both engines and the page: how an amount of dollars is written for people |
| `recode-run-budget@v1` | `crates/recode-tape/tests/recode-run-budget-v1.json`; the rules are in `crates/recode-kernel/src/budget.rs` and `solo/src/client.cpp` | Test cases for both engines: which requests a run may still send, and where the two differ |
| `recode-going-back@v1` | `crates/recode-tape/tests/recode-going-back-v1.json`; the rules are in `crates/recode-ext/src/turn_undo.rs` with its folder `turn_undo/`, and in `solo/src/restore.cpp` | Test cases for both engines: which files are as before after turns are taken back, which stay because a person changed them, and where the two differ |
| `recode-line@v1` | `spec/recode-line-v1.md` | Line out: one JSON object per line |
| `recode-trace@v1` | `spec/recode-trace-v1.md`; written by `crates/recode-debugger/src/trace.rs` | What an agent did in a chat and when, one JSON array a line, only added to; redacted, not authenticated |
| `recode-debugger-index@v1` | `crates/recode-debugger/src/index/schema.sql` | The index that the debugger makes of a recording and the saved chat. A cache: one of another version is made again |
| `recode-branches@v1` | `crates/recode-server/src/debugger_api/branches/group.rs` | What a person asked for when they forked a chat in the debugger, and how far each branch is. One of another version is not touched |
| `recode-cli-capabilities@v59` | `crates/recode/src/line/capabilities.rs` | Built-in dashboard, provider options, JSON, multi-file edits, steering, questions, skills, history, delegation, handoff, MCP and recovery capabilities; does not probe accounts, permissions or sandboxes |
| `recode-undo@v1` | `crates/recode/src/undo_cli.rs` | What `recode undo --json` and `recode redo --json` did, refused or listed: turn IDs, the start of the person's message, and file names, never file contents |
| `recode-chatgpt-auth@v1` | `crates/recode-llm/src/chatgpt/store.rs` | The ChatGPT plan sign-in file: host id, issued client id and tokens, owner-only; plain text, no keychain, not checked with OpenAI when read |
| `recode-claude-agent@v1` | `crates/recode-llm/src/claude_agent/mod.rs` | Non-secret Claude plan (`claude-agent`) connection state and cached model metadata; credentials stay in Claude Code |
| `recode-gemini-agent@v1` | `crates/recode-llm/src/gemini_agent/mod.rs` | Non-secret Gemini plan (`gemini-agent`) connection state and cached model metadata; credentials stay in Gemini CLI |
| `recode-model-lists@v1` | `crates/recode-llm/src/live_models/saved.rs` | The models each provider listed when it was last asked, with the address and the time; in the cache folder, no key in it, checked again when it is read |
| `recode-dashboard@v2` | `crates/recode-server/src/session_socket.rs` | Redacted selected startup settings, local bridge lifecycle and input errors alongside `recode-line@v1`; no provider readiness verification, remote or multi-session control |
| `recode-editor-context@v1` | `crates/recode/src/dashboard.rs` | One bounded, explicitly selected editor excerpt for review before inclusion in a task; redaction is not guaranteed to find every secret |
| `recode-patch-review@v3` | `crates/recode-tools/src/files/patch.rs` | A paged preview and optional content-bound ID for the multi-file edit tool, including the rendered redacted diff; v1 and v2 IDs require a new preview. The ID is not authentication or proof of review |
| `recode-patch-preview-cli@v1` | `crates/recode/src/patch_review.rs` | Offline, user-requested JSON wrapper for one guarded preview page; not authentication or proof of review |
| `recode-take-context@v1` | `crates/recode/src/context_take.rs` | Redacted, bounded text snapshot of an explicitly named prior take; not an authenticated or complete transcript |
| `recode-take-search@v1` | `crates/recode-agent/src/history.rs` | Project-path-scoped search results with bounded redacted index previews; not authenticated or complete |
| `recode-take-playback@v1` | `crates/recode-agent/src/history.rs` | Separately enabled, bounded pages of visible same-project conversation text; not authenticated or complete |
| `recode-compaction-review@v1`, `recode-compaction-result@v1` | `crates/recode/src/compaction.rs` | Offline review and checked application of a person's summary; neither authenticates the source or proves completeness |
| `recode-compaction-draft@v1` | `crates/recode/src/compact_draft.rs` | A model-generated, redacted draft and review ID; no automatic application or assurance of quality |
| `recode-compaction-source@v1` | `crates/recode/src/compact_draft.rs` | Offline preview and optional ID binding the redacted application-level draft input; not authentication |
| `recode-compaction-page@v1`, `recode-compaction-cursor@v1`, `recode-compaction-revision@v1` | `crates/recode/src/compact_page.rs`, `compaction.rs` | Bounded pages and revision-bound continuation of effective context; no authentication or proof of review |
| `recode-compaction-paged-draft@v1` | `crates/recode/src/compact_batch.rs` | Explicitly bounded page summaries and merge, followed by a reviewable summary; not automatic compaction or proof of quality |
| `recode-compaction-paged-plan@v1`, `recode-compaction-paged-plan-identity@v1` | `crates/recode/src/compact_batch.rs` | Offline request count and optional redacted-input plan binding; no model call, authentication or actual-cost estimate |
| `recode-skill-inventory@v1` | `crates/recode/src/skill_inventory.rs` | Bounded project-only candidate paths and incomplete-scan status; not an inspection or selection |
| `recode-skill-review@v1` | `crates/recode-agent/src/skills.rs` | Redacted snapshots and an optional ID binding selected skills to a project path; not authentication |
| `recode-mcp-fingerprint@v2` | `crates/recode-mcp/src/config.rs` | Project MCP approval identity; version 1 approvals require renewed approval |
| `recode-mcp-inventory@v1` | `crates/recode/src/mcp.rs` | Offline view of configured MCP server preflight and stored approval state |
| `recode-mcp-personal-inventory@v1` | `crates/recode/src/mcp.rs` | Offline list of personal MCP server preflight states |
| `recode-mcp-inspection@v1` | `crates/recode/src/mcp.rs` | Offline review of one MCP server definition and its fingerprint |
| `recode-mcp-personal-inspection@v1` | `crates/recode/src/mcp.rs` | Offline review of the personal definition used by `--mcp-server` |
| `recode-mcp-personal-review@v1` | `crates/recode/src/mcp.rs` | Optional binding of a personal server, project root, definition and startup timeout |
| `recode-mcp-review@v1` | `crates/recode/src/mcp.rs` | Project- and definition-bound review ID required to record approval |
| `recode-mcp-project-trust@v1` | `crates/recode-mcp/src/trust.rs` | Optional library trust for a canonical project directory and its filesystem identity; separate from server approval |
| `recode-riff-trace@v1` | `crates/recode-agent/src/riff_engine/trace.rs` | What riffs did in a take, one JSON object per line: matched, loaded, tool, helper, routed. Names, sizes, times and counts only; not a transcript |
| `recode-evidence@v1` | `crates/recode-studio/src/evidence.rs` | Claims, quotes and sources that `check_sources` can save; shows that quotes are in their sources, not that sources are right |
| `recode-study@v1` | `crates/recode-studio/src/trial.rs` | A study in `.recode/experiments/<name>/study.json`: its plan and every trial |
| `recode-project-file-trust@v1` | `crates/recode-mcp/src/trust.rs` | Review IDs for trust in one project file's exact bytes (toolbox scripts, sandbox presets), kept in the project trust file |
| `recode-mcp-project-trust-inspection@v1`, `recode-mcp-project-trust-result@v1` | `crates/recode/src/mcp.rs` | Offline review and updates to scoped project MCP trust |
| `recode-mcp-approval-result@v1` | `crates/recode/src/mcp.rs` | Offline result of recording a reviewed project-server approval |
| `recode-mcp-revocation-result@v1` | `crates/recode/src/mcp.rs` | Offline result of removing a stored project-server approval |
| `recode-pedal@v1` | `spec/recode-pedal-v1.md` | Pedals: JSON-RPC over a child process's stdin and stdout. A specification: nothing starts one yet |
| `recode-rack@v1` | `spec/recode-rack-v1.md` | Rack tools: an executable that describes itself and runs. A specification: nothing starts one yet |
| `recode-eval@v2`, `recode-project-eval@v3`, `recode-code-eval@v4` | `crates/recode-agent/src/eval.rs` | Results from the default, multi-file, and VM-backed C comparison suites; configuration numbers are compared exactly, and observed hard-linked project files and uncertain VM exits remain unscored |
| `recode-fixture-comparison-input@v2`, `recode-fixture-comparison@v3` | `crates/recode/src/evaluation.rs` | Offline preparation and operator-described two-agent comparison with per-pair self-reported metric differences; separates unscored pairs and does not authenticate run conditions |
| `recode-worker-batch@v1`, `@v2`, `@v3`, `recode-worker-report@v1`, `@v2`, `@v3`, `recode-worker-snapshot@v1` | `crates/recode-agent/src/swarm/workers.rs` | Bounded local read-only dispatch, results and snapshot identities; v2 adds file discovery and long-line continuation, and v3 adds fuzzy file ranking; no network transport |
| `recode-swarm-progress@v1`, `recode-swarm-summary@v1` and `@v2` | `crates/recode-agent/src/swarm/progress.rs` | Local phase journal and content-free counts/check flags; v2 identifies an optional retained host-check input; neither is authenticated |
| `recode-swarm-plan@v4` | `crates/recode-agent/src/swarm/handoff.rs` | Input to the reviewed plan ID, including the check-comparison result, copied-context paths and modes, and bounded clean-content fingerprints; older plan IDs require a fresh review |
| `recode-swarm-handoff@v1` | `crates/recode-agent/src/swarm/handoff.rs` | JSON view of a reviewed local plan, file hashes, check status, and bounded diff; not authenticated |
| `recode-swarm-context@v3` | `crates/recode-agent/src/swarm/handoff.rs` | Optional bounded comparison of unchanged copied files with the target project; reports unbound contents and does not bind the result; unauthenticated and non-atomic |
| `recode-swarm-inspection@v1` | `crates/recode/src/swarm_inspect.rs` | JSON view of local phase and application journals, summary availability, and a redacted preview; not authenticated |
| `recode-canvas@v1` | `crates/recode-server/src/jam/canvas.rs` | The log of a swarm's shared canvas: one JSON object a line, only added to; not authenticated |
| `recode-helper-batch@v2` | `crates/recode-agent/src/delegate.rs` | Ordered results from a bounded batch of read-only helpers sharing a filtered local snapshot: each row `ok` with its report, or `failed` with a code |
| `recode-edit-proposal@v5` | `crates/recode-agent/src/delegate.rs` | Bounded untrusted helper diff, usage and separate content and permission-bit source comparisons; no automatic source application or authentication |
| `recode-edit-batch@v5` | `crates/recode-agent/src/delegate.rs` | Separate v5 proposals and bounded final-content comparisons for exact-path overlaps; no automatic merge, authentication, or application |
| Native ABI v1 | `native/include/recode_native.h` | Rust to C |
| Engine ABI v1 | `engine/include/recode_engine.h` | Rust to C++ |

The public `recode-server::DashboardConfig` now requires `intro: SessionIntro` and
`exit_after_session: bool` from Rust callers. Startup details are selected configuration rather
than verified provider readiness. The browser's in-memory receipt summarizes reported events;
it is not a complete audit. See [dashboard limits](DASHBOARD.md#local-access-and-limits).

The `recode-core` Rust `Question` contract includes a `kind` field to distinguish permission
decisions from assistant choices. Older serialized questions omit `kind` and deserialize as
`permission`; permission serialization still omits it, while choices serialize it as `choice`.
Rust callers constructing `Question` literals must now supply `QuestionKind`. The CLI accepts
choice answers and single-call permission decisions in an interactive terminal or live JSON.
The asynchronous choice and approval channels are separate and cancellable. A choice with no
answer stops the turn; an unavailable approval refuses the call. Live approvals require an exact
offered answer and do not remember permission for later calls. They include the complete proposed
tool input and refuse a review that is oversized or contains recognized credentials or unsafe
display characters. This does not authenticate clients, confine commands, or detect every secret.

The agent can opt a front end into content-free `TurnProgress` callbacks when a provider begins
emitting a response. The JSON CLI turns these into informational notices. The callback contains
only the step number; response text, reasoning and tool drafts remain buffered until the completed
message is checked. A provider can buffer a response or fail after reporting progress.
`TurnObservation::ModelCompleted` reports the last request's usage and known window, even when
the response content is withheld. It is a new public enum variant; exhaustive Rust matches must
handle it. The JSON CLI emits a meter for each completed main request and reconciles shared-budget
totals before the result. It reports exact context used only when all three input counts are
available without overflow; a known window may be outdated. A final all-unknown total clears an
earlier known total rather than making a partial run look complete.

For selected skills, the native file ABI opens a regular, singly linked file relative to an
already-open project directory, refusing parent traversal and symlinks at each component. The
agent parses and redacts bounded snapshots before offering their descriptions and bodies through
read-only tools. It does not run bundled programs or change the gate. An already-open file can
still change, and mount points and mount changes are outside this path check; this is not an OS sandbox.
Offline review uses the same snapshot reader. Its optional ID is checked against the redacted,
normalized selected snapshots and canonical project path before the conversation starts; it does
not bind raw file bytes, ignored metadata or filesystem identity.
Explicit project skill listing uses native directory handles, bounded enumeration and no-follow
child opens. It reports candidate paths only; inspection and selection reopen and validate them.
The native ABI adds child-directory opening and bounded directory listing. The listing's entry
types can change after observation; directory renames and mount changes are not prevented.
With `--discover-skills`, the CLI uses the same inventory, requires a complete scan, and asks the
agent to validate and snapshot all candidates before a take, MCP server or model request starts.
It refuses more than eight candidates or any invalid candidate rather than selecting a subset.
Discovery does not establish that any skill was individually reviewed.

Initial helper, swarm and worker snapshots open the project directory, then open regular,
singly linked files beneath it without following path links. Their bytes and permissions come from
the same open file; files that cannot be opened safely count as unsupported. On Unix, bounded
reads check the observed length, mode, link count, modification time and change time around the
read. Helper and retained-check comparisons also check those observations against their earlier
file inspection; an observed change makes the result unavailable. These checks cannot detect every
concurrent modification. The directory walk is
not atomic, ancestor links may be followed when the root is opened, and mount changes, renames,
special-file replacement during opening and concurrent writes remain outside this check.
Diff generation, retained-file comparison, check-copy construction and handoff planning also open
their retained input files relative to directory handles. The handoff reads existing target files
the same way and checks their metadata against its earlier observation. Its check comparison uses
one opened reference directory for both the work copy and the plan's captured changes. On Unix,
it checks the work and reference roots against opened directory identities; observed replacements
make the result unknown. The evidence remains unauthenticated and the reads are not atomic. Worker fingerprints use
directory handles for file contents and directory modes; on Unix they check the root's identity
before and after traversal. `read_file`, `search_code` file reads and the reads performed by
`patch` also open files relative to the project directory without following links. `list_files`
opens and lists directory handles without following path links; the native ABI provides a bounded
prefix listing with an explicit truncation flag. Search traversal, entry enumeration, target path
checks, writes and other worker operations can still race filesystem changes; none of these
operations is an OS sandbox.

An explicit `--context-take` handoff checks the saved project's path and reads a recent message
suffix in one database read transaction. Stored JSON byte lengths are checked before bodies are
loaded. Only redacted user and assistant text and summary text enter the new first prompt, marked
as untrusted; tool traffic and attachments are omitted. The snapshot is not a restorable history,
and path equality does not authenticate the database or filesystem identity. A swarm passes the
same background to each role and refuses a task exceeding the existing 16 KiB limit.
When history search is explicitly enabled, the normal agent can search the existing store through
`find_takes`. The SQL query enforces exact stored project-path equality and excludes the current
take before limiting results. It filters guidance and tool-result rows before matching; custom
indexed text may differ from its message. Full indexed documents are bounded before loading and redacted
before previews are shortened. The tool crosses the gate as a read-only operation with no database
path in its read facts; explicit opt-in authorizes this separate scoped access. Its results are
untrusted and may contain private information the redactor does not recognize.
Separately enabled `playback_take` reads forward pages after checking take visibility and exact
project path in the same transaction. Stored JSON and encoded output are bounded, and only
redacted user, assistant and summary text is returned, though that text may quote omitted records.
It has the same gate-path and authentication limits as history search.

Manual compaction reads a bounded, redacted person-supplied summary and effective guidance for
offline review. A revision of message, bounce and run counters is checked again inside the write
transaction, which refuses active work and a call without an answer. The transaction appends the summary,
the bounce point and fresh copies of effective guidance; original history remains intact. Token
counts remain unknown. The review ID binds the redacted review and project path, not all historical
content, raw file bytes or filesystem identity. It is not an authentication mechanism. The store
offers additive `compaction_snapshot` and `bounce_if_unchanged` APIs; callers must redact before
hashing or storage and must not treat the revision as proof against external database changes.
Automatic triggering, token measurement and recovery are not part of this operation.

An explicitly requested model draft reads the entire effective context and its revision in a
single bounded store snapshot. It filters and redacts text and tool evidence before one model
request with no tools, then refuses an incomplete response or a changed revision. The output is
a review report whose ID can be used with the checked apply command; generating a draft does not
compact the take. Guidance, reasoning, attachment and provider-specific records are omitted from
the model input, though visible text can quote them. The request is not in the take's run journal,
and its cost can be unknown even on failure. It does not automatically trigger when context grows.
The offline source preview uses the same projection and redaction as the draft. Its optional ID
binds that redacted application input, system instruction, project path and revision before a
provider is constructed; it does not bind the provider, model, raw source or filesystem identity.
For larger contexts, the store returns bounded effective-context pages in one read transaction
per page. A cursor carries the observed revision and logical offset, so a supported append or new
run invalidates later pages. The optional revision ID on summary inspection detects changes after
paging. Neither a cursor nor a revision ID authenticates source content or proves all pages were
read; a single oversized record is refused rather than skipped.
The paged-draft command preflights every source page and an explicit model-request limit before
constructing a provider. It summarizes supported pages sequentially, merges their checked and
redacted text, and checks the revision before each stage and after the merge. The report retains
the page summaries for review; no summary is applied automatically. The requests are not in the
take's run journal, and a failure can still incur unknown cost. Page and merge models can omit,
invent or misinterpret evidence, especially across page boundaries.
An offline paged plan uses the same bounded source projection as execution. Its optional plan ID
binds redacted page prompts, layout, system instructions, planned call count, output-token caps
and revision before a provider is constructed. It does not bind the provider, model, user-supplied
request limit, generated merge input, raw source or filesystem identity; it is not authentication.
The plan report contains metadata, not source text or a dollar-cost estimate.

## Decisions that are settled

- **Regex is ours.** The engine has its own linear-time matcher instead of vendoring PCRE2, so a
  pattern written by a model cannot make a search hang, and results can be checked against Rust's
  `regex` crate in tests. Look-around and back-references are refused with a clear message.
- **The booth is applied by a launcher.** `recode __jail ... -- cmd` is the same binary re-executed
  single-threaded; it confines itself, then execs the command. Nothing sandbox-related runs between
  the start of a child of the multi-threaded parent and its `exec`.
- **Engine results cross the boundary as JSON.** Slower than raw structs, far harder to get wrong,
  and the result sets are small.
- **MCP uses the official Rust SDK (`rmcp`) behind our own trait**, so the rest of the code never
  sees its types and it can be replaced.
- **Gain is fixed per take.** Changing models mid-take discards the prompt cache and the
  reasoning the previous model signed.
- **Default gate mode is `workspace`.** The agent works inside the project without asking, and asks
  before it writes outside it or runs a destructive or outward-facing command. A thin floor applies
  in every mode: guarded files and hard-blocked commands. `ask` and `free` are one setting away.
- **Bounce replaces history with a summary in a new request chain, never by editing stored
  messages.** The full conversation stays in the store and on the tape.
- **Project executable configuration must not run before project trust.** Settings can start
  programs, loosen the gate or redirect a model connection. The CLI can record trust scoped to
  project MCP settings, but general project trust is not implemented and the CLI does not start
  project hooks, pedals or rack tools.
  Explicit offline MCP inspection reads project settings for review but does not start anything;
  a recorded server approval alone does not start it. The conversation CLI can start explicitly
  selected personal servers or project servers with MCP-only project trust and separate
  definition-bound approval for each project server.
- **Pedals and MCP servers are long-lived children that speak JSON on pipes, so they are started
  from Rust.** The C process runner is for commands the model runs: process groups, timeouts,
  output capture, the booth.

## Limits

- Linux code paths in `native/` (Landlock, seccomp, epoll, inotify, `/proc`, cgroups, `FICLONE`) are written to the documented
  kernel interfaces and are not exercised on the macOS machine this was developed on.
- There is no cloud. A booth runs on your hardware; the Control Room is a server you host.
- The mock provider proves plumbing, not model quality.

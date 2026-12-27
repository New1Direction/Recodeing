# Architecture

**In the local Recodeing agent, the model proposes work, Rust coordinates it, C handles native
operations, and the C++ engine finds and changes text.** Recodeing's workspace runtime provides
durable goals through a host control plane; its legacy operating-system code is
documented in the [merge notes](MERGE_NOTES.md).

This document is the map. The two C headers and the `recode-core` crate are the contracts.

## Three languages, three jobs

| Layer | Language | Lives in | Job | Why this language |
| --- | --- | --- | --- | --- |
| Native | C11 | `native/` | Run processes (pipes, pty, process groups, timeouts), confine them (the booth), and compute the tape's hashes | These are system-call jobs. C is the operating system's own interface, with no runtime between us and `posix_spawn`, Seatbelt or Landlock |
| Engine | C++20 | `engine/` | Regex, parallel code search, globs, fuzzy ranking, diff and patch, HTML to Markdown | CPU-heavy text work over many files: threads, tight loops over bytes, no I/O policy |
| Core | Rust | `crates/` | Everything else: models, the agent loop, tools, the gate, storage, MCP, the UI | Async I/O, strict types at every boundary, and one place where memory safety is the default |
| Workspace runtime | Rust and TypeScript | `orbd/` | Durable goals, host control, workspaces and the optional runner | The workspace host's control plane |

Within Recodeing's local crates, `recode-ffi` is the boundary to C and C++. The imported runtime
retains pre-existing `unsafe` OS calls; new unsafe code belongs in `recode-ffi`.

`solo/` is a second program beside the ones above: [`recode-solo`](SOLO.md), a complete agent in C++20 that links
`native/` and `engine/` and none of the crates. It is an exception to the table's division of labour.

### ARM64 path matching

Before scoring a path, `find_files` checks whether the query's characters occur in order.
For a case-insensitive ASCII query, the C++ engine can look for both cases of a letter
in one pass. On little-endian ARM64 with NEON, GCC and Clang build a short assembly
loop in `engine/src/fuzzy.cpp`. It compares 16 bytes at a time and checks the last
0–15 bytes one at a time. Other targets use the portable C++ search.

To compare both builds on an ARM64 machine, run these commands from the repository root.
The test reports times for 50,000 paths when all match and when all are rejected.

```sh
make -C engine test-fuzzy BUILD=build/neon
CPPFLAGS=-DRCE_FUZZY_PORTABLE make -C engine test-fuzzy BUILD=build/portable
```

**Limits.** Only the check before scoring uses NEON. Punctuation, case-sensitive
searches, non-ASCII queries and scoring keep their existing rules. Emulation can
check the results. Measure speed on the target CPU.

## Crates

Arrows point at what a crate may depend on. Nothing depends upward.

| Crate | Job | Depends on |
| --- | --- | --- |
| `recode-core` | Types and traits. No I/O | nothing internal |
| `recode-ffi` | Builds `native/` and `engine/`; safe wrappers | nothing internal |
| `recode-kernel` | Decisions as pure functions: no `std`, no heap, no `unsafe`, no dependencies. So far the run budget ([KERNEL.md](KERNEL.md)) | nothing |
| `recode-llm` | Provider adapters over raw HTTP (Anthropic, OpenAI Responses, Chat Completions, Gemini), ChatGPT plan sign-in (`chatgpt`), local Claude & Gemini CLI harnesses (`claude-agent`, `gemini-agent`), one provider setup for every front end (`connect`), SSE framing and repair, routing, mock provider | core |
| `recode-tape` | `korg-ledger@v1` writer and verifier, content refs, `recode-redact@v1` | core, ffi |
| `recode-store` | SQLite: takes, messages, runs, the reel, full-text search | core |
| `recode-gate` | The pipeline every tool call crosses | core |
| `recode-ext` | Settings files, charts, riffs (on disk and built in, with matching and composition), presets, pedals | core |
| `recode-studio` | The engines behind the built-in riffs: charts, diagrams, scroll scenes, page measurements, evidence checks, experiments, image providers, web reading. Decides no permission | core |
| `recode-mcp` | MCP client behind one small trait | core |
| `recode-decider` | Optional adapter and offline evaluator for a local closed-choice server. Not wired into the agent or the `recode` binary; see its README for limits | core |
| `recode-tools` | The built-in tools (`docs/TOOLS.md`) and rack tools | core, ffi, ext, tape |
| `recode-agent` | The loop: turns, dispatch, punch-in, bounce, overdubs, players | all of the above |
| `recode-line` | Line out (`recode-line@v1`) | core |
| `recode-tui` | The terminal UI | core, ffi |
| `recode-server` | Loopback-only, single-session browser bridge for the live line protocol | core, line, store, ext, llm (ChatGPT plan sign-in, Claude & Gemini CLI probes, model lists, and the Oracle and Librarian requests through `connect`) |
| `recode` | The binary: argument parsing and wiring | everything |

`recode-core::paths::sensitive_project_component` and `sensitive_project_path` supply conservative
shared checks for swarm copies and VM packaging. They are not exhaustive secret detectors; both
paths also scan file contents for recognized credentials before writing their copies.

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
   its input, block it with a reason, ask the person, or let a pedal answer for it.
5. Allowed calls run, in parallel where their effects allow. Commands go through the C process
   runner, inside a booth when one is configured. Searches and edits go through the C++ engine.
6. Every result goes back in **one** user message, in call order. In a live JSON session, queued
   punch-in messages are appended after those results and before the next request.
7. Steps 2 to 6 repeat until the model stops asking for tools, a limit is reached, or the person
   cuts the turn. A punch-in already waiting after a final reply can start another request in the
   same turn if a request slot remains.
8. Model and tool calls can be written to the tape where it is wired. If observed input usage is
   at least 90% of a known context window, a normal turn warns; automatic bounce is not wired.

## Where things live on disk

| What | Path |
| --- | --- |
| User settings | `~/.config/recode/settings.json` |
| User riffs, presets, rack, pedals | `~/.config/recode/{riffs,presets,rack,pedals}/` |
| Project settings | `<project>/.recode/settings.json` |
| Project riffs, presets, checks | `<project>/.recode/{riffs,presets,checks}/`; skills can be inspected offline, selected by path, or discovered with an opt-in flag |
| Guidance | `AGENTS.md` in every directory from the working directory up to `$HOME`, plus `~/.config/recode/AGENTS.md` |
| The reel (index) | `~/.local/share/recode/recode.db` |
| One take | `~/.local/share/recode/takes/<take>/` with `tape.jsonl` and `blobs/` |
| Secrets (lockbox) | `~/.local/share/recode/secrets.json`, mode `0600` |
| ChatGPT plan sign-in | `~/.local/share/recode/chatgpt-auth.json`, mode `0600`; see `docs/CHATGPT_PLAN.md` |
| Claude plan state | `~/.local/share/recode/claude-agent.json`, mode `0600` (non-secret metadata only); see `docs/CLAUDE_AGENT.md` |
| Gemini plan state | `~/.local/share/recode/gemini-agent.json`, mode `0600` (non-secret metadata only); see `docs/GEMINI_AGENT.md` |
| Logs | `~/.cache/recode/logs/recode.log` |

`RECODE_HOME` moves all of it under one directory. Tests always set it.

## Contracts

| Contract | Where it is defined | Used for |
| --- | --- | --- |
| `korg-ledger@v1` | The korg repository's spec. Implemented from scratch in `native/src/tape*.c` and checked against the frozen vectors | The tape |
| `recode-redact@v1` | `crates/recode-tape/src/redact.rs`, and the same rules in `solo/src/redact.cpp` | Redaction before hashing: `korg-redact@v1`, the korg repository's spec, except that a reference to a secret and a number of up to four digits are left alone |
| `recode-line@v1` | `spec/recode-line-v1.md` | Line out: one JSON object per line |
| `recode-cli-capabilities@v56` | `crates/recode/src/line.rs` | Built-in dashboard, provider options, JSON, multi-file edits, steering, questions, skills, history, delegation, handoff and MCP capabilities; does not probe accounts, permissions or sandboxes |
| `recode-chatgpt-auth@v1` | `crates/recode-llm/src/chatgpt/store.rs` | The ChatGPT plan sign-in file: host id, issued client id and tokens, owner-only; plain text, no keychain, not checked with OpenAI when read |
| `recode-claude-agent@v1` | `crates/recode-llm/src/claude_agent/mod.rs` | Non-secret Claude plan (`claude-agent`) connection state and cached model metadata; credentials stay in Claude Code |
| `recode-gemini-agent@v1` | `crates/recode-llm/src/gemini_agent/mod.rs` | Non-secret Gemini plan (`gemini-agent`) connection state and cached model metadata; credentials stay in Gemini CLI |
| `recode-dashboard@v2` | `crates/recode-server/src/lib.rs` | Redacted selected startup settings, local bridge lifecycle and input errors alongside `recode-line@v1`; no provider readiness verification, remote or multi-session control |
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
| `recode-pedal@v1` | `spec/recode-pedal-v1.md` | Pedals: JSON-RPC over a child process's stdin and stdout |
| `recode-rack@v1` | `spec/recode-rack-v1.md` | Rack tools: an executable that describes itself and runs |
| `recode-eval@v2`, `recode-project-eval@v3`, `recode-code-eval@v4` | `crates/recode-agent/src/eval.rs` | Results from the default, multi-file, and VM-backed C comparison suites; configuration numbers are compared exactly, and observed hard-linked project files and uncertain VM exits remain unscored |
| `recode-fixture-comparison-input@v2`, `recode-fixture-comparison@v3` | `crates/recode/src/evaluation.rs` | Offline preparation and operator-described two-agent comparison with per-pair self-reported metric differences; separates unscored pairs and does not authenticate run conditions |
| `recode-worker-batch@v1`, `@v2`, `@v3`, `recode-worker-report@v1`, `@v2`, `@v3`, `recode-worker-snapshot@v1` | `crates/recode-agent/src/swarm/workers.rs` | Bounded local read-only dispatch, results and snapshot identities; v2 adds file discovery and long-line continuation, and v3 adds fuzzy file ranking; no network transport |
| `recode-swarm-progress@v1`, `recode-swarm-summary@v1` and `@v2` | `crates/recode-agent/src/swarm/progress.rs` | Local phase journal and content-free counts/check flags; v2 identifies an optional retained host-check input; neither is authenticated |
| `recode-swarm-plan@v4` | `crates/recode-agent/src/swarm/handoff.rs` | Input to the reviewed plan ID, including the check-comparison result, copied-context paths and modes, and bounded clean-content fingerprints; older plan IDs require a fresh review |
| `recode-swarm-handoff@v1` | `crates/recode-agent/src/swarm/handoff.rs` | JSON view of a reviewed local plan, file hashes, check status, and bounded diff; not authenticated |
| `recode-swarm-context@v3` | `crates/recode-agent/src/swarm/handoff.rs` | Optional bounded comparison of unchanged copied files with the target project; reports unbound contents and does not bind the result; unauthenticated and non-atomic |
| `recode-swarm-inspection@v1` | `crates/recode/src/main.rs` | JSON view of local phase and application journals, summary availability, and a redacted preview; not authenticated |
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
transaction, which refuses active, failed or unresolved work. The transaction appends the summary,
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
- **Default gate mode is `free`.** The agent acts without asking. A thin floor always applies:
  guarded files and hard-blocked commands. Anything stricter is one setting away.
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

- Linux code paths in `native/` (Landlock, seccomp, epoll) are written to the documented kernel
  interfaces and are not exercised on the macOS machine this was developed on.
- There is no cloud. A booth runs on your hardware; the Control Room is a server you host.
- The mock provider proves plumbing, not model quality.

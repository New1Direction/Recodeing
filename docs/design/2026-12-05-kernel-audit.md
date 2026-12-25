# Kernel audit: what Recodeing decides, and where

Phase A of the `recode-kernel` work: an audit of the workspace and a baseline, before any code
changes. The goal is a tiny `#![no_std]`, no-`alloc`, `#![forbid(unsafe_code)]` crate that makes
Recodeing's essential decisions as pure functions, while the runtime keeps doing every effect.

This audit was read from the code on 2026-12-05 (main at `66a06bc`). File and line references
are to that commit. Items marked **checked** were read in the code by hand while writing this;
the rest come from a read-only sweep and are marked as such where they are a guess.

## Summary

- `recode-core` is a contract crate, not a decision core. It needs `serde`, `async-trait`,
  `tokio-util` and `getrandom`, and it mints ids from the system clock. A freestanding kernel
  has to be a new leaf crate, not a slimmed `recode-core`.
- The decisions worth extracting already exist as small, mostly pure pieces scattered across
  five crates: the run budget, the gate's floor and settle stages, the resume rule, the bots task
  state table, and the model retry predicate.
- **The smallest meaningful first extraction is the run budget** (`recode-agent/src/budget.rs`):
  about 90 lines of integer logic behind a `Mutex`, four unit tests and five integration tests,
  shared by the agent, its helpers, search and swarm.
- **The most valuable second extraction is the gate's decision core**: allow, ask or block from
  facts the shell has already resolved. 67 black-box tests exist to compare against.
- The audit found six real defects or inconsistencies (see [Defects found](#defects-found)).
  One breaks the repo's own "unknown is not zero" rule, and one is a spend ceiling in settings
  that nothing enforces.
- Offline replay of a past chat is not possible today. Messages are stored, but the gate's
  inputs and decisions, the clock and generated ids are not.
- Korg already proves a hash-chained ledger and one-use/expiry rules. The kernel should not
  rebuild a ledger; it should borrow Korg's method (tiny scalar decisions, an independent
  reference implementation, frozen vectors, a claims manifest).

## Baseline

| Measure | Value | How |
| --- | --- | --- |
| Rust tests | 2,394 pass, 0 fail | `scripts/check.sh` on `e56f696`, 2026-12-05 |
| Node page and script tests | 174 pass | the `node --test` lines in `scripts/check.sh` |
| Lint | pass | `scripts/lint.sh` |
| Release binary | 53,578,192 bytes | `.agents/uphill/uphill.baseline.yaml` |
| Dependencies | 261 | same file |
| Page first load | 968,741 bytes | same file |
| Benchmarks | none | no `benches/`, criterion or divan in the workspace |
| Fuzz targets | none | |
| Property tests | 7 (Hegel) | `recode-llm/tests/it/net_properties.rs` (3), `recode-press/tests/it/properties.rs` (4) |
| Formal proofs in this repo | none | no Kani, Lean or HOL4 |

Uphill's speed metrics have targets but no recorded baseline. The kernel work will record them
before changing anything.

## The workspace today

Internal dependencies (from each crate's `Cargo.toml`):

```mermaid
graph TD
  core[recode-core]
  llm[recode-llm] --> core
  store[recode-store] --> core
  gate[recode-gate] --> core
  line[recode-line] --> core
  ext[recode-ext] --> core
  ffi[recode-ffi] --> core
  press[recode-press] --> core
  decider[recode-decider] --> core
  tape[recode-tape] --> core
  tape --> ffi
  mcp[recode-mcp] --> tape
  bots[recode-bots] --> tape
  bots --> ffi
  tools[recode-tools] --> tape
  tools --> ext
  tools --> ffi
  agent[recode-agent] --> llm
  agent --> store
  agent --> gate
  agent --> mcp
  agent --> tools
  agent --> press
  tui[recode-tui] --> agent
  server[recode-server] --> bots
  server --> llm
  server --> store
  server --> line
  server --> tools
  server --> decider
  server --> press
  cli[recode] --> tui
  cli --> server
  cli --> agent
  wasm[recode-wasm]
```

(Every crate except `recode-wasm` and `xtask` also depends on `recode-core`; the edges are
omitted for clarity.)

| Class | Crates and modules |
| --- | --- |
| 1. Essential semantics | budget (`agent/budget.rs`), gate floor and settle (`gate/gate.rs`), resume rule (`agent/session.rs:65`), bots task states (`bots/model.rs:290`), retry predicate (`llm/http.rs:468`), store run and call states (`store/journal.rs`) |
| 2. Shared contracts | `recode-core` (messages, events, `Usage`, `Price`, `Effect`, settings), `recode-line` wire codec |
| 3. Runtime orchestration | `recode-agent` turn loop (`lib.rs:1769-2326`), sessions, compaction, approvals |
| 4. Effects and adapters | `recode-llm`, `recode-mcp`, `recode-tools`, `recode-ffi`, `recode-store`, `recode-tape` |
| 5. Optional extensions | swarm, delegate, solver, eval, bots, decider, press, wasm |
| 6. Application interfaces | `recode` CLI, `recode-server` and its page, `recode-tui` |

## What exists, area by area

### Execution lifecycle

- **Explicit state machines:** bots `TaskState` (11 states, pure `can_move_to`,
  `bots/src/model.rs:290-322`, **checked** callers in `store/tasks.rs:212`); store `RunState`
  and model-call states `sent -> completed | failed | lost`, enforced in SQL with `CallNotOpen`
  (`store/src/journal.rs:842-926`).
- **Implicit in async code:** the agent turn loop. A request is reserved, recorded as sent,
  streamed, then finished (`agent/src/lib.rs:1805-2023`). Stop reasons other than end-turn and
  tool-use end the turn as `turn_incomplete` (`lib.rs:2323`).
- **Resume:** `may_continue_after` (`agent/src/session.rs:65-73`, about 10 pure lines) allows a
  finished run, or a failed one stopped by a pre-send limit or `history_changed`. Limit codes
  are matched as strings (`budget.rs:57`).
- **Retry:** the eligibility test is inline in `Transport::post_json` (`llm/src/http.rs:468-472`),
  tangled with reqwest, async and cancellation. Backoff jitter comes from `RandomState`, so it is
  not reproducible (`http.rs:121`, from the sweep).
- **Cancellation:** a token polled at five points in the turn loop, plus inside HTTP.

### Resource accounting

`RunBudget` (**checked**, `agent/src/budget.rs`) admits a model request before it is recorded or
sent:

1. refuse if `admitted >= max_requests`;
2. refuse if the requested-output cap is used up;
3. refuse if the per-request cost reservation would pass the cost limit;
4. otherwise grant `min(output_per_request, remaining)` output tokens and count the request.

Money is integer micro-USD. Reservations are never refunded, on purpose: a failed request may
have reached the provider. `finish` counts a completion or a failure and adds token counts with
`checked_add`; any missing count makes the total unknown.

The same "how many requests" idea is implemented four ways: the per-turn constant
`MAX_REQUESTS_PER_TURN = 20` (`lib.rs:59`), the shared `RunBudget`, the server's per-mode
`--max-requests` caps (`server/src/session.rs:106-107`), and the bots' daily database budget
(`bots/src/controller/dispatch.rs:33`). They are not one policy with four callers; they are four
policies.

### Authorization

`Gate::check` (`gate/src/gate.rs:650`) runs a fixed pipeline: bypass, floor stages 1-4
(outside-workspace writes, guarded files and secret reads, the command guard, mode policy),
rules (first match wins), hooks, then `settle`. The result is `Allow`, `AllowModified`, `Ask` or
`Block` with a code.

- The decision core is separable once the shell has resolved paths (`normalize` does
  lstat/readlink), parsed the command and evaluated rules and hooks. The sweep estimates
  150-250 lines; this is a guess until the code is cut.
- It is honest about what it is: `gate/src/lib.rs:35-47` calls it "a floor against accidents,
  not a sandbox". The kernel must keep that wording.
- Approvals have no expiry; they last for the take. There is no capability concept.
  `CallFacts.urls` is defined but the gate never reads it.
- The gate trusts the facts a tool reports about itself. MCP and other external tools report
  none, so only mode and rules apply to them.
- About nine call sites in `recode-agent` handle `Decision::Ask` separately
  (`lib.rs:2633, 2713, 3012, 3566, 3769`, `delegate.rs:456`, `batch_read.rs:157`,
  `checkpoint.rs:193`, `pressings.rs:111`, from the sweep).

### Durability and replay

- The store is SQLite: append-only messages (triggers abort updates and deletes), runs, model
  calls with a request hash, and tool calls with input and output hashes. `recover` marks dead
  owners' open model calls `lost` and their runs `interrupted`.
- **The tape writer does not exist** (**checked**, `tape/src/lib.rs:5`), although
  `docs/ARCHITECTURE.md` describes a per-take `tape.jsonl`. The native layer has hash and chain
  functions with no Rust caller.
- **Offline replay is not possible.** Not recorded: the gate's inputs, decisions and records; the
  clock; generated ids; raw provider payloads. `--mock` scripts (`recode-mock@v1`) are written by
  hand, and nothing turns a stored take into one.

### Verification and completion

- Swarm marks a check stale when a later repair changed files, and says so to the reviewer.
- Receipts are extracted deterministically from stored messages (`tape/src/receipt.rs:151`),
  but see the defects below.
- Bots move a task through `Reviewing -> Publishing` on the lead's acceptance and the policy.

### Nondeterminism and global state

- **Already injected:** the store clock (`Store::with_clock`), env getters for settings and paths,
  `Controller::tick_at(now)` in bots, `ids::from_parts`, the hook `ProgramRunner`.
- **Called directly:** `SystemTime::now` in id minting (`core/src/ids.rs:39`) and about seven
  separate `now_ms()` helpers; `getrandom` in ids, swarm call ids, press and server; retry
  jitter; tokio timers and timeouts; env reads in the sandbox and tools.
- **Global mutable state:** none in `recode-core`, `recode-gate`, `recode-line` or `recode-store`.
  Elsewhere: worktree counters and locks, the sandbox pool and registries in `recode-tools`,
  server edit locks, the wasm runtime's `thread_local`.

## Defects found

Statuses updated after v0.8.1 and slice 1. The rest of this audit is as written on 2026-12-05.

| # | What | Where | Effect | Status |
| --- | --- | --- | --- | --- |
| 1 | A verification command with an unknown exit code counts as passed | `tape/src/receipt.rs:228` `exit_code.unwrap_or(0) == 0` | Breaks "unknown is not zero" (AGENTS.md rule 6) | **fixed** in v0.8.1: only a reported 0 passes |
| 2 | A bots task whose checks never ran can be published | `bots/src/controller/apply.rs:310` `checks_passed == Some(false)` | `None` (no checks) is treated like a pass when `publish_pr` is allowed | **fixed** in v0.8.1, by the owner's rule: a task whose checks didn't run is marked so and waits for a person |
| 3 | A budget reservation is left in flight when hashing or the store write fails after `reserve` | `agent/src/lib.rs:1805-1823` | Totals read as unknown for the rest of the run; conservative, but inconsistent | **checked** |
| 4 | `finish` has no identity, so an extra `finish` is not detected | `agent/src/budget.rs:183` | Could mark usage complete while a request is still in flight; no current caller does this | **partly fixed** in slice 1: a `finish` with nothing in flight is refused (`nothing_in_flight`); one that arrives while another request is in flight is still counted |
| 5 | Three settings are accepted and never enforced: `limits.max_steps`, `limits.max_identical_failures` and `limits.max_cost_micro_usd` ("Spend ceiling for one take") | `core/src/config.rs:560-573` | A user who sets a spend ceiling gets none; the per-turn limit is really the constant 20, not `max_steps` | **`max_cost_micro_usd` enforced** in v0.8.1, and a limit of the kernel since slice 1; `max_steps` and `max_identical_failures` are enforced since the version after 1.29.0 |
| 6 | The architecture doc describes a tape writer that does not exist | `docs/ARCHITECTURE.md:31,81` | Overstates durability | **checked** (`tape/src/lib.rs:5`) |

Also from the sweep, not yet confirmed: the whole-chat request cap may reset when the server
resumes a chat in a new process; `PauseTurn` is documented as "send back to continue" but ends
the turn; `INTERFACE.md:191` in the gate says reads are not guarded, but secret reads are now
blocked.

## Korg: reuse the method, not the ledger

Korg (`~/Projects/korg-v1-rc2`) proves, in Lean, that two chain-valid journals with the same tip
have the same payloads (hash modelled abstractly), and, in HOL4, that exact AArch64 expiry and
one-use routines are correct for all inputs. Its own README is careful: the proofs hold for the
model or the exact binary image, not the Rust source, and whole-system assurance is "NO-GO".

What carries over to Recodeing:

1. Make each decision a tiny scalar function and keep an independent, unoptimized reference
   implementation to compare against.
2. Keep decision, effect and receipt separate. A gate decision is not a claim that an effect
   happened or was enforced.
3. Freeze test vectors and never edit them; document rejected corner cases.
4. Ship a claims manifest: each claim, its evidence class (tested, model-checked, proved,
   connected to the Rust), and its remaining assumptions.

What would duplicate Korg if rebuilt here: canonical JSON, entry hashing, chain and DAG
verification (already reimplemented in `native/` against Korg's vectors), redaction, and the
one-use and expiry proofs. Recodeing's own semantics that Korg does not cover: tool-call policy,
run and tool-call recovery, and completion grading.

## Proposed shape

```mermaid
graph TD
  kernel[recode-kernel: no_std, no alloc, no deps]
  agent[recode-agent] --> kernel
  gate[recode-gate] -.later.-> kernel
  bots[recode-bots] -.later.-> kernel
  llm[recode-llm] -.later.-> kernel
```

The kernel is a leaf. It does not depend on `recode-core`; `recode-core` keeps its contracts.
Each runtime crate keeps a thin adapter that holds state, performs effects and maps kernel
errors to its own `Coded` errors.

Candidates, in the order proposed:

| Slice | Decision | Size | Existing tests to compare against | Risk |
| --- | --- | --- | --- | --- |
| 1 | Run budget admission and counters | ~90 lines | 4 unit, 5 integration | Low |
| 2 | Gate floor and settle | ~150-250 lines (guess) | 67 black-box | Medium: stage order, post-hook floor re-run |
| 3 | Resume rule, bots task states, retry predicate | ~10, ~35, ~20 lines | store, bots, and llm tests | Low, but defect 2 needs a decision first |
| 4 | Receipt grading | small | receipt tests | Low, after defect 1 is fixed |

## Limits of this audit

- Line counts for the gate core are estimates. Nothing was compiled or measured for the kernel.
- Test counts per crate come from counting test attributes, not from a test run; the workspace
  total (2,394) is from a real run.
- The sweep did not read the server's chat spawn path in full, swarm and team internals beyond
  budget wiring, or Korg's own permission code.
- Speed has no recorded baseline yet.

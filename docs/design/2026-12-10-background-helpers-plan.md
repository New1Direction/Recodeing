# Background helpers implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `delegate_investigation` and `delegate_edit` can run in the background within a turn, with
every report delivered before the turn ends, behind `--delegate-background`.

**Architecture:** Split each helper call into a prepare step (borrows the agent: checks, gate,
admission, snapshot) and an owned run step (a `'static + Send` future that returns the same
`ToolOutput` the blocking call returns). The blocking path awaits the run step in place; the
background path spawns it on tokio and keeps the handle in a per-turn `Background` set on the
agent. The turn loop drains finished helpers wherever it already delivers steering, waits for
running ones before the turn can end, and cancels and awaits them on every other exit.

**Tech Stack:** Rust, tokio (`JoinHandle`, `select!`), tokio_util `CancellationToken`, recode-agent,
recode-core, recode-store, recode-server, recode CLI, recode-tui, eval/run_matrix.py.

**Spec:** `docs/design/2026-12-10-background-helpers.md` (approved Dec 10).

## Global Constraints

- Every change is its own commit; every task writes its failing test first; `scripts/check.sh`
  must pass (CI runs it).
- No `unwrap`/`expect` outside tests. Errors carry a code. Untrusted helper text stays data.
- New code goes in new files; `delegate.rs` (1,504 lines) must not grow. New files stay under 800
  lines.
- Each doc section changed or added has a **Limits** paragraph.
- Gate, booth, redaction defaults and which helpers are on by default stay as they are.
- No paid model run without a printed cost estimate and the owner's OK.
- Local tests: one crate at a time with `--no-fail-fast`, `env -u` the provider keys,
  `RECODE_PRESS_AUTOSTART=0`, check `df` first and stop under 8 GB.

## Review Focus

1. A helper that finishes while the parent's model reply is still streaming: its report must wait
   for the next delivery point, never land between an assistant message and its tool results.
   Test in Task 4.
2. Credential-like text in a background report is redacted exactly as in the blocking result.
   Test in Task 4.
3. The per-turn request cap reached on the very request after a helper started: the helper is
   stopped, a note is saved, nothing runs after return. Test in Task 5.
4. Two helpers finishing before the same delivery point: delivered in finish order, ties by id,
   both in one go. Test in Task 4.
5. The person interrupts while the turn is waiting at the end of a reply: the wait ends at once,
   helpers stop, copies are removed. Test in Task 5.

## Shared test fixture

`crates/recode-agent/tests/background_helpers.rs` (new) defines `RoleRouted`, a `Provider` holding
two `MockProvider`s. A request whose first user message contains `"Coordinator request"` goes to
`helper`, everything else to `parent`. `helper_gate: Arc<tokio::sync::Semaphore>` (0 permits by
default): each helper request first takes one permit, so a test decides when a helper may answer
with `fixture.release(n)`. Tasks 3 to 5 add their tests to this file; split it once it nears 800
lines.

---

### Task 1: Helper runs own their inputs

**Files:**
- Create: `crates/recode-agent/src/helper_run.rs`
- Modify: `crates/recode-agent/src/delegate.rs` (`call_delegate`, `call_delegate_edit`,
  `run_helper`, `run_editor` move or shrink), `crates/recode-agent/src/lib.rs` (`mod helper_run;`)

**Interfaces:**
- Produces: `pub(crate) struct HelperRun` with
  `pub(crate) fn run(self) -> impl Future<Output = Result<ToolOutput, AgentError>> + Send + 'static`.
  `HelperRun` owns the built helper `Agent` (or the external CLI worker config), the kind, the
  cleaned task, the prepared snapshot or copy (with its `TempDir`), the budget `Arc`, the stats and
  a `CancellationToken`.
- Produces: `Agent::prepare_investigation(&self, call, spec, interaction, ask, cancel) ->
  Result<Result<HelperRun, ToolOutput>, AgentError>` and `Agent::prepare_edit(...)` with the same
  shape. `Err`-side `ToolOutput` = today's refusal outputs, unchanged.
- `call_delegate` and `call_delegate_edit` become prepare, then `run().await`.

- [ ] **Step 1: Write the failing test.** A unit test in `helper_run.rs`:
  ```rust
  fn assert_send_static<T: Send + 'static>(_: &T) {}
  #[test] fn a_helper_run_can_be_spawned() { /* build a HelperRun from a test helper, then */ assert_send_static(&run.run()); }
  ```
- [ ] **Step 2:** `cargo test -p recode-agent --lib helper_run`. Expected: does not compile
  (`HelperRun` missing).
- [ ] **Step 3:** Implement. Build the helper agent(s) in prepare with `helper_agent`/`helper_model`.
  For the editor, clone `delegate_verification` and what the escalation path needs into the run.
  Output text, data fields, the citation retry and the cleanup order stay byte-for-byte the same.
- [ ] **Step 4:** Run `--lib helper_run`, then the whole helper suites `--test delegate --test
  delegate_edit --test delegate_parallel --test delegate_edit_parallel --test citations --test
  empty_reports --test spend`. Expected: all pass with no test changed.
- [ ] **Step 5: Commit** `refactor(agent): a helper run owns its inputs so it can run on its own task`.

### Task 2: A message kind for helper reports

**Files:**
- Modify: `crates/recode-core/src/content.rs` (`MessageKind::HelperReport`, serde `helper_report`),
  `crates/recode-agent/src/agent/compact.rs` (not kept as guidance),
  `crates/recode-store/src/compaction.rs` (not counted with `kind = 'harness'`; nothing to change if
  the queries already name only `harness`, then the test below pins it),
  `crates/recode-server/src/store_api.rs` (shown in history),
  `crates/recode-server/src/trace_vault_api.rs` (exported), every exhaustive `match` the compiler
  flags.
- Test: `crates/recode-store/tests/` (compaction), `crates/recode-agent/tests/` (auto compaction),
  `crates/recode-server` unit tests next to the history and export code.

**Interfaces:**
- Produces: `recode_core::MessageKind::HelperReport`.

- [ ] **Step 1: Write the failing tests.**
  - `nine_helper_reports_do_not_stop_compaction` (store): append 9 user messages of kind
    `HelperReport` at 40 KB each, then compact. Assert `Ok`, and the kept guidance is empty.
  - `auto_compaction_does_not_keep_helper_reports_word_for_word` (agent): after compaction, assert
    no message has kind `HelperReport`.
  - `history_shows_a_helper_report` and `trace_export_includes_a_helper_report` (server): assert
    the report's text appears.
- [ ] **Step 2:** Run each crate's tests. Expected: they fail to compile (no variant).
- [ ] **Step 3:** Add the variant and the four treatments.
- [ ] **Step 4:** Run recode-core, recode-store, recode-agent, recode-server tests. Expected: pass.
- [ ] **Step 5: Commit** `feat(core): a message kind for helper reports`.

### Task 3: Start a helper in the background

**Files:**
- Create: `crates/recode-agent/src/background.rs` (`Background` set),
  `crates/recode-agent/tests/background_helpers.rs` (fixture + tests)
- Modify: `delegate.rs` (`Input`/`EditInput` gain `#[serde(default)] background: bool`; the spec
  gains the field only when background is on), `agent/tool_call.rs` (route
  `background: true` to the start path), `lib.rs` (field `background: background::Background`;
  `Update::HelperStarted`), `agent/setup.rs` (`pub fn enable_background_helpers(&mut self)`).

**Interfaces:**
- Produces: `pub fn enable_background_helpers(&mut self)`. Without it, `background: true` fails
  as today's unknown-field input: "invalid helper request; no helper ran".
- Produces: `Background::start(&mut self, tool: &'static str, task: String, run: HelperRun,
  cancel: CancellationToken) -> String` (returns `bg1`, `bg2`, ...; ids restart each turn),
  `Background::is_empty()`.
- Started output text:
  `Started background helper {id} ({kind}). Its report will be added to this conversation when it
  finishes. If the turn ends first, the helper is stopped and you will be told. Keep working; do
  not repeat its task.`, with `data = {"background_id": id, "helper_kind": kind}`.
- Refusal under a spend ceiling (checked before prepare):
  `ToolOutput::error("background helpers are not available when this take has a spend ceiling;
  run the helper without background")` with `data.code = "background_unmetered"`.

- [ ] **Step 1: Write the failing tests.**
  - `a_background_helper_returns_at_once_and_the_parent_keeps_working`: parent script = [tool
    `delegate_investigation` with `background: true`, tool `read_file`, text]. The helper is held
    (no permits). Assert the first tool result text starts with `Started background helper bg1`,
    and the parent's second request went out before any helper request was answered.
  - `background_is_refused_until_it_is_enabled`: same call without `enable_background_helpers`.
    Assert the tool result contains `invalid helper request; no helper ran`.
  - `background_is_refused_under_a_spend_ceiling`: budget with a spend ceiling. Assert the code is
    `background_unmetered`, and the helper provider received no request.
- [ ] **Step 2:** `--test background_helpers`. Expected: compile failure, then failures.
- [ ] **Step 3:** Implement start: refuse under a ceiling, prepare, `tokio::spawn(run.run())`,
  record `(id, tool, kind, task, handle, cancel)`, emit `Update::HelperStarted`. Delivery is not
  built yet, so a test that ends the turn here may leave a handle: Task 4 closes that gap.
- [ ] **Step 4:** Run. Expected: the three tests pass, and the Task 1 suites still pass.
- [ ] **Step 5: Commit** `feat(agent): start a helper in the background`.

### Task 4: Deliver reports, and wait before the turn ends

**Files:**
- Modify: `background.rs` (`take_finished`, `wait_next`), `agent/run_turn.rs` (both delivery
  points; the wait before ending), `lib.rs` (`Update::HelperReport`, `TurnObservation::HelperReport`)

**Interfaces:**
- Produces: `Background::take_finished(&mut self) -> Vec<Finished>` (finish order, ties by id;
  never blocks) and `Background::wait_next(&mut self, cancel: &CancellationToken) ->
  Option<Finished>` (`None` on cancel). `Finished = { id, tool, kind, task, result:
  Result<ToolOutput, AgentError> }`.
- Produces: `Agent::deliver_helper_reports(&mut self, finished: Vec<Finished>, on_update,
  on_observation) -> Result<usize, AgentError>`. For each, it saves and pushes a `Role::User`
  message of kind `HelperReport`: header `Background helper {id} ({kind}) finished. Task: {task}.
  Started by call {call_id}.`, then the blocking path's output text, redacted with `clean_text`.
  It emits `Update::HelperReport { id, tool, output }` and the observation. An `Err` result
  returns that error (the blocking path's stop rule).
- `run_turn`:
  - After `append_steering` at both points, call `take_finished` and deliver.
  - At `EndTurn` with no calls, if nothing was delivered and `Background` is not empty: show the
    notice `waiting for background helper {id}`, then `wait_next(cancel)`, deliver, and
    `continue` (another request). This happens before verify-before-done and Second Ear.

- [ ] **Step 1: Write the failing tests.**
  - `a_report_arrives_after_the_next_tool_results`: release the helper after the parent's first
    tool. Assert that a `HelperReport` message sits right after a tool-results message, and that
    the parent's third request contains the report text.
  - `a_parent_that_finishes_early_waits_for_the_report`: parent = [start, text "done"]. The helper
    is released after a delay. Assert the notice `waiting for background helper bg1`, that the
    parent got one more request containing the report, and that the turn result is `Ok`.
  - `two_reports_ready_at_once_arrive_in_finish_order`: release bg2 first, then bg1. Assert that
    the bg2 message comes before bg1, in the same delivery.
  - `a_report_never_lands_between_a_reply_and_its_tool_results` (Review Focus 1): the helper is
    released while the parent's reply streams. Assert every assistant message with tool calls is
    immediately followed by a tool-results message.
  - `credential_like_text_in_a_report_is_redacted` (Review Focus 2): the helper report has `ghp_`
    plus 36 `a`s. Assert the saved and sent text has `[REDACTED`.
  - `a_report_reaches_the_front_end`: assert `Update::HelperReport` fired once with `tool ==
    "delegate_investigation"`.
- [ ] **Step 2:** Run. Expected: failures.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run, plus `--test riff_commands --test mcp_switch` and the Task 1 suites.
  Expected: pass.
- [ ] **Step 5: Commit** `feat(agent): deliver background helper reports before the turn ends`.

### Task 5: Every other way a turn ends

**Files:**
- Modify: `background.rs` (`stop_all`), `agent/run_turn.rs` / `agent/turns.rs` (a guard on every
  return path), the closed-question branch in `run_turn.rs`.

**Interfaces:**
- Produces: `Background::stop_all(&mut self) -> Vec<Stopped>`: cancel each, await each handle so
  copies are removed, and return `{id, kind, task}` for every helper whose report was not
  delivered.
- Produces: `Agent::note_stopped_helpers(&mut self, stopped, reason: &str)`. It saves a
  `HelperReport` message per helper, `Background helper {id} ({kind}) was stopped before it
  finished: {reason}. Its report will not arrive.`, and emits one notice naming them all.
- Reasons: `the turn was cancelled`, `the turn reached its limit of {n} model requests`,
  `the turn stopped: {error code}`.
- Closed question: if `question_closed && delivered == 0` and `Background` is not empty, wait for
  all (`wait_next` until empty; a cancel ends the wait), deliver, then end the turn with no
  further request.

- [ ] **Step 1: Write the failing tests.**
  - `cancelling_stops_helpers_and_removes_their_copies`: cancel while the helper is held. Assert
    the turn result is a stop error, the helper's temp folder no longer exists, a saved
    `HelperReport` contains `was stopped before it finished: the turn was cancelled`, and the
    helper provider got no request after cancel.
  - `interrupting_the_wait_at_the_end_stops_at_once` (Review Focus 5): the parent finished and is
    waiting, then cancel. Assert it returns within 2 s and the note is saved.
  - `the_request_cap_stops_helpers_with_a_note` (Review Focus 3): `max_requests` = 2. The parent
    starts a helper on request 1. Assert `AgentError::Limit`, the note `reached its limit of 2
    model requests`, and nothing running after return (helper provider request count frozen
    100 ms later).
  - `closing_a_question_waits_for_reports_and_asks_the_model_nothing_more`: the parent calls
    `ask_choice` after starting a helper, and the person dismisses it. Assert the report is saved,
    and the parent request count is unchanged after the dismissal.
- [ ] **Step 2:** Run. Expected: failures.
- [ ] **Step 3:** Implement. Use one exit path (wrap the loop body, or a drop guard that can't be
  forgotten), so no return skips `stop_all`.
- [ ] **Step 4:** Run the file, plus the whole recode-agent crate. Expected: pass except the known
  Mac-only `project_suite_scores_multifile_work_for_both_arms`.
- [ ] **Step 5: Commit** `feat(agent): stop background helpers on every other way a turn ends`.

### Task 6: The flag, the front ends, the eval and the docs

**Files:**
- Modify: `crates/recode/src/main.rs` (`--delegate-background`, requires `delegate_readonly` or
  `delegate_edit`; call `enable_background_helpers`; print `Update::HelperStarted` as a notice and
  `Update::HelperReport` through the same code as the tool result, moved into
  `print_helper_output(tool, output)`), `crates/recode/src/line.rs` (event
  `{"type":"helper_report","id","tool","text","data"}`), `crates/recode-tui/src/runtime.rs` (a
  transcript entry like a finished tool), `eval/run_matrix.py` (`--recode-extra-arg`, repeatable,
  added to the recode arm's command), `docs/TOOLS.md` (both delegate sections),
  `docs/REFERENCE.md` (the flag), `CHANGELOG.md`.
- Test: `crates/recode/tests/delegate_edit_cli.rs` or a new `background_cli.rs`,
  `eval/test_run_matrix.py`.

- [ ] **Step 1: Write the failing tests.**
  - `the_background_flag_needs_a_helper_flag`: `recode --delegate-background -x hi` exits
    non-zero with clap's `requires` error.
  - `print_helper_output_prints_an_edit_proposal_the_same_way` (unit, main.rs): the same output
    printed via the tool-result path and via the helper-report path gives the same text.
  - `extra_recode_args_reach_the_command_line` (python): assert the built command contains
    `--delegate-readonly --delegate-background`.
  - The docs flag check (`docs_flags`) fails until the docs name an existing flag. Write the docs
    first.
- [ ] **Step 2:** Run. Expected: failures.
- [ ] **Step 3:** Implement. Docs: what `background` does, the guarantee, and Limits (within the
  turn only, refused under a spend ceiling, three per turn, shared request budget, a crash loses
  the helper, older versions can't open a conversation with a helper report, the app does not
  pass the flag).
- [ ] **Step 4:** Run the recode, recode-tui and eval tests, plus `node --test
  tests/docs.test.cjs`. Expected: pass.
- [ ] **Step 5: Commit** `feat(cli): --delegate-background, with reports shown like helper results`.

### Task 7: Measure (no code; stops for the owner)

- [ ] Run one free mock smoke of the eval command with both arms to prove the flags reach the run.
- [ ] Print the cost estimate for a paired hard-suite run: both arms with helpers on, differing
  only by `--delegate-background`, same model, same task list as Phase 2. **Stop and wait for the
  owner's OK.**
- [ ] After the run: report pass rate, failed edit %, truncation %, tokens per task, wall time with
  paired 95% CIs from `eval/stats_v2.py`, and how many trials started a background helper. If
  fewer than 10 trials did, report no verdict.

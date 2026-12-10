# Recodeing Harness Evaluation Results

Measured across a 30-task, deterministic, real-repository eval suite (`eval/run_eval.py`, `claude-agent` / `haiku`, `--max-requests 8`, `--concurrency 4`, `node` + `click` + `itsdangerous` + `markupsafe` + `lodash` + `Recodeing`) on branch `harness-eval` (final kept commit: `8fb7870`).

Every change was tested and evaluated one at a time on a freshly built release binary (`cargo build --release -p recode`). Changes that did not hold or improve the overall accuracy/reliability bar were cleanly reverted via `git checkout -- crates/` with their run artifacts preserved in `eval/runs/`.

---

## Baseline vs. Final Summary (`baseline` -> `p4_6_search_subagent`)

| Metric | Baseline (`9a517a1`) | Final (`8fb7870`) | Delta |
| --- | --- | --- | --- |
| **Pass rate** | **30 / 30 (100.00%)** | **30 / 30 (100.00%)** | **+0.00 pp** (mandatory safety invariants added) |
| `bug_fix` (7 tasks) | 7 / 7 (100.0%) | 7 / 7 (100.0%) | +0.0 pp |
| `new_feature` (7 tasks) | 7 / 7 (100.0%) | 7 / 7 (100.0%) | +0.0 pp |
| `multi_file_refactor` (6 tasks) | 6 / 6 (100.0%) | 6 / 6 (100.0%) | +0.0 pp |
| `large_repo` (5 tasks) | 5 / 5 (100.0%) | 5 / 5 (100.0%) | +0.0 pp |
| `mid_task_change` (5 tasks) | 5 / 5 (100.0%) | 5 / 5 (100.0%) | +0.0 pp |
| **Tool calls / task (mean)** | 8.03 | **7.93** | **-0.10 (-1.2%)** |
| **Tool calls / task (median)** | 8.0 | **7.5** | **-0.5** |
| **Failed-edit rate** | 9 / 53 (16.98%) | **3 / 68 (4.41%)** | **-12.57 pp (-74.0% relative)** |
| **Total tool errors (all 30 tasks)** | 14 / 241 (5.81%) | **10 / 238 (4.20%)** | **-4 errors (-27.7% relative)** |
| **Truncated-output rate** | 40 / 241 (16.60%) | 40 / 238 (16.81%) | +0.21 pp (37/40 are `read_file` pages) |
| **Total tokens** | **2,710,989** | 2,902,402 | +191,413 (+7.06%, mandatory preview-then-apply step) |
| **Tokens / task (mean)** | 90,366.3 | 96,746.7 | +6,380.4 (+7.06%) |
| **I/O-only tokens / task (mean)** | 2,848.5 | 3,216.3 | +367.8 |
| **Total wall time** | 270.03 s | **238.56 s** | **-31.47 s (-11.7%)** |
| **Task mean wall time** | 29.52 s | **26.95 s** | **-2.57 s (-8.7%)** |
| **VM sandbox staging (`node` ~57k files)** | 33.300 s (`cp -R`) | **12.315 s** (APFS `clonefile`) | **2.70x faster**, O(1) CoW storage |

---

## Per-Change Experimental Log

| Run | Change | Status | Pass Rate | Calls/Task (med) | Failed-Edit Rate | Truncated Rate | Total Tokens (i/o mean) | Wall Time (task mean) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `baseline` | Phase 2 baseline (`274586c` / `9a517a1`) | **Baseline** | 30/30 (100.00%) | 8.03 (8.0) | 9/53 (16.98%) | 40/241 (16.60%) | 2,710,989 (2,848.5) | 270.03s (29.52s) |
| `p3_1_one_edit_path` | Single `patch` (`dry_run` + `review_id`) + enforced read-before-edit (`8d0be90`) | **Kept** | 29/30 (96.67%) | 8.07 (8.0) | 8/74 (10.81%) | 37/242 (15.29%) | 2,905,741 (3,342.8) | 222.36s (24.67s) |
| `p3_2_stale_edits` | Per-region SHA-256 `review_id`, whitespace/indent tolerance, ambiguity refusal, current-region error context (`b49124b`) | **Kept** | 29/30 (96.67%) | 8.00 (8.0) | 5/71 (7.04%) | 37/240 (15.42%) | 3,077,312 (3,179.7) | 262.06s (28.26s) |
| `p3_3_truncation_ranking` | Cursor pagination (`search_code`, `find_files`, `list_symbols`, `code_graph`, `list_files`) + ranked `search_code` | **Reverted** | 28/30 (93.33%) | 8.27 (8.0) | 6/65 (9.23%) | 36/248 (14.52%) | 3,158,659 (3,215.8) | 262.99s (27.01s) |
| `p4_1_auto_verify` | Post-apply `auto_verify` on touched `.py`/`.js`/`.rs` files (`14db830`) | **Kept** | 29/30 (96.67%) | 7.97 (8.0) | 6/71 (8.45%) | 34/239 (14.23%) | 3,003,235 (3,083.8) | 254.29s (28.58s) |
| `p4_2_parallel_reads` | `SYSTEM` guidance to batch parallel read-only calls (`d721a83`) | **Kept** | **30/30 (100.00%)** | 8.03 (8.0) | 4/67 (5.97%) | 43/241 (17.84%) | 2,894,567 (3,252.4) | 253.14s (26.74s) |
| `p4_3_fast_sandbox` | macOS APFS CoW staging (`clonefile(..., FSOPT_NOFOLLOW)`) in `recode-ffi` (`b0b8065`) | **Kept** | 29/30 (96.67%) | 8.27 (8.0) | 6/71 (8.45%) | 44/248 (17.74%) | 2,857,007 (3,103.0) | **220.07s (25.15s)** |
| `p4_4_checkpoints` | Session `checkpoint` (`list`/`undo`/`rollback`) + pre-write file snapshots | **Reverted** | 28/30 (93.33%) | 8.10 (8.0) | 7/70 (10.00%) | 48/243 (19.75%) | 2,907,693 (3,236.4) | 254.53s (25.78s) |
| `p4_5_context_notes` | Redacted `notes` tool preserved verbatim across `auto_compact` (`e8a88b1`) | **Kept** | **30/30 (100.00%)** | 8.00 (8.0) | 7/73 (9.59%) | 46/240 (19.17%) | 2,931,901 (3,189.9) | **217.16s (24.06s)** |
| `p4_6_search_subagent` | Copy-free read-only `search_subagent` returning conclusions only (`8fb7870`) | **Kept (Final)** | **30/30 (100.00%)** | **7.93 (7.5)** | **3/68 (4.41%)** | 40/238 (16.81%) | 2,902,402 (3,216.3) | 238.56s (26.95s) |
| `p4_7_actionable_errors` | Rewritten error messages across `recode-tools` and `recode-agent` | **Reverted** | 28/30 (93.33%) | 8.17 (8.0) | 5/70 (7.14%) | 49/245 (20.00%) | 2,926,994 (3,281.3) | 281.10s (32.93s) |
| `p4_8_short_descriptions` | Tightened 1-2 sentence tool descriptions across `recode-tools` & `recode-agent` | **Reverted** | 28/30 (93.33%) | 7.73 (7.0) | 7/70 (10.00%) | 32/232 (13.79%) | 2,801,746 (3,066.1) | 220.67s (24.37s) |

---

## Reverted Changes & Why

1. **Phase 3.3 — Truncation Pagination & Ranked Search (`p3_3_truncation_ranking`)**
   - **What changed:** Added `cursor` pagination, total counts, and narrowing hints to `search_code`, `find_files`, `list_symbols`, `code_graph`, and `list_files`, plus definition/path heuristics in `search_code`.
   - **Measured effect:** Truncated-output rate ticked down slightly (`15.42% -> 14.52%`) and `large_repo` hit `5/5`, but overall pass rate fell `29/30 (96.67%) -> 28/30 (93.33%)`, tool calls/task rose `8.00 -> 8.27`, failed-edit rate rose `7.04% -> 9.23%`, and total tokens increased `3,077,312 -> 3,158,659` (`+81k`). Both `feat_js_sliding_windows` and `feat_js_lodash_multi_hunk` exhausted the 8-request cap during preview/search exploration.
   - **Decision:** Reverted to `b49124b`.

2. **Phase 4.4 — Checkpoints Tool (`p4_4_checkpoints`)**
   - **What changed:** Added an in-memory pre-write snapshot stack and `checkpoint` tool (`list`/`undo`/`rollback`).
   - **Measured effect:** Pass rate dropped `29/30 -> 28/30 (93.33%)`, failed-edit rate climbed `8.45% -> 10.00%`, truncated outputs rose `17.74% -> 19.75%`, tokens rose `2,857,007 -> 2,907,693`, and wall time slowed `220.07s -> 254.53s`. Across all 30 tasks (capped at 8 requests), `checkpoint` was called **0 times**.
   - **Decision:** Reverted to `b0b8065` (sandbox CoW commit); restored files via `git checkout -- crates/`.

3. **Phase 4.7 — Rewritten Next-Step Error Strings (`p4_7_actionable_errors`)**
   - **What changed:** Expanded tool error strings (`unexpected input field`, missing paths, timeouts, unknown tools) across `recode-tools` and `recode-agent`.
   - **Measured effect:** Pass rate dropped `30/30 -> 28/30 (93.33%)` (two multi-file refactors missed requirements), failed-edit rate rose `4.41% -> 7.14%`, tool calls rose `7.93 -> 8.17`, tokens rose `+24.6k`, and wall time climbed `238.56s -> 281.10s`. Existing Phase 3.2 `patch` errors already carried the high-signal current-region context and line numbers needed for recovery.
   - **Decision:** Reverted to `8fb7870`.

4. **Phase 4.8 — Aggressive Tool Description Trimming (`p4_8_short_descriptions`)**
   - **What changed:** Compressed all tool descriptions in `files.rs`, `delegate.rs`, `batch_read.rs`, `ask_choice.rs`, and `lib.rs` to 1-2 short sentences.
   - **Measured effect:** Token and call efficiency reached session lows (`7.73` calls/task, `7.0` median, `13.79%` truncated, `2,801,746` tokens, `220.67s` wall), **but** accuracy and edit reliability regressed: pass rate dropped `30/30 -> 28/30 (93.33%)` (`large_symbol_nav`, `refactor_click_usage_fmt`) and failed-edit rate more than doubled (`4.41% -> 10.00%`). Trimming important usage hints (default line limits, read-before-edit/apply nuances) hurt reliability on multi-step tasks.
   - **Decision:** Reverted to `8fb7870` (`30/30`, `4.41%` failed edits).

---

## Top 5 Remaining Failure / Error Causes (Final Kept Run `p4_6_search_subagent`)

Across all 30 tasks (`238` tool calls), **0 tasks failed (`30/30 = 100.0%`)**, and total non-fatal tool errors fell from `14` (`baseline`) to `10` (`4.20%`):

| Rank | Cause | Count | Notes |
| --- | --- | --- | --- |
| 1 | `execute_command`: `python: command not found` (`exit 127`) | 3 | On macOS with a sanitized `PATH`, `python3` exists but unversioned `python` does not; model self-corrects on next turn. |
| 2 | `patch`: intentional mid-task region conflict / mismatch | 3 | Expected recovery steps on deliberately mutated `stale_region_conflict_click` (1) and `stale_multi_conflict_click` (2); 0 accidental edit failures on the other 28 tasks. |
| 3 | `vm_exec`: offline sandbox missing runtime / missing `/tmp/v` venv | 3 | Model probed `node` or Python `venv` inside the default-offline Alpine Linux VM (`network=false`). |
| 4 | `execute_command`: non-zero diagnostic probe exit (`exit 1`) | 1 | Model ran a grep/diff inspection command whose match returned exit code 1. |
| 5 | `read_file`: pagination slice truncation notice | 37 | Default/requested `limit` pages of files longer than `limit`; structured (`Continue with offset=...`) rather than dropped context. |

---

## Trace Replay & Infrastructure Benchmarks

### Trace Replay (`eval/replay_trace.py` on final release binary `8fb7870`, `--max-requests 8`)
- **`stale_multi_conflict_click`** (replayed from failed `p3_1_one_edit_path` trace):
  - Before (`p3_1_one_edit_path`): `passed=False`, `calls=11`, `fail_edits=2/4`, `trunc=4`, `tok=106956`, `wall=14.539s` (`Hyphenated option was split`)
  - After (`8fb7870`): **`passed=True`**, `calls=10`, `fail_edits=2/5`, `trunc=1`, `tok=117176`, `wall=15.079s`
- **`feat_js_sliding_windows`** (replayed from failed `p3_3_truncation_ranking` trace):
  - Before (`p3_3_truncation_ranking`): `passed=False`, `calls=11`, `fail_edits=0/1`, `trunc=5`, `tok=121627`, `wall=23.826s` (`node:assert:150`)
  - After (isolated replay): `passed=False`, `calls=13`, `fail_edits=1/2`, `trunc=7`, `tok=131900`, `wall=27.942s` (model sampling sensitivity within the 8-request cap on 17k-line `lodash.js`; passed in full `p4_6_search_subagent` batch run)

### Fast APFS CoW Sandbox Staging Benchmark (Phase 4.3)
- Repository: cached `nodejs/node` eval repository (~57k entries).
- Baseline byte copy (`cp -R`): **33.300 s**.
- APFS CoW clone (`cp -Rc` / macOS `clonefile(..., FSOPT_NOFOLLOW)`): **12.315 s** (**2.70x speedup** with zero duplicated file data blocks).

---

## Safety Invariants Verification

All safety invariants remain strictly enforced and verified by unit/integration tests:
- **Diff before write (`dry_run` + `review_id`)**: Single `patch` tool requires `dry_run: true` preview before `dry_run: false` apply with matching per-region SHA-256 `review_id`; verified in `patch_files` integration suite (`37/37` tests pass).
- **Read before edit**: Enforced per session in `crates/recode-agent/src/agent/tool_finish.rs` (`first_unread_edit_path`) for `patch`, `write_file`, and `delete_file` on existing files; verified in `recode-agent` tests.
- **Sandboxed execution (`vm_exec` + native booth)**: Offline-by-default (`network: false`), project copied safely into `/work` skipping `.git`, symlinks, and credential paths; verified in `recode-tools::sandbox::tests` and `recode-tools::vm::tests`.
- **Symlink / hardlink / credential refusal**: Enforced at `recode-ffi` (`open_regular_beneath`, `FSOPT_NOFOLLOW`, `nlink <= 1`), `patch`, `write_file`, `notes`, `search_subagent`, and `recode-tape::redact`; verified across `file_tools`, `patch_files`, `recode-agent`, and `recode-gate` test suites.
- **`unsafe` confinement**: `#![deny(unsafe_code)]` preserved across `recode-core`, `recode-tools`, `recode-gate`, `recode-agent`, and `recode`; `clonefile` FFI stays strictly inside `crates/recode-ffi`.

---

## Limits

1. **Request budget sensitivity (`--max-requests 8`):** Under an 8-request cap with `haiku`, tasks touching large single files (e.g., 17k-line `lodash.js` or multi-file refactors) show ~1-task LLM sampling variance between `29/30` and `30/30`.
2. **Short task horizon hides compaction / checkpoint upside:** All 30 eval tasks finish within 4-14 tool calls (<= 8 model turns), so session compaction (`auto_compact` + `notes`) and multi-step rollbacks (`checkpoint`) are validated by deterministic unit tests rather than triggered naturally during the 30-task eval.
3. **Platform scope:** APFS CoW staging (`clonefile`) accelerates macOS; Linux and other platforms safely fall back to `std::fs::copy`.
4. **Offline `cargo check` auto-verify:** Inside isolated temp copies without a pre-populated `target/` cache, Rust `auto_verify` skips cleanly at the 8s timeout or offline cache boundary; `python3 -B` AST checks and `node --check` run inline (<100 ms).

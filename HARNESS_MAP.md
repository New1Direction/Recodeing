# Recodeing Harness Map (Phase 1 Baseline Audit)

Baseline commit audited: `harness-eval` (`crates/recode-tools/src/*`, `crates/recode-agent/src/*`, `crates/recode-gate/src/*`).
No harness code was changed prior to producing this map.

## Architecture Overview

1. **Tool definition & preparation**: `recode_tools::specs()` defines 14 built-in project tools ([files.rs](crates/recode-tools/src/files.rs)). `Agent::builtin_tools()` ([agent/turns.rs](crates/recode-agent/src/agent/turns.rs)) filters built-ins by `AgentProfile` and adds up to 10 agent-level tools (`ask_choice`, opt-in `batch_read`, opt-in `list_riffs`/`load_riff`, opt-in `find_takes`/`playback_take`, opt-in `delegate_investigation`/`delegate_investigations`, opt-in `delegate_edit`/`delegate_edits`). External MCP tools are attached via `recode_mcp::Hub`.
2. **Pre-flight & safety gate**: Every built-in call goes through `recode_tools::prepare(call, root)` (validates schema, types, byte bounds, path component/byte limits, and symlink traversal via `check_path`), checks `swarm::restricted_path` / `swarm_write_scope`, checks `GuardedSet` (`protected_path` refusal on reads & writes), and consults `Gate::check` (stages: workspace guard -> guarded files -> command guard -> mode (`ask`/`workspace`/`free`/`bypass`) -> rules -> `PreToolUse` hooks -> remembered/prompted approval).
3. **Parallelism**: `Agent::run_turn` executes runs of >= 2 consecutive built-in `ReadOnly` calls in parallel (up to `max_parallel_tools = 8` via `tokio::task::JoinSet`) for `list_files`, `read_file`, `search_code`, `find_files`, `list_symbols`, `code_graph`, and `preview_patch`.

---

## Tool Inventory (24 Built-in & Agent Tools)

### A. Project File & Execution Tools (`crates/recode-tools`)

#### 1. `list_files` (`Effect::ReadOnly`)
- **Inputs**: `path?: string` (optional relative or project-inside dir, defaults to `"."`; `additionalProperties: false`). Path limits: max 32 components, 255 bytes/component, 4,096 bytes total.
- **Output Caps**: Max 1,000 raw directory entries (`recode_ffi::list_directory_prefix(..., 1000, 1_048_576)`), max 24 KiB output (`24 * 1024 - 256` bytes). Appends `/` for dirs, ` (symlink)` for symlinks, ` (type unavailable)` for unknown. JSON-encodes names. Omits entries blocked by `read_allowed` or matching `recode_tape::redact::scan`.
- **Truncation Notices**: `[listing stopped after 1000 entries]`, `[listing stopped at the 24 KiB output limit; results may be incomplete]`, `[<N> unsupported or credential-like entries skipped; results may be incomplete]`. No total count, no cursor, no narrowing hint.
- **Error Messages**:
  - ``unexpected input field `<key>` ``
  - `` `path` must be a non-empty string``
  - `"path is outside the project"`, `"parent traversal is not allowed"`, `"symlinks are not supported by these tools"`
  - `"directory path exceeds 32 components"`, `"directory path component exceeds 255 bytes"`, `"directory path exceeds 4096 bytes"`
  - `"cannot open the project directory without following links"`, `"cannot open the directory without following links"`, `"cannot list directory: <err>"`

#### 2. `read_file` (`Effect::ReadOnly`)
- **Inputs**: `path: string` (**required**), `offset?: int` (`1..=8388609`, default `1`), `limit?: int` (`1..=2000`, default `200`), `line_byte_offset?: int` (`0..=268435456`, requires explicit `offset` and `limit=1`).
- **Output Caps**: Max file size `8 MiB` (`8 * 1024 * 1024`). Supports UTF-8 text and valid PNG/JPEG/GIF/WEBP images (returned as `Part::Image`). Output capped at `24 KiB - 256` bytes; each line capped at `2,000` bytes (`MAX_READ_LINE_BYTES`). Entire file is redacted BEFORE line slicing.
- **Truncation Notices**: `[empty file]`, `[offset <O> is beyond the file's <T> total lines]`, `[line shortened: <N> bytes omitted; continue with offset=<L>, limit=1, line_byte_offset=<B>]`, `[Showing lines <start>-<end> of <total> total. Continue with offset=<next>.]`.
- **Error Messages**:
  - `"binary files are not supported"`, `"file is not UTF-8"`, `"file exceeds the 8388608-byte limit"`
  - `"path is not a regular file, is hard-linked, or cannot be opened without following links"`
  - `"file contains recognized multiline sensitive content; line ranges are unavailable"`
  - `` `line_byte_offset` requires an explicit `offset` and `limit=1` ``, `` `line_byte_offset` is beyond line <L>'s <B> redacted bytes ``, `` `line_byte_offset` must be a UTF-8 character boundary ``
  - `"output could not be safely redacted"`

#### 3. `write_file` (`Effect::IdempotentEffect`)
- **Inputs**: `path: string` (**required**), `content: string` (**required**).
- **Output Caps**: Max `content` size `256 KiB`. Returns `"wrote <N> bytes to <path>"`. No diff returned. Creates parent directories automatically. Preserves permissions if file exists, uses `NamedTempFile` + `persist`.
- **Error Messages**:
  - `` `content` exceeds the 262144-byte limit ``, `` `content` must be a string ``
  - `"target is not a regular file"`, `"cannot create parent directory: <err>"`, `"cannot preserve permissions: <err>"`, `"cannot replace target: <err>"`
  - **Gap**: Read-before-edit is only stated in the description (`"Read an existing file before changing it."`), NOT enforced in code; also performs no symlink/hardlink re-check on the destination itself beyond initial `check_path`.

#### 4. `edit_file` (`Effect::NonIdempotentEffect`)
- **Inputs**: `path: string` (**required**), `old_text: string` (**required**, non-empty, <= 256 KiB), `new_text: string` (**required**, <= 256 KiB, != `old_text`), `replace_all?: bool` (default `false`).
- **Matching & Caps**: Reads regular non-symlink non-hardlinked UTF-8 files up to `8 MiB`; large (> 256 KiB) files limited to `100,000` lines and `10,000` matches. Uses `recode_ffi::locate` up to `LocateRung::Indentation` (`Exact` -> `LineEndings` -> `TrailingWhitespace` -> `Indentation`) for single edits, or `LocateRung::Exact` when `replace_all=true`. Diff preview capped at `16 KiB`.
- **Truncation Notice**: `[diff truncated; inspect the file for all changes]`.
- **Error Messages**:
  - `"large edit exceeds the 10000-match limit; use more specific old_text"`, `"large edit exceeds the 100000-line limit"`
  - `"replace_all requires exact matches; read the file again"`
  - `"old_text did not match; nearest is line <L>; read the file again"` (or `lines <A>-<B>`): **does NOT return current text of that region**, forcing another `read_file` round-trip.
  - `"old_text matched more than one place (<N> matches, lines <list>); provide more context"`
  - `"old_text matched more than one overlapping place; provide more context"`
  - `"multiline edits are not supported in files with mixed line endings"`
  - `"the replacement produces no change after preserving file style"`
  - `"file changed during the edit; read it again"`
  - `"file exceeds the 8388608-byte limit"`, `"binary files are not supported"`, `"file is not UTF-8"`

#### 5. `patch_files` (`Effect::NonIdempotentEffect`)
- **Inputs**: `edits: array` (`1..=8` items, **required**), `review_id?: string` (64 lowercase hex chars). Each item has `path: string` (**required**, project-relative or absolute inside the project, distinct after normalization), `op?: "update" | "create" | "delete"` (default `"update"` or `"create"` if `content` given), `content?: string`, `old_text?: string`, `new_text?: string`, `replacements?: array<{old_text, new_text}>`.
- **Matching & Caps**: Max `8` files, max `32` replacements total, max `256 KiB` per file (`PATCH_MAX_FILE_BYTES`), max `512 KiB` combined input (`PATCH_MAX_INPUT_BYTES`), diff output capped at `24 KiB` (`[diff truncated; inspect the files for all changes]`). Uses **strict `str::find` exact matching only** (no whitespace/indent tolerance, no `replace_all`). Refuses special mode bits (`0o7000`), visible xattrs, ACLs, uid/gid/mode drift, and recognized credentials anywhere in file/diff/input. Rolls back earlier files in batch on error if possible, otherwise sets `outcome_unknown: true`.
- **Error Messages**:
  - `"unexpected patch input field"`, `"review_id must be 64 lowercase hexadecimal characters"`, `"patch_files does not accept preview page fields"`, `"provide between 1 and 8 edits"`
  - `"patch input exceeds 524288 bytes"`, `"patch contains unsafe or credential-like text"`, `"patch paths must be inside the project"`, `"patch paths must be distinct after normalization"`, `"a patch path cannot be used safely"`
  - `"old_text did not match <path>"` (**no nearest line, no current text**), `"old_text matched more than once in <path>"`, `"replacement ranges overlap in <path>"`, `"replacements would not change <path>"`
  - `"cannot open <path> as an unlinked regular file"`, `"<path> has unsupported special permission bits"`, `"cannot safely preserve visible attributes or ACLs on <path>"`, `"<path> contains recognized credential-like text"`
  - `"the reviewed patch or target changed; review it again"` (`code: "patch_review_changed"`), `"cannot verify the reviewed patch; no files were written"` (`code: "patch_review_unverified"`)
  - `"a patch target changed or became unavailable; no files were written"`
  - `"patch stopped after files may have changed; inspect the project before retrying"` (`code: "patch_outcome_unknown"`)

#### 6. `preview_patch` (`Effect::ReadOnly`)
- **Inputs**: Same `edits` & `review_id` as `patch_files`, plus `diff_offset?: int` (`>= 0`, requires `review_id`), `diff_limit?: int` (`4..=24576`, default `2048`).
- **Behavior & Caps**: Computes diffs in memory without writing; computes `review_id = sha256(["recode-patch-review@v3", root, rows, diff])` where `rows` hashes **entire `original` file content, entire `updated` content, `dev`, `ino`, `mode`, `uid`, `gid`**. Thus ANY unrelated change anywhere in the file invalidates `review_id`.
- **Truncation**: Returns byte slices `Diff bytes A..B of Total` + `Next diff offset: N (supply this review ID)`.
- **Error Messages**: Same candidate errors as `patch_files`, plus `"a nonzero diff_offset requires a review_id"`, `"diff_limit is outside the supported page size"`, `"diff_offset is outside the preview or not on a UTF-8 boundary"` (`patch_preview_offset`).

#### 7. `execute_command` (`Effect::NonIdempotentEffect`)
- **Inputs**: `command: string` (**required**, non-empty trimmed, <= 256 KiB), `workdir?: string` (defaults `"."`, must be existing dir inside project without symlinks), `timeout_ms?: int` (`1..=1_800_000`, default `120_000`).
- **Behavior & Caps**: Runs `/bin/bash -c <command>` (or `/bin/sh`) in foreground with filtered env (strips `*_API_KEY`, `*_TOKEN`, `*_SECRET`, `*PASSWORD*`, `DYLD_*`, `LD_PRELOAD`, `RECODE_*`; sets `GIT_TERMINAL_PROMPT=0`, `PAGER=cat`, `NO_COLOR=1`, `TERM=dumb`). Respects `Booth::{Off, Auto, Required, Vm}`. If native capture drops bytes or command times out / is killed / cancelled, **both stdout and stderr are completely omitted** (`[output omitted because capture was incomplete before secret redaction]`) so partial credentials cannot leak.
- **Error Messages**: `` `command` must not be empty ``, `` `workdir` must be an existing directory ``, `` `timeout_ms` must be an integer between 1 and 1800000 ``, `"cannot apply the requested jail; command did not run: <err>"`, `"the jail launcher is unavailable; command did not run"`, `"the booth could not start; command did not run: <launcher stderr>"` (these three carry data code `booth_unavailable`; under the default booth they add a line naming `--booth off`), `"command was cancelled before it started"`, `"command outcome is unknown: <err>"`, `"timed out after <N> ms"`, `"killed by signal <S>"`, `"exit code <code>"`.

#### 8. `vm_exec` (`Effect::NonIdempotentEffect`)
- **Inputs**: `command: string` (**required**, non-empty trimmed, <= 64 KiB in sandbox worker / 256 KiB prepare), `preset?: string` (`<= 48` chars), `network?: bool` (default `false`), `timeout_ms?: int` (`1000..=300_000`, default `60_000`).
- **Behavior & Caps**: Copies up to `5,000` files / `32 MiB` total / `256 KiB` per file into a temp dir (`fs::copy` per file, skipping `.git`, symlinks, `sensitive_project_path`) and boots an `unkernel` Linux VM via Node.js >= 24. Output capped at `48 KiB` (`48 * 1024`) in Rust and `65,536` chars in JS worker (`...[output clipped]`, `...[output truncated]`). Requires Node 24+ (fails on systems with Node 22).
- **Error Messages**: `"Command must not be empty."`, `"Command exceeds 65536-byte limit."`, `"Instant Sandbox needs Node.js 24 or newer (macOS: `brew install node`)."`, `"Could not locate `npm` alongside Node.js 24+."`, `"Could not set up the Linux sandbox engine (internet needed on first setup): <err>"`, `"Command timed out after <N>s."`.

#### 9. `search_code` (`Effect::ReadOnly`)
- **Inputs**: `pattern: string` (**required**, 1..=1024 bytes), `path?: string` (defaults `"."`), `glob?: string | string[]` (up to 64 patterns of 1024 bytes), `literal?: bool`, `case_insensitive?: bool`, `word?: bool`, `max_results?: int` (`1..=500`, default `100`).
- **Behavior & Caps**: Walks alphabetically (`WalkBuilder`), depth <= 32, max `100,000` files, `20s` deadline, max `8 MiB` file, scans first `16,384` bytes/line (`MAX_SCAN_LINE`), displays max `2,000` bytes/line (` [line truncated]`), max `24 KiB` (`MAX_OUTPUT_BYTES - 1024`) output. **No relevance ranking** (pure alphabetical traversal; tests/docs/fixtures appear alongside/before definitions), **no total match count**, **no pagination cursor**.
- **Truncation Notices**: `[search stopped at <reason>; results may be incomplete]`, `[<N> unreadable, linked, ... entries skipped; results may be incomplete]`, `[<N> long line(s) searched only through their first 16384 bytes]`, `[directories deeper than 32 levels were not searched]`.

#### 10. `find_files` (`Effect::ReadOnly`)
- **Inputs**: `glob: string` (**required**, <= 1024 bytes, relative, no `..`, no control chars), `path?: string` (defaults `"."`), `query?: string` (optional fuzzy scorer query, <= 128 bytes), `limit?: int` (`1..=1000`, default `100`).
- **Behavior & Caps**: Walks up to `100,000` entries, depth <= 32, `20s` deadline, `24 KiB` output cap (`MAX_OUTPUT_BYTES - 512`). When `query` is given, collects up to `5,000` files (`FUZZY_MAX_CANDIDATES`) / `512 KiB` (`FUZZY_MAX_INPUT_BYTES`) and fuzzy-ranks via C++ FFI. Stops at limit/budget without total count or cursor pagination.
- **Notices**: `"no matching files returned"`, `[search stopped at the result or output limit; results may be incomplete]`, `[search stopped at the fuzzy candidate limit (5,000 files or 512 KiB); results may be incomplete]`, `[directories deeper than 32 levels were not searched; results may be incomplete]`.

#### 11. `list_symbols` (`Effect::ReadOnly`)
- **Inputs**: `path?: string`, `query?: string` (<= 128 bytes), `kind?: string` (`fn|struct|enum|trait|impl|type|const|class|interface|method|mod`), `limit?: int` (`1..=400`, default `200`). All optional (`additionalProperties: false`).
- **Behavior & Caps**: Regex-free line parser for Rust, TS/JS, Python, Go. Caps: max `200` files, max `2 MiB` per file, depth <= 32, `10s` deadline, `160`-char signature, `24 KiB` output. No cursor, no total symbol count; silently stops scanning files after 200 files.
- **Notice**: `[truncated at <reason>; refine path, query, or kind to narrow results]`.

#### 12. `code_graph` (`Effect::ReadOnly`)
- **Inputs**: `path?: string`, `query?: string` (<= 128 bytes), `limit?: int` (`1..=200`, default `120`).
- **Behavior & Caps**: Parses imports/`mod`/`use` in Rust, TS/JS, Python, Go across up to `200` files (`DEFAULT_MAX_FILES`), `2 MiB` per file, `10s` deadline, up to 80 top hub nodes, `24 KiB` output cap. Reports `[truncated at 200 files]`, `[... <N> more edges omitted; pass path or query to narrow]`, `[truncated at 24 KiB; narrow with path or query]`. No cursor pagination.

#### 13. `delete_file` (`Effect::NonIdempotentEffect`)
- **Inputs**: `path: string` (**required**).
- **Behavior & Safety**: Refuses symlinks, hardlinks (`nlink > 1`), directories, non-regular files, and guarded paths (`GuardedSet`). Returns `"deleted <rel>"`.

#### 14. `move_file` (`Effect::NonIdempotentEffect`)
- **Inputs**: `from: string` (**required**), `to: string` (**required**).
- **Behavior & Safety**: Refuses same source/dest, symlinks, hardlinks, directories, guarded targets; falls back to copy+remove on `CrossesDevices`. Returns `"moved <from> to <to>"`.

---

### B. Agent-Level Tools (`crates/recode-agent`)

#### 15. `ask_choice` (`Effect::ReadOnly`)
- **Inputs**: `question: string` (1..=400 bytes, single line), `options: string[]` (2..=5 unique items, 1..=80 bytes), `allow_other?: bool` (default `true`).
- **Behavior**: Interactive choice prompt; in headless `-x` mode (`!can_ask`), returns error telling the model to decide itself (`"Choose the most reasonable option yourself..."`).

#### 16. `batch_read` (`Effect::NonIdempotentEffect`, opt-in `--local-workers`)
- **Inputs**: `calls: array` (`1..=16`), each `{ id, worker: "local-a" | "local-b", timeout_ms?: 1..=30000, operation: { type: list_files|read_file|search_code|find_files, ... } }`.
- **Caps & Overlap**: Copies project to two temp dirs (`local-a`, `local-b`); fails if snapshot > `2,000` files / `4,000` entries / `8 MiB`; per-call JSON capped at `2,048` bytes (else omitted), total report `64 KiB`. Completely redundant with `Agent::run_turn`'s built-in parallel `ReadOnly` execution on live files!

#### 17-18. `list_riffs` / `load_riff` (`Effect::ReadOnly`, opt-in `--skill` / `--discover-skills`)
- Lists explicitly selected `SKILL.md` snapshots (`max 8`, `64 KiB` each, `256 KiB` total) or loads one with `{baseDir}` / `$ARGUMENTS` expansion (`MAX_OUTPUT_BYTES = 64 KiB`).

#### 19-20. `find_takes` / `playback_take` (`Effect::ReadOnly`, opt-in `--allow-history-search` / `--allow-history-read`)
- Searches saved project conversation index (`limit: 1..=10`, preview `2 KiB`) and paginates saved messages (`after_seq`, `limit: 1..=16`, `64 KiB` output cap).

#### 21-24. `delegate_investigation`, `delegate_investigations`, `delegate_edit`, `delegate_edits` (`Effect::NonIdempotentEffect`, opt-in `--delegate-readonly` / `--delegate-edit` / `--delegate-edit-parallel`)
- Spawns 1-3 isolated helper agents (`max 8` requests each, max 3 total helper attempts/turn) on filtered temp project copies (`2000` files / `8 MiB` snapshot limits in `swarm::snapshot`). Read-only helpers (`Code`, `Tests`, `Review`) have read/search/symbol/graph/batch_read tools; edit helpers also have file edit tools + optional post-condition command (`DelegateVerificationConfig`). Diffs capped at `32 KiB`, reports `16 KiB`. Does NOT auto-apply changes and fails on repos > `2,000` files / `8 MiB`.

---

## Where Tools Overlap & Known Gaps

1. **Three conflicting edit tools (`edit_file`, `patch_files`, `preview_patch`)**:
   - `edit_file` supports up to 8 MiB files, `replace_all`, and fuzzy whitespace/indent matching, but has no multi-file batching and no `review_id`.
   - `patch_files` supports up to 8 files and 32 replacements + `review_id`, and even implements `op: "create" | "delete"` in `files/patch.rs` despite its own tool description claiming `"No file creation, deletion"` — yet it lacks whitespace tolerance, caps files at 256 KiB, and overlaps with `write_file`/`delete_file`.
   - `preview_patch` duplicates `patch_files`'s schema just to set preview mode.
   - Read-before-edit is only a prose instruction (`SYSTEM` & descriptions), not enforced before mutations.
2. **Stale edit friction**:
   - `preview_patch`/`patch_files` `review_identity` hashes full file bytes (`original`, `updated`) and full `dev`/`ino`, so an unrelated edit 200 lines away invalidates `review_id`.
   - When `old_text` fails to match in `edit_file`, only line numbers (`nearest is line X`) are returned (no code text); `patch_files` returns only `"old_text did not match <path>"` with zero location or content hints.
3. **Truncation without pagination/counts & unranked search**:
   - `search_code`, `find_files`, `list_files`, `list_symbols`, `code_graph` all drop remaining results at 24 KiB or entry/file caps without total counts, cursors, or narrowing recipes.
   - `search_code` sorts strictly by path, so tests/docs/fixtures push definitions/source matches out of the 100-result / 24 KiB window in large repos.
4. **Phase 4 Readiness Gaps**:
   - **Auto-verify**: Main `Agent` runs zero automatic syntax/typecheck/test verification after applying edits.
   - **Fast sandbox**: `sandbox.rs` (`vm_exec`) copies up to 5,000 files byte-for-byte via `std::fs::copy` (plus hard-requires Node 24+), and delegation/swarm snapshots copy files byte-for-byte with a 2,000-file/8 MiB cap.
   - **Checkpoints**: `patch_files` only rolls back *within* an interrupted multi-file apply; there is no post-apply undo/rollback checkpoint tool across edits in a session.
   - **Context compaction & notes**: `bounce.enabled` defaults to `false`, compaction only triggers *after* a turn ends (never mid-turn during long tool loops), and there is no scratchpad/notes store preserved across compaction.
   - **Search subagents**: `delegate_investigation` is disabled by default and copies the entire project to a temp dir (failing on repos > 2,000 files / 8 MiB) instead of searching read-only directly under `GuardedSet`.
   - **Error actionability & descriptions**: Multiple error strings say `"read the file again"` or omit corrective parameters; agent tool descriptions (`delegate_*`, `batch_read`, `patch_files`) are 150-300+ words each and duplicate safety caveats.
   - **Trace replay**: No automated trace-replay runner exists to reproduce and compare failed runs.

## Limits

This map reflects the codebase at commit `harness-eval` prior to eval and Phase 3/4 changes. External MCP server tool schemas vary dynamically at runtime and are excluded from this built-in inventory.

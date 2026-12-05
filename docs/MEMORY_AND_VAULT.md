# Bitter-Lesson Memory, Verification Receipts & Trace Vault

Recodeing replaces lossy LLM `/compact` summaries and disposable chats with **never-deleted append-only history**, **zero-LLM deterministic memory projection**, **verifiable execution receipts**, and **one-click market-ready `.zip` exports**.

---

## 1. Bitter-Lesson Memory Architecture

Instead of trusting an LLM to summarize away file paths, compiler errors, and CLI flags—or maintaining fragile vector embeddings—Recodeing stores raw history verbatim and projects it deterministically for regex retrieval:

```text
recode.db (append-only SQLite, never deleted)
   │
   ├─► After every turn (zero LLM cost):
   │     memory/projects/<repo-slug>/
   │       ├── 2026-12-02_<take_id>.md   # Secret-redacted, repeated-tool-collapsed transcript
   │       ├── INDEX.md                    # Chronological fact index with take#seq & rl_grade
   │       └── index_manifest.json
   │     memory/global_index.md            # Cross-project pointers
   │
   └─► Sandbox-safe agent tools:
         ├── recall_search(query, scope="project"|"all", regex?, limit?)
         └── recall_read(take, start_seq, end_seq?, limit?)
```

### What the Projector Does Deterministically
- **Zero-LLM & Atomic:** Pure Rust formatting (<5 ms per turn), written via `.tmp` + `rename`.
- **Secret-Redacted:** Runs `korg-redact@v1` (`recode_tape::redact`) across all text, tool calls, and tool outputs before writing Markdown.
- **Repeated-Tool Deduplication:** Collapses superseded bulky (>800 B) tool outputs with matching arguments into 1-line stubs pointing back to `take:<id>#<seq>` so search stays high-signal.
- **Exact Pointers:** Every Markdown header (`### [take:tk_...#42 2026-12-02 14:05Z]`) embeds the exact SQLite coordinate for `recall_read`.

### Syncing Across Machines (NAS / Syncthing / iCloud)
Point `RECODE_MEMORY_DIR` (or `--memory-dir <DIR>`) to any synced folder:

```sh
export RECODE_MEMORY_DIR="$HOME/Syncthing/recode-memory"
recode --provider anthropic --model claude-sonnet-5-5
```

Because projected logs are plain append/overwrite Markdown files rather than a locked SQLite DB, they sync cleanly across machines and work directly with external `rg` workflows as well. To index historical `recode.db` sessions into `memory/`, click **Trace Vault → Sync Memory Index** (or call `POST /api/memory/backfill`).

---

## 2. Zero-LLM Deterministic Compaction & Continuous Main Chat

By default (`BounceMode::Deterministic`), automatic context compaction never calls an LLM:

1. Projects the active take into `memory/` so all earlier turns are immediately searchable.
2. Generates a deterministic **Chapter Card** containing:
   - Exact pointer span (`take:<id>#1..=N`) and projected Markdown path
   - Verbatim user prompts (oldest → newest)
   - Modified files extracted from edit tools
   - Verification commands and exit codes
   - Preserved session `/notes`
3. Keeps your prompt-cache prefix stable between rollovers and gives the model explicit instructions to call `recall_search` / `recall_read` rather than guessing forgotten details.

To opt back into legacy LLM summarization, pass `--compact-mode llm` (or set `bounce.mode: "llm"` in `settings.json`).

In the Dashboard UI, opening a workspace shows a **Continue Project Main Chat** card for the latest thread in that repo, with an optional **Auto-resume** toggle for continuous cross-day workflows. Use `/recall <query>` anytime in chat to search projected Markdown logs and jump directly into matching conversations.

---

## 3. Verifiable Execution & In-Memory `checkpoint` Rollback

- **Auto-Verify on Edits:** Both `patch` and `write_file` automatically run syntax/compile checks after writing `.py` (`python3 ast.parse`), `.js`/`.mjs`/`.cjs` (`node --check`), and `.rs` (`cargo check -p <pkg> --offline`) files.
- **In-Memory `checkpoint` Tool:** Normal agents can snapshot up to 8 named file sets (16 paths/checkpoint, 256 KiB/file, 2 MiB RAM cap) with `action="save"`, `"list"`, or `"restore"`—rolling back broken multi-file refactors without touching `.git` or bloating disk.
- **`--verify-before-done`:** When passed on CLI, intercepts `EndTurn` if files were edited without a passing verification check, nudging the agent once with the exact modified file list and failure status.
- **Turn Verification Receipts:** Every completed turn computes a deterministic `rl_grade`:
  - `verified_pass` — at least one verification command (`cargo test/check/clippy/build`, `pytest`, `npm/pnpm/yarn/bun test`, `vitest`, `jest`, `go test`, `node --check`, `tsc`, `ruff`, `eslint`) ran and the latest check exited `0`.
  - `verified_fail` — a verification check ran and failed, or reported no exit code (an unknown exit code is not a pass).
  - `unverified` — no verification check ran.

---

## 4. One-Click Trace Vault (`.zip` Market Export)

Open **Trace Vault** from the left rail (or run `/vault`) to:
- Toggle **Auto-Save for Market** (`1` Daily, `3` days default, or `7` Weekly background cadence).
- Click **Export .zip Now** or **Export All Traces** for immediate download.

Bundles are written atomically to `~/Documents/Recodeing-Traces/recode-traces-YYYYMMDD-HHMMSS-<hash>.zip` (incremental watermark prevents duplicating unchanged conversations unless **Export All Traces** is clicked).

### `.zip` Archive Contents

| File | Description |
| --- | --- |
| `trajectories.jsonl` | One `recode.trajectory.v1` JSON object per conversation: turns, reasoning, tool calls/results, token counts, hashed `project_id` (`proj_<sha256_12>`), and full `"verification"` receipt (`rl_grade`, `verified_pass`, scrubbed `files_modified`, `commands`, `shell_fallbacks`). |
| `sft_messages.jsonl` | OpenAI/ShareGPT-compatible `{id, model, license, messages, metadata}` JSONL (`user`, `assistant` + `tool_calls`, `tool` roles) with `rl_grade` and token totals in `metadata`. |
| `manifest.json` | Format version (`recode-trace-bundle@v1`), license tag, redaction counts, RL pass rate (`verified_pass_rate`), models represented, and SHA-256 checksums for every file. |
| `DATASET_CARD.md` | Marketplace/lab-ready README summarizing dataset statistics, scrubbing rules, and schemas. |

Every string passes through `ScrubContext`: API keys/tokens are redacted, project roots and home paths become `/workspace` and `<HOME>`, and emails/non-loopback IPv4 literals are replaced with `<EMAIL>` and `<IP>`.

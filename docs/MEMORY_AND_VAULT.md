# Memory, receipts and saved sessions

Recodeing keeps every conversation (a take) in its database, `recode.db`, and the database refuses
to change or delete a message once it is written. From that history it builds three things:

- **Memory:** a Markdown copy of each take that the model can search, so details survive
  compaction without an LLM summary.
- **Receipts:** an `rl_grade` that says whether a check such as `cargo test` ran and passed.
- **Saved sessions** (called the Trace Vault before): `.zip` bundles of your takes, scrubbed, for use as training data.

## History

`recode.db` lives in Recodeing's data folder, `~/.local/share/recode/` on every system (move it
with `XDG_DATA_HOME` or `RECODE_HOME`). SQLite triggers abort any change to or deletion of a
message or a compaction record. A take cannot be deleted from Recodeing; you can shelve it.

## Memory

After each turn that finishes, Recodeing writes the take to Markdown, with no model call:

```text
<data>/memory/
  projects/<folder name>-<8 hex>/     one folder for each project path
    <YYYY-MM-DD>_<take id>.md         the take, redacted and trimmed
    INDEX.md                          one line per take, newest first
    index_manifest.json
  global_index.md                     every project's takes
  global_index_manifest.json
```

The folder name is the project folder's name, up to 28 characters, then the first 8 hex digits of
a SHA-256 of its absolute path. Each message gets a header with the take and sequence number the
model can read it back by, `### [take:<id>#<seq> YYYY-MM-DD HH:MMZ] <role>`. Writing the Markdown:

- **redacts secrets** with `recode-redact@v1` in text, thinking, tool arguments, tool results, the
  title, the project root and the model name;
- **trims**: tool output to 4,000 characters, thinking to 1,200 and tool arguments to 600; images
  and documents are left out, and so are Recodeing's own harness messages;
- **collapses repeats**: when a later call has the same tool and the same arguments, an earlier
  result over 800 bytes becomes one line pointing at it, `[collapsed repeated output (N bytes);
  verbatim at take:<id>#<seq>]`;
- writes each file to a temporary name and renames it into place.

`INDEX.md` lists a project's latest 120 takes, each with its pointer span, `rl_grade`, a preview
and up to 4 changed files. `global_index.md` lists the latest 200 across projects.
The model has the first 24 lines of `INDEX.md` in its instructions. The agent reads them when it starts. In the
dashboard it reads them again when you come back to its chat from another one and it was idle when you left.

The model reads memory with two tools:

- `recall_search(query, scope, regex, limit)`: `scope` is `project` (the default) or `all`;
  `limit` defaults to 12, at most 25. It searches the memory files, and the conversations in the
  database that have no match there. When both have more than `limit`, each gets half. The database
  is searched by words, all of which have to be in a conversation, also when `regex` is set.
- `recall_read(take, start_seq, end_seq, limit)`: reads messages from the database itself,
  10 by default and at most 20, up to 32 KiB.

`--memory-dir DIR` or `RECODE_MEMORY_DIR` moves the memory folder; the dashboard and the ACP server
read only the variable. To write memory for older takes, click **Saved sessions → Sync Memory Index**
in the dashboard (or `POST /api/memory/backfill`): it covers your 500 most recent takes, pinned
first, except shelved, on-hold and overdub takes.

## Compaction

When a conversation is about to fill the model's context, Recodeing compacts it: between two steps
of a turn that is still running, or after the turn. That is at 90% of the model's context, or of the
length from which its provider charges more, whichever comes first (`bounce.threshold_percent`). A
summary takes the place of the older part. Nothing is deleted: the saved chat keeps every message,
and shows a note where it was summarized.

These stay as they are:

- the last steps, each a reply and the results of its calls: the newest one always, and others while
  they fit in a quarter of the room that is left, at most 64 KiB;
- what you wrote in this turn, word for word. Of more than 32 KiB the first 24 and the last 8 stay.
  The newest 6 pictures and 6 documents that came with it stay too, up to 4 MiB of each;
- the project's guidance, and the newest other notes of Recodeing;
- your session `/notes`, the project's lessons, and the names of the helpers that still run.

By default (`bounce.mode: "deterministic"`) no model is called. Recodeing writes the take to memory,
and the summary is a **Chapter Card** of up to 56 KiB:

- the pointer span of what was compacted, and the Markdown file's path when memory is on;
- your last 20 prompts, redacted and cut to 220 characters each;
- up to 100 files changed by the edit tools;
- the last 12 check or failed commands, with exit codes;
- up to 400 characters of the model's latest state;
- instructions to use `recall_search` and `recall_read` rather than guess.

The next card takes over what this one says. An earlier summary that a model or a handoff wrote is
kept as it is, up to 16 KiB. To have a model write the summaries, pass `--compact-mode llm` or set
`bounce.mode` to `"llm"` in `settings.json`; it uses the helper model when one is set.

When what stays is long by itself, Recodeing waits until the conversation has grown by an eighth of
the limit, or to 95% of the model's context, before it compacts again. When it cannot write a
summary, the chat says so and goes on with all of its messages.

In the dashboard, a project shows a **Continue Project Main Chat** card for its latest take, with
an **Auto-resume** switch. `/recall <query>` in the dashboard searches memory and opens a matching
take.

## Checks after edits

- **Auto-verify.** After `patch` or `write_file`, Recodeing checks what changed:
  - `.py`: parses it with `python3`, then runs `ruff --select F821,F401`;
  - `.js`, `.mjs`, `.cjs`: `node --check`;
  - `.ts`, `.tsx`: `tsc --noEmit` when there is a `tsconfig.json`;
  - `.go`: `go vet` when there is a `go.mod`;
  - `.rs`: `cargo check --offline`, for the touched packages when the root `Cargo.toml` is a
    workspace and 1 to 4 packages changed.

  It checks at most 8 files a language and 4 Go folders, with an 8-second limit.
- **`checkpoint`.** The model can save up to 8 named sets of files (16 paths each, 256 KiB a
  file, 2 MiB in all) in memory, list them, and restore one, without touching `.git`.
- **`--verify-before-done`.** When the model ends a turn that changed files without a passing
  check, Recodeing sends it back once with the changed files and the check's status.

## Receipts: `rl_grade`

`rl_grade` grades a take from its `execute_command` and `vm_exec` calls:

- `verified_pass`: a check command ran, and the latest one exited 0;
- `verified_fail`: the latest check failed, or its exit code is unknown;
- `unverified`: no check ran.

A check command is one whose text contains, ignoring case, `cargo test`, `cargo check`,
`cargo clippy`, `cargo build`, `pytest`, `python -m unittest`, `python3 -m unittest`, `npm test`,
`npm run test`, `npm run lint`, `npm run build`, `pnpm test`, `yarn test`, `bun test`, `vitest`,
`jest`, `go test`, `make test`, `node --check`, `tsc`, `ruff`, `eslint`, `mypy` or `pyright`. The
grade is worked out when it is needed (writing memory, exporting, listing takes), not stored.

## Saved sessions

Open **Saved sessions** in the dashboard's left rail (or type `/vault`) to export your takes:

- **Export .zip Now** exports the takes that changed since the last export, or every take with
  **New traces only** unticked. **Export All Traces** exports every take.
- **Auto-Save for Market** exports new takes every 1, 3 (the default) or 7 days. It is off until
  you turn it on, and turning it on exports at once.

Bundles go to `~/Documents/Recodeing-Traces/`, or to `<data>/trace-vault` when there is no
`~/Documents`, as `recode-traces-YYYYMMDD-HHMMSS-<6 hex>.zip` (UTC), written to a temporary file
and renamed. `vault_state.json` in that folder remembers which version of each take was exported;
a take that changed is exported again in full. When that file is damaged nothing is exported until
you repair it or have it [set aside](DASHBOARD.md#when-a-file-of-recodeings-is-damaged); without it
every take counts as new. The file also notes when an export begins. One that cannot be noted is not
made, and an automatic one that did not end well is tried again after an hour.

| File | What it holds |
| --- | --- |
| `trajectories.jsonl` | One `recode.trajectory.v1` object per take: its turns, reasoning, tool calls and results, token usage, a hashed `project_id` (`proj_` and 12 hex digits) and its receipt (`rl_grade`, changed files, commands). |
| `sft_messages.jsonl` | `{id, model, license, messages, metadata}` per take, in OpenAI chat form, without thinking. |
| `preference_pairs.jsonl` | A chosen and a rejected attempt at one prompt, from cascade escalation, best-of-N runs or human review; the first 2,000. |
| `manifest.json` | The format (`recode-trace-bundle@v1`), license tag, number of redactions, pass rate, models, and SHA-256 checksums of the other four files. |
| `DATASET_CARD.md` | Counts, the scrub settings and the file list. |

Every string is scrubbed: secrets are redacted, the take's project root becomes `/workspace`, your
home folder and other `/Users/<name>` or `/home/<name>` paths become `<HOME>`, email addresses
become `<EMAIL>`, and IPv4 addresses other than `127.0.0.1` and `0.0.0.0` become `<IP>`. Path and
personal-data scrubbing are switches, on by default.

## Limits

- **Older preference pairs can be wrong.** Up to version 1.29.0 a pair could hold, as the chosen one, an
  attempt that no test had checked. Later pairs from best-of-N and cascade runs hold only one that passed against one that failed.
- **Redaction finds patterns, not every secret.** A bare `PASSWORD=`, `TOKEN=` or `SECRET=`, a
  lowercase `password=`, Stripe `sk_live_`, GitLab `glpat-`, npm `npm_` and Hugging Face `hf_`
  tokens, a plain AWS secret key, Slack webhook URLs, `Authorization: Basic` and YAML `api_key:`
  all get through. Secret-named keys are caught only in tool arguments, not in tool output.
  `recode.db` itself is never redacted.
- **History cannot be deleted, and it is not tamper-evident.** There is no way to delete a take
  from Recodeing, so a conversation with a secret in it stays in `recode.db` until you delete the
  whole file. The triggers stop Recodeing, not you: anyone can edit the file with `sqlite3`. No
  hash chain or signature covers `recode.db`, memory or bundles; a bundle's checksums sit,
  unsigned, inside the bundle. The `tape.*` settings are read but do nothing yet.
- **Memory is lossy and not anonymised.** What a cut or a collapsed repeat removed cannot be found
  by `recall_search`, which skips files over 16 MiB and returns at most 50 results. A collapse
  compares the call, not the output, so an earlier read of a file that has since changed is
  collapsed too. Paths, user names, email addresses and IP addresses stay in memory files.
- **Memory can be missing without a word.** A turn that fails or is cancelled is not written, and a
  write error is dropped. `--no-save` writes no memory. Backfill stops at its first error. Nothing
  is ever removed from the memory folder.
- **Memory does not sync safely.** The indexes are locked on one machine only, so two machines
  writing to one synced folder can lose index entries. An index file that is damaged is started
  over: it then lists only the takes that ended since, until you click **Sync Memory Index**. The
  same project at a different path gets a different folder, and `recall_read` reads only this
  machine's `recode.db`. `recall_read` can read any take in the database, whatever the project.
- **A Chapter Card is not the conversation.** Files that commands changed are not on it, and what it
  leaves out the model has to look up. With `--no-save` there is nothing to look it up in. When your
  message fills the model's context by itself, no summary helps.
- **`rl_grade` does not prove a change was checked.** The match is on text, so `cat
  tsconfig.json` (it contains `tsc`) or `echo cargo test` counts as a check. Commands run without
  `pipefail`, so `cargo test | tail` and `cargo test || true` pass. It does not ask whether the
  check covered the change or ran after the last edit, it misses edits made by commands, MCP tools
  or a checkpoint restore, and `cargo build` counts. The dashboard's list grades only a take's last
  32 messages, so it can disagree with the bundle.
- **`--verify-before-done` asks once and never blocks.** The model can end the turn anyway, and it
  cannot see edits made by commands.
- **Auto-verify is quiet when it cannot run.** A check that takes over 8 seconds, a missing tool or
  an offline cache miss gives no result, so a cold `cargo check` on a large workspace usually says
  nothing. It is off under the VM booth.
- **Checkpoints live in memory.** They are lost when Recodeing exits, the ninth save drops the
  oldest without saying so, and a restore writes files one by one, so a failure can leave it half
  done.
- **Scrubbing is best effort.** It misses names, git remotes, host names, IPv6 addresses, phone
  numbers, `/root`, other users' Windows folders, and a working folder that is not the project
  root. Source files in tool output are exported as they are. Anyone who guesses a project's path
  can confirm its `project_id`, which is an unsalted hash. Preference pairs get no `/workspace`
  replacement.
- **A bundle carries no consent or licence check.** The license tag is free text (default
  `commercial-lab`). Nothing checks your model provider's terms, the licences of code in your
  takes, or anyone's consent.
- **Sizes are capped.** A bundle covers your 500 most recent takes and is built in memory, with no
  ZIP64, so it cannot pass 4 GiB. The dashboard lists 25 bundles.
- **Most of this is in the dashboard only.** `/vault`, `/recall`, backfill, auto-save and the main
  chat card are dashboard features, and auto-save runs only while the dashboard server does. On
  macOS, `~/Documents` may be synced to iCloud. The data folder is `~/.local/share/recode` on macOS
  too.

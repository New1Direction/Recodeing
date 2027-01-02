# Built-in tools

This is the contract for the tools the model can call: names, inputs, what comes back, and the
rules each one keeps. Most live in `recode-tools`; the opt-in worker and helper tools are in
`recode-agent`. Tool names are plain on purpose.

Rules every tool keeps:

- Input is checked against tool-specific constraints before anything happens. The advertised schema
  may not express every constraint; a bad input produces an error rather than a panic.
- File, command and external calls report what they will touch (`CallFacts`) before the gate rules
  on them. Questions and previously selected skill snapshots do not open new files or grant permissions.
- File tools take a path relative to the project, or an absolute path inside it. `..` steps are
  followed by text when the path ends inside the project, so `../<project folder>/a.rs` is `a.rs`;
  a `..` step back out of a symlink or a missing folder is refused. Paths that end outside the
  project, or reach it through a link, are refused, and the error says to give the path from the
  project root.
- The one exception is the connection's scratch folder, when it has one (`claude-agent` does; see
  [CLAUDE_AGENT.md](CLAUDE_AGENT.md)): a folder made for the session that the model was told it
  may use for throwaway files. `write_file` and `read_file` work inside it, with the folder as
  their root, so the same checks hold there (no symlinks, no `..` out, refused if a link takes
  the folder's place, the same size limits). A file there can be written again without being read
  first, since the session made everything in it. A refused path outside the project names the
  scratch folder. Limits: no other tool reaches it, helpers and swarm roles never do, and it is
  removed when the connection closes.
- An existing file is read with `read_file` before `write_file` or `patch` changes it. A refused
  call writes nothing and names every unread file in it, so one round of reads is enough. The
  exception is a patch that writes out its edits (no `review_id`) and whose replacements each
  match exactly once: the model wrote out the exact text it replaces, which it can only have from
  seeing the file, often through a shell command that records no read. That file's hash is taken
  when the call is prepared, and the patch is refused if the file changes before it is written.
  The same holds for a file the model read and something else changed since: the patch applies if
  its text still matches once, the other change is kept, and the result names the file. If the
  text no longer matches, the error shows the closest current lines.
  Limits: a `replace_all` replacement still needs a read of the file as it is now, since it can
  change text the model never saw; so do `write_file`, deletes, and any apply by `review_id`. If the
  file changed since that read, through anything but the model's own `write_file` or `patch`, the
  call is refused and writes nothing until the file is read again. A command the model ran, such as
  a formatter, counts as such a change. After a session is reopened the check goes by the file's
  times: a file changed since the session last read it or wrote it whole must be read again, and a
  `touch`, or an edit the session made with `patch`, counts as a change. An image has no such check
  while the session stays open: it only has to have been read. A patch
  preview (`dry_run: true`) writes nothing, so it needs no read, and it is not a read either. An
  apply by the `review_id` of a preview the same agent made needs no read for its replacements:
  they are the regions the preview matched, and the apply is refused if a file changed since. It
  unlocks nothing else. A delete by `review_id` still needs a read, and so does any later edit of
  the file without a `review_id`, even after the apply. Limits: the agent keeps the previews it
  made in memory for the session; a preview made by another agent, a helper or an earlier process
  does not count, and the file must be read. A file the session created or wrote whole counts as
  read.
- Results are text the model reads, plus a `Display` for the screen and small `data` for the tape.
- Text that came from outside (file contents, command output, web pages) is returned as is and is
  never interpreted as instructions. Tool descriptions say so where it applies.
- Every result is bounded. When something is cut, the result reports truncation and, where
  available, how to retrieve the rest.
- Cancelling requests a stop. Commands are terminated; file and snapshot operations may need to
  finish their current work, and a timed-out worker read may continue after its result is unknown.

## Read-only helper

### `delegate_investigation`

Available only to a normal conversation started with `--delegate-readonly` and a shared model
request limit. Input has `kind` (`code`, `tests`, or `review`) and a nonblank `task` of at most
4096 UTF-8 bytes. The helper has a separate context, the same provider and model, and read-only file
tools. It receives the task and filtered files, not the parent history or a Git diff automatically.
It cannot run shell commands, edit files, or start another helper. Its bounded report and
tool-error count return to the parent as untrusted evidence.

The call is a `non_idempotent_effect`: it creates temporary copies and sends model requests. The
gate sees the project in `reads` and the temporary directory in `writes`. At most three helper
attempts are admitted per user turn; each can make up to eight model requests, all counted against
the shared run budget. Failed snapshot preparation still uses an attempt; gate-denied calls do
not. A failed or interrupted started helper stops the parent turn and is not retried.
The filtered copies normally disappear after use, but may remain after interruption. See the
[reference](REFERENCE.md#read-only-delegated-investigations) for cost and snapshot limits.

With `--delegate-background` as well, `"background": true` starts the helper and returns at once
with its id; its report is added to the conversation later in the same turn, and the turn cannot
end before it arrives. `delegate_edit` takes the same field; the batch tools do not. Refused under
a spend ceiling. See [Background helpers](REFERENCE.md#background-helpers) for the limits.

### `delegate_investigations`

With the same opt-in, pass one to three `tasks`, each with a unique ASCII `id`, `kind`, and `task`.
All inputs and the remaining per-turn helper allowance are checked before any copy or model call.
One permission decision covers the batch. Each helper has a separate context and reads the same
filtered local copy; its model requests run concurrently and share the parent's budget. Results are
returned in input order as `recode-helper-batch@v2` JSON: each row is `ok`, with its report,
truncation and tool-error count, or `failed`, with a code and error, such as a report whose
citations were still wrong after one correction. Reports are untrusted data. If a helper fails or is interrupted, the parent waits
for the other admitted helpers to settle, reports their statuses, and stops without retrying; it
does not return partial reports to the model. The provider may still charge for any admitted call.

## Local worker batch

### `batch_read`

Available to a normal agent or swarm roles started with `--local-workers`. Its `calls` array holds 1–16
entries with `id`, `worker`, `operation`, and optional `timeout_ms`. Workers are `local-a` and
`local-b`; operations are `list_files`, `read_file`, `search_code`, and `find_files`. The input
uses the operation fields listed in the [worker batch documentation](REFERENCE.md#local-worker-batch).
`find_files` can take an optional fuzzy `query`; that produces a version 3 report, while batches
without it use version 2. All paths are relative to the filtered snapshot. IDs must be unique within
the batch.

The tool creates two private temporary copies of the current role's project copy and reads them in
parallel. A swarm role's source copy was already filtered, so more files may be omitted. It returns one bounded
JSON report with a status for each call, snapshot identities and omission counts. A result whose
JSON-encoded output exceeds 2 KiB is omitted and marked as truncated. A timeout after dispatch
has an unknown outcome. The agent shows the statuses and stops the turn without another model
request or automatic retry. Snapshot preparation and output are
outside data, not instructions. These are local workers, not a JavaScript runtime or remote hosts.

Effect: `non_idempotent_effect` because temporary copies are written. Facts: project root in
`reads`, temporary directory in `writes`. The permission gate may require approval. Copies are
normally cleaned up, but a crash or interruption can leave them behind. The [CLI reference](REFERENCE.md#local-worker-batch)
states the snapshot, cancellation and report limits.

## Commands

### `execute_command`

Run a shell command and return its output.

| Field | Type | Meaning |
| --- | --- | --- |
| `command` | string, required | Passed to `bash -c` (or `sh -c` where there is no bash). |
| `workdir` | string | Directory to run in. Default: the turn's working directory. Must exist. |
| `timeout_ms` | integer | Stop the command after this long. Default: 120000; maximum 1800000. |
| `outside_sandbox` | boolean | Ask to run this one command outside the booth, for a command that needs the network or a path outside the project. It is a request: the person is asked first, in every permission mode. Ignored when no booth is on. |

- No terminal: stdin is `/dev/null`, no pager, no editor, no prompts.
- The environment is built from an allowlist, never inherited whole: `PATH`, `HOME`, `USER`,
  `LOGNAME`, `SHELL`, `LANG`, `LC_*`, `TZ`, `TMPDIR`, `XDG_*` and proxy variables. Variables
  that look like secrets (`*_API_KEY`, `*_TOKEN`, `*_SECRET`, `*PASSWORD*`), loader injection
  (`DYLD_*`, `LD_PRELOAD`, `LD_AUDIT`) and Recodeing's own keys are omitted. Variables you name in
  [`booth.env_allow`](REFERENCE.md#more-variables-for-commands) come on top, and their values are taken out of the output. Always set: `RECODE_AGENT=recode`, `PAGER=cat`,
  `GIT_PAGER=cat`, `GIT_TERMINAL_PROMPT=0`, `GIT_EDITOR=true`, `EDITOR=true`, `NO_COLOR=1`,
  `TERM=dumb`.
- With a booth (`--booth auto` or `--booth required`), the command runs inside it. `required`
  refuses to run when the booth cannot be applied. `auto` runs unconfined in that case and the
  result says so in its first line.
- A command sent with `outside_sandbox: true` runs outside the booth only after the person
  approves that call. Its result then starts with a line saying so. Without an approval it does
  not run at all; a later command that does not ask runs inside the booth again. When a confined
  command's output shows a refused write, a failed network lookup or a server that could not start, the
  result ends with a line that names this input. See [leaving the sandbox](SAFETY.md#leaving-the-sandbox).
- When the person allowed [the network in this folder](SAFETY.md#the-network-of-a-folder), such a command runs in
  the booth with the network on first, and the result says so. Sent again as it was, it is put to the person.
- In the booth, commands that use Go or npm get [a cache of the project's own](REFERENCE.md#go-in-the-booth), and with
  the network off npm, pip, cargo and uv do not retry.
- Commands run in the foreground. Background jobs are not supported.
- If `timeout_ms` runs out while the command's output is waiting to be read, the runner reads it
  and waits up to 250 ms more, once, for the command to exit: on macOS a command on a terminal is
  not seen to exit until its output is read. A command still running after that is timed out, so
  a command that times out while printing is stopped up to 250 ms late.
- A command that times out, or is killed by a signal, is reported to the model as a failed
  command and the run goes on: its whole process group was stopped, so what happened is known.
  Whatever it changed before it stopped is not undone. Only an interrupted command, or one with
  neither an exit code nor a signal, has an unknown outcome; that ends the run, so it is never
  repeated on its own. Limits: a descendant that left the process group can outlive the timeout.
- Ctrl-C in a normal agent turn requests termination of the command's process group and waits for
  cleanup. Effects already made are not undone, and descendants that leave the group can survive.
- The process runner keeps the first 16 KiB and the last 48 KiB of each stream. The result shows both
  parts and says how many bytes are missing between them. The command is not run again.
- A credential that was cut in two no longer looks like one to the redaction rules, so nothing that
  could be part of one is shown. Beside a gap, unfinished lines are left out. Of a command that
  timed out, was killed or was interrupted, the last word of an unfinished last line is left out, and
  the whole line if it has a quote in it. What can be the rest of a private key is left out too.
  **Limits:** a line longer than what is kept is not shown at all, and VM output is still omitted
  whole when it was cut.

Result text:

```
exit code 0            (or: killed by signal 15 | timed out after 30000 ms and was stopped)
--- stdout ---
...
--- stderr ---
...
```

Effect: `non_idempotent_effect`. Facts: `command`, `command_cwd`.

## Files

### `read_file`

| Field | Type | Meaning |
| --- | --- | --- |
| `path` | string, required | A UTF-8 file inside the project. |
| `offset` | integer | First line to return, counting from 1. Default 1; maximum 8388609. |
| `limit` | integer | Maximum number of lines. Default and maximum 2000. |
| `line_byte_offset` | integer | Zero-based byte position in the redacted line. Requires an explicit `offset` and `limit=1`; maximum 268435456. |

- A text file comes back as `N: text` lines. A partial result reports the total line count and the
  next offset. Output is bounded to 96 KiB, about 25,000 tokens; lines longer than 2,000 bytes are shortened at a UTF-8
  boundary and include the next `line_byte_offset` for reading the rest of the same line.
- `line_byte_offset` must be on a UTF-8 character boundary. It applies to the redacted line, not
  necessarily to the original file. Continuation assumes the file did not change between calls.
- Files larger than 8 MiB, binary files, directories, symlinks and hard-linked files are refused.
  Relative paths are limited to 32 components, 4,096 bytes total and 255 bytes per component.
  Each read redacts the complete file before returning the requested page, so large files cost more
  time and memory.
- The file is opened relative to a project-directory handle without following links. Ancestor links
  when opening the root, mount changes, renames, concurrent writes and replacement of special files
  during opening remain possible. The read is not an OS sandbox or an atomic snapshot.
- Recognized credentials are redacted from the entire file before selecting or shortening lines.
  A file is refused when redacting a recognized multiline secret would change its line numbers.

Effect: `read_only`. Facts: `reads`.

### `write_file`

Create a file or replace its whole content. Fields: `path` (string, required), `content` (string,
required). Creates missing parent directories. Writes to a temporary file in the same directory,
then renames it into place, keeping the old file's mode. Returns the number of bytes written.
Effect: `idempotent_effect`. Facts: `writes`.

### `patch`

Edit, create or delete project files. One tool previews a change without writing, applies a
previewed change, or applies a change directly. Earlier versions of this page described it under
three names, `edit_file`, `patch_files` and `preview_patch`; no tool has those names.

| Field | Type | Meaning |
| --- | --- | --- |
| `dry_run` | boolean, required | `true` previews: nothing is written, and the result has a diff page and a `review_id`. `false` applies. |
| `edits` | array | The changes, as described below. Needed for a preview and for an apply without a `review_id`. |
| `review_id` | string | The 64 hexadecimal characters a preview returned. |
| `diff_offset` | integer | Preview only: the byte of the diff where the page starts. Default 0. A nonzero value needs `review_id`. |
| `diff_limit` | integer | Preview only: the page size in bytes, from 4 to 24576. Default 8192. |

Each entry of `edits`:

| Field | Type | Meaning |
| --- | --- | --- |
| `path` | string, required | The file. |
| `op` | string | `update` (the default), `create` or `delete`. An entry with `content` and none of the update fields is a create. |
| `content` | string | For `create`: the whole new file. |
| `old_text`, `new_text` | strings | For `update`: one replacement. `old_text` must not be empty and must differ from `new_text`. |
| `replace_all` | boolean | Replace every occurrence of `old_text`. Default false. |
| `replacements` | array | For `update`, in place of the pair: 1 to 32 objects, each with `old_text`, `new_text` and an optional `replace_all`. |

The three ways to call it:

- **Preview:** `dry_run: true` with `edits`. Nothing is written. The result gives a review ID, the
  byte range of the diff it shows, and that page of the redacted diff. To read the next page, send
  the same `edits` with the `review_id` and the `diff_offset` the result names; changed inputs or
  targets are refused. The gate checks a preview as `read_only`.
- **Apply a preview:** `dry_run: false` with the `review_id`. `edits` can be left out; if sent,
  they must be the ones previewed. The apply is refused when a target changed after the preview.
  A delete is applied only this way.
- **Apply directly:** `dry_run: false` with `edits` and no `review_id`. Accepted only when the gate
  mode is `workspace`, `free` or `bypass`; in `ask` mode the call is refused and the error asks
  for a preview. The rules at the top of this page say when a file must be read first.

How an update finds its text:

- `old_text` must match one place unless `replace_all` is set. Several matches, or matches that
  overlap, are refused. `replace_all` uses non-overlapping exact matches only, at most 10,000.
- When there is no exact match, three looser comparisons are tried in order: ignoring CRLF versus
  LF, ignoring trailing spaces, and allowing the same whitespace prefix on each nonblank line.
  These comparisons match whole lines, and a unique match is required. When the prefix was needed,
  it is added to each nonblank line of `new_text`. Looser matching never applies with
  `replace_all`.
- If no match is found, the error reports the closest lines and their current text when
  available, without applying an edit.
- Every replacement is matched against the file as it was before the call, so one cannot target
  text that another inserted, and their order does not change the result. Ranges that overlap in
  one file are refused, and so is a set of replacements that leaves the file unchanged.
- For a file with consistent LF or CRLF endings, replacement newlines use that style. A
  replacement containing newlines is refused in a mixed-ending file. When a file gets a single
  replacement that reaches its start or its end, a byte-order mark or a final newline that was
  there is kept.

What is checked before the first write:

- At most 8 files and 128 replacements in one call. Paths, replacement texts and new file contents
  together are at most 1 MiB. Each file is at most 8 MiB, before and after the change.
- Entries for the same file are joined when all of them are updates; two different operations on
  one file are refused. On Unix, two paths that are the same file are refused.
- Files are UTF-8 text, opened relative to the project directory without following links.
  Symlinks and hard-linked files are refused; relative paths are limited to 32 components, 4,096
  bytes total and 255 bytes per component. Files with setuid, setgid or sticky bits, visible
  extended attributes or ACLs are refused.
- `create` is refused when something already exists at the path. Missing parent folders are made.
- Text that looks like a credential is refused in a path, in `old_text`, in `new_text` and in
  `content`. An update that would change, remove or add such text in a file is refused; the text
  around it can be edited. A file that holds such text is not deleted.

What comes back:

- A preview's text starts with `No file contents were written.`, then the review ID, the byte
  range, whether there is a later page, and the page. Its data is `recode-patch-review@v4`.
- An apply's text is `Applied N edit(s) across M file(s) (+A/-R lines).` The unified diff goes to
  the screen, redacted before being capped at 24 KiB. Inspect the file when the diff is redacted
  or truncated.
- After an apply, short checks run on the changed files: a Python parse and two `ruff` rules,
  `node --check`, `tsc --noEmit`, `go vet` and `cargo check --offline`. Each runs only where its
  program is installed and, for the last three, where the project root has `tsconfig.json`,
  `go.mod` or `Cargo.toml`. Each is stopped after 8 seconds. The result then adds
  `Auto-verify: ok (...)` or a check's output, capped at 4 KiB, and may name up to six files that
  import the changed ones.

An updated or created file is written to a temporary file in its folder and renamed into place.
An update is refused if the owner, group or mode cannot be kept, and the file is rechecked just
before the rename, although another writer can race it.

Effect: `non_idempotent_effect`. Facts: `reads` for every target, and `writes` for every target of
an apply.

**Limits:** This is not a transaction. Every edit is checked before the first write. If a later
write fails, a target changes or the call is cancelled between files, the tool puts back the files
it had already changed. When it cannot, it reports an unknown outcome and the agent stops without
retrying; a crash can leave some files changed and no result. The checks can race concurrent
writers. It does not parse patch envelopes or unified patches, and it matches no more loosely
than the three comparisons above. A review ID is not authentication or proof of review. It works
for one apply, for five minutes, in the process that made the preview, which keeps at most 64. A
page may omit earlier or later diff content. The checks after an apply are commands the gate was
not asked about: the call reports files, not commands. They run through the same runner and booth
as `execute_command`. A check that is missing, times out or is not run is left out without a
note, so a result with no `Auto-verify` line says nothing about the code. A person can inspect a
preview without a model with `recode patch preview`; see the
[reference](REFERENCE.md#preview-an-edit-yourself) for its input, page and request limits.

### `list_files`

List the immediate entries of a project directory. The optional `path` defaults to the project
root. Names are sorted in the output and presented as JSON strings; decode the string before using
it as a path. Directories have a `/` marker after the quoted name, symlinks are marked `(symlink)`,
and entries whose type could not be inspected are marked `(type unavailable)`. Control characters
and bidirectional formatting characters are escaped in names. Ignore rules do not hide entries,
but the read policy can exclude protected paths. Effect: `read_only`.

**Limits:** At most 1,000 entries and 24 KiB of output are returned. If a limit is reached, a notice
marks the output as incomplete; the retained entries are selected in filesystem order before they
are sorted. The 1,000-entry limit applies before read-policy filtering, so a truncated result can
show fewer than 1,000 names. Non-UTF-8 and credential-like names are omitted with a notice; paths
excluded by the read policy are omitted without an individual count. The scanner does not recognize
every secret. A directory path is limited to 32 components, 4,096 bytes and 255 bytes per component
from the project root.
Directory handles are opened without following links beneath the root, and listing is limited to
1 MiB of native entry data. Listing is not atomic: entry names and types may change, the root can
have ancestor symlinks, and directory renames and mount changes are not prevented. Filesystem I/O
can block. These checks are not an OS sandbox.

## Search

### `search_code`

Search file contents with a regex. Uses the built-in engine; nothing needs to be installed.

| Field | Type | Meaning |
| --- | --- | --- |
| `pattern` | string, required | A regex (the subset documented in `recode_engine.h`), or plain text with `literal`. |
| `path` | string | Directory or file to search. Default: the project root. |
| `glob` | string or array of strings | Only files matching these globs. A leading `!` excludes. |
| `case_insensitive` | boolean | |
| `literal` | boolean | Treat `pattern` as plain text. |
| `word` | boolean | Match whole words only. |
| `max_results` | integer | Default 100, at most 500. |

Honors `.gitignore` and `.ignore`. Results are sorted by path, then line, with one-based byte
columns. Paths and matched lines are JSON strings; decode the path before using it in another tool.
Columns refer to the underlying line before JSON encoding:

```
"src/agent/loop.rs":41:8: "    fn dispatch(&mut self, call: ToolCall) {"
"tests/loop.rs":12:5: "    agent.dispatch(call);"
```

Recognized secrets are redacted from a complete file before matching or shortening its lines.
When a matching line changes during redaction, its column is marked unavailable. A file is skipped
with a notice if redaction changes its line count or cannot finish safely, so line numbers remain
accurate. The redaction policy does not recognize every secret.

**Limits:** Search checks at most 100,000 files, 32 directory levels from the selected search path
and 8 MiB per file, with a 20-second deadline checked between entries and lines. One file read,
redaction, match or directory sort can exceed the deadline. It searches only the first 16,384 bytes
of each line and returns at most the first 2,000 bytes of a matched line. Output is limited to
24 KiB; a notice marks the results incomplete if that limit is reached. File contents are opened
relative to a project-directory handle without following links. Encountered symlinks, hard-linked
files, special entries, binary, non-UTF-8, unreadable and overlarge files, and credential-like or
non-UTF-8 paths allowed by policy are skipped with a notice that results may be incomplete. File paths are limited to 32 components,
4,096 bytes in total and 255 bytes per component, counted from the project root even when searching
a nested directory.

The walk is not atomic. Ancestor links may be followed when opening the project root; mount changes,
renames, concurrent writes and replacement of special files during opening remain possible. This is
not an OS sandbox. Unsupported regex constructs return an error. Effect: `read_only`.

### `find_files`

Find files by name.

| Field | Type | Meaning |
| --- | --- | --- |
| `glob` | string, required | For example `**/*.rs`, relative to the selected directory. |
| `path` | string | Directory to search. Default: the project root. |
| `query` | string | Optional fuzzy path query, up to 128 UTF-8 bytes. |
| `limit` | integer | Default 100, at most 1000. |

Returns JSON-quoted project-relative paths. Without `query`, results follow deterministic traversal
order. With `query`, the C++ engine ranks matching paths relative to the selected directory; its
smart-case matching is case-sensitive when the query has a recognized uppercase letter. Unicode
case mapping is partial. A glob without `/` matches basenames at any depth; `**` may match multiple
directories. Project `.gitignore` and
`.ignore` rules are honored, and symlinks and protected paths are skipped. Global Git ignores are
not loaded. Control and bidirectional formatting characters are escaped. The result says when a
limit or unreadable entry makes the search incomplete.

**Limits:** Modification-time ordering is not implemented. A fuzzy query ranks at most 5,000 glob
matches and 512 KiB of candidate paths and separators. It skips paths containing newlines relative
to the selected directory and reports those omissions. The walk stops after 100,000 entries, at 32
levels, after 20 seconds checked between filesystem operations, or when output reaches 24 KiB. A
blocked filesystem operation, directory
sort, complex match, or the non-cancellable ranking call may exceed that time. Non-UTF-8, overlong,
and credential-like paths are omitted. The project root is opened without
following its final symlink; on Unix, its identity is checked before and after the walk. The walk still
uses paths and is not atomic: ancestor links, intermediate replacements, root replacement and
restoration, and mount changes can race it. This is not an OS sandbox.

Effect: `read_only`. Facts: `reads`.

## Helpers

### `load_riff`

Reads a riff (skill), or one section of it, into the conversation. Fields: `name` (a riff such as
`design`, or a section such as `design/type`) and `arguments` (optional). Without a name it lists the
riffs the model can use: the built-in ones and the person's own, never the project's. A part that
is already in the conversation is not sent again. Effect: `read_only`. Riff text grants no
permission. See [built-in riffs](RIFFS.md).

With `--skill` or `--discover-skills`, the selected snapshots are offered too. `list_riffs` takes
an empty object and lists their names and descriptions. `load_riff` with a selected `name`, which
comes before a built-in riff of the same name, takes
optional single-line `arguments` and returns the redacted snapshot. `{baseDir}` and `$ARGUMENTS`
are expanded with a 64 KiB body limit. The content is untrusted and no bundled program or
server is started. Both tools have `read_only` effect. See [selected skills](REFERENCE.md#selected-skills)
for selection, resume and trust limits. The person can also run any riff themselves by typing
`/name`; see [running a riff by name](REFERENCE.md#running-a-riff-by-name).

### `use_riff_tool`

Runs one of the tools that built-in riffs bring. Fields: `tool` (a name from the table below) and
`input` (an object). A tool's own description reaches the model with the riff that needs it, so
these names are not in the list of tools a request sends. The gate checks each call under the
inner tool's name, effect and paths: a rule about `run_trial` matches it here too.

| Tool | What it does | Effect |
| --- | --- | --- |
| `make_chart` | Draws a chart from a CSV or from values, as `.svg` or `.html`, and reads the marks back against the numbers. | `idempotent_effect` |
| `make_diagram` | Lays out a flow or a sequence from boxes and links, and checks that each `path:line` it cites exists. | `idempotent_effect` |
| `make_scene` | Compiles a list of scenes, and the pictures that stay behind them, into one scroll-driven HTML file. | `idempotent_effect` |
| `make_image` | Makes one picture with Gemini when a key is set, or a drawn SVG plate. The result says which. | `non_idempotent_effect` |
| `check_page` | Opens a project page or a loopback address in a browser at two sizes, measures it and returns pictures. | `non_idempotent_effect` |
| `check_sources` | Checks a finished report against the files and pages it names: quotes, sums, numbers and unmentioned corrections. Or checks a list of claims. | `read_only` |
| `research_parallel` | Sends up to five questions to helpers that read at the same time, and checks their quotes. | `read_only` |
| `read_corrections` | Gives the mistakes the person reported and the lessons that name them. Only after the person typed `/investigate-mistakes`. | `read_only` |
| `run_trial` | Starts, tries, reports or finishes a study. Its commands run as `execute_command`. | `non_idempotent_effect` |
| `search_web` | Searches the web through the service in `web.search`. Only with `riffs.web`. | `idempotent_effect` |
| `fetch_page` | Reads a public web page as text. Only with `riffs.web`. | `idempotent_effect` |

Files are written as [`write_file`](#write_file) writes them. **Limits:** in `ask` mode a call
longer than 16 KiB is refused, as with every tool. See [built-in riffs](RIFFS.md#limits) for the
limits of each.

### `ask_choice`

Ask the person to choose. Fields: `question` (string, required), `options` (array of 2 to 5
strings, required), `allow_other` (boolean). Returns the choice. If the person dismisses the
question, the turn ends without a choice made for them, and their next message is the answer. If
an answer cannot arrive (the turn is cut, or input closes), the turn stops. In a one-shot run with
nobody to ask, the agent is told to decide, say what it chose, and continue. Effect: `read_only`.

## Pressings

Pages the agent publishes for you. A pressing lives on this Mac, keeps every version, and opens
in the Pressings gallery. These are the same seven tools `recode press mcp` gives other agents,
following [recode-pressing@v1](../spec/recode-pressing-v1.md); [PRESSINGS.md](PRESSINGS.md)
covers the gallery.

| Tool | Does |
| --- | --- |
| `publish_pressing` | Publishes a new page, or a new version of one, from HTML or from files. |
| `edit_pressing` | Replaces text that occurs exactly once in one file, as a new version. |
| `read_pressing` | Reads a text file of a version, by line. |
| `list_pressings` | Lists pressings, newest change first. |
| `get_pressing` | Shows one pressing with every version. |
| `delete_pressing` | Asks you to delete a pressing; you confirm or keep it in the gallery. |
| `pressing_guide` | The rules a page follows: what it may load and how it is sandboxed. |

Each version the agent makes names the model as its author, such as `Recodeing (claude-opus-5-6)`.
The gate checks every call; the files a publish reads count as reads, so `gate.deny_secret_reads`
stops a publish that would read a secret file. Before a call that can return a link, Recodeing
starts the Pressings server if it isn't running, so the link opens; if the server cannot start,
the result says so. `--mock` runs and `RECODE_PRESS_AUTOSTART=0` start nothing.

Limits: the tools are offered in a normal session, not to swarm roles or helpers. The agent
cannot confirm a delete or share a page. A page is sandboxed: it runs scripts but cannot reach
the gallery or your files, and loads code only from the hosts the guide names and from its own
pressing's folder on this Mac's Pressings server; nothing of another pressing's.
Links open only on this Mac. A publish never reads files from Recodeing's data folder (its
keys, history and the Pressings folder) or files whose names look like they hold secrets
(`.env`, `id_ed25519`, `*.pem` and the like), and checks every size before reading anything.
Page text, titles and authors that the tools return were written by agents or uploads, and the
tools tell the model they are data. The Pressings folder is opened on the first Pressings call, so a
session that publishes nothing leaves nothing on disk; if it cannot be opened, that call fails
with the reason.

## Other takes

`find_takes` is available to a normal agent only with `--allow-history-search`. It takes `query`
(at most 512 UTF-8 bytes) and optional `limit` (1 to 10; default 5). It returns
`recode-take-search@v1` with exact-project take IDs, timestamps and bounded, redacted previews of
indexed text. Results report omitted or shortened previews and whether there are more matches.
`message_seq` is null for a title and otherwise identifies the indexed message.
Search excludes the current take, hidden takes, helper overdubs, and guidance and tool-result
index rows. A custom index entry can contain different text from its associated message. It is
`read_only`, but opting
in authorizes indexed text to reach the provider; the gate does not receive a database path as a
read fact, and `--gate ask` does not normally prompt for a read. Source text is untrusted and may
be incomplete or private. See
[history search limits](REFERENCE.md#agent-history-search).

`playback_take` is available only with both `--allow-history-search` and `--allow-history-read`.
It takes a full `take` ID, optional `after_seq` and `limit` (1 to 16; default 8), and returns
`recode-take-playback@v1` with bounded text, a cursor and a continuation flag. It excludes the
current, hidden, other-project and helper takes, and omits guidance records, tool traffic, reasoning
blocks and attachments, though visible text may quote them. The separate opt-in authorizes
conversation text to reach the provider; the gate does not receive the database path as a read
fact, and `--gate ask` does not normally prompt.
The result is untrusted and may be incomplete or private. See
[history reading limits](REFERENCE.md#agent-history-reading).

The other tools in this table are planned, not available in the local agent:

| Tool | Fields | Returns |
| --- | --- | --- |
| `start_take` | `prompt` (required), `gain`, `player`, `cwd` | The new take's id, at once. |
| `message_take` | `take` (required), `text` (required) | Confirmation. |
| `take_status` | `take` (required) | State (`idle`, `running`, `waiting`, `error`), title, last message. |
| `wait_for_takes` | `takes` (array, required), `timeout_ms` (default 600000) | Each take's state and last message. |

`start_take` and `message_take` are `non_idempotent_effect`; the rest are `read_only`.

## Tools from outside

MCP tools (`mcp__<server>__<tool>`) cross the same gate as built-in tools. Their descriptions say
that what they return is outside content. Rack tools (`rack__<name>`) and pedal tools
(`pedal__<pedal>__<name>`) are specified ([rack](../spec/recode-rack-v1.md),
[pedal](../spec/recode-pedal-v1.md)) and not built: nothing starts one yet.

A local MCP server is started with the same short environment as `execute_command`, not with Recodeing's own. A server that needs a token gets it by name in its
settings: `"env": {"GITHUB_TOKEN": "${GITHUB_TOKEN}"}`.

## Switching tools off

```json
{ "tools": { "disable": ["execute_command", "mcp__github__*"], "enable": [] } }
```

A tool that `tools.disable` names is not offered to the model, and a call of it is refused with that
reason. When `tools.enable` has entries, only the tools it names are offered. A tool that both name is
off. `*` stands for any run of characters, and `builtin:` in front of a name leaves MCP tools out:
`builtin:*` is every tool that comes with Recodeing. The names `web_search` and `web_fetch` also switch
the search and the page reading that the model's provider runs.

The choice holds in the terminal, for `-x`, in an editor and for `--worktree-task`, and helpers and
swarm roles keep it. A name that no built-in tool has is reported when a session starts. A project's
settings file can switch more tools off; its `tools.enable` counts only once you trust the project.

For one run, `recode --without-tools execute_command,delegate_*` takes these tools away as well. It gives none back that
your settings switch off, and a name that no tool has stops the run before it starts.

`use_riff_tool`, `use_mcp_tool` and `find_mcp_tools` only reach other tools. They are offered while one
of those tools is, and each of those is switched by its own name. Naming `use_mcp_tool` or
`use_riff_tool` in `tools.enable` keeps everything behind it. Naming one in `tools.disable` closes that
way only: an MCP tool that the request lists by its own name stays. `mcp__github` alone is no tool's
name: `mcp__github__*` is the whole server, and a session that starts says so.

**Limits:** Each tool is switched by its own name, so others that can do the same stay: with
`execute_command` off `verify_ui` still starts a browser, and with `read_file` off `batch_read` still
reads files. A helper that is another program brings its own tools. Checks, hooks and commands that you
start yourself are not tools. To keep commands from running at all, use the [gate](SAFETY.md).

## Built in, not described here yet

The source declares these tools too, and this page has no section for them yet. Each row quotes
the first sentence of the description the model is given, as the source has it. Some are offered
only with a setting or a flag, and this page does not yet say which. `find_takes`, `playback_take`
and `list_riffs` have no heading of their own either, but they are described: the first two under
[Other takes](#other-takes), the third under [`load_riff`](#load_riff).

| Tool | What the model is told |
| --- | --- |
| `checklist_read` | Read the active Visual QA / Testing Checklist (title, counts, items, and evidence notes) so you can see remaining checks and verify what passed or failed. |
| `checklist_update` | Update an item in the active Visual QA / Testing Checklist (`pending`, `running`, `pass`, `fail`, `skip`) with an optional single-line evidence note saved to disk and reflected live in the TUI. |
| `checkpoint` | Save, list, or restore lightweight in-memory project file checkpoints before risky edits (`action`: "save", "list", or "restore"). |
| `code_graph` | Build a deterministic local dependency & architecture knowledge graph across Rust, TypeScript/JavaScript, Python, and Go project files with explained import/mod edges and hub rankings (no vector store). |
| `code_impact` | Analyze the blast radius of a symbol or file before refactoring: finds definitions, callers/references, transitive dependent files, and exact targeted test commands across Rust, TypeScript/JavaScript, Python, and Go. |
| `delegate_edit` | Ask one editable helper to propose a change in a filtered temporary project copy. |
| `delegate_edits` | Ask two or three independent editable helpers to work concurrently on separate copies of the same filtered starting snapshot. |
| `delete_file` | Delete an existing regular file inside the project without following symlinks or removing hard-linked, directory, or protected targets. |
| `find_mcp_tools` | Search the MCP tools that are not listed here, by keyword in name or description. Returns their descriptions and inputs; call one with `use_mcp_tool`. |
| `librarian_subagent` | Shallow-clone or reuse an external repository (e.g. `owner/repo` or `https://github.com/owner/repo`) in an isolated read-only cache and run a bounded subagent to inspect upstream source code, types, and patterns. |
| `list_symbols` | Extract a compact symbol outline (fn, struct, enum, trait, impl, type, const, mod, class, interface, method) across Rust, TypeScript/JavaScript, Python, and Go project files without following symlinks. |
| `move_file` | Move or rename a regular project file inside the project, creating missing destination parent directories safely and refusing symlinks, hard-linked files, directories, and protected targets. |
| `notes` | Read, write, or append working session notes that survive context compaction (`action`: read, write, append). |
| `read_lessons` | Read verified project lessons recorded for this workspace. |
| `recall_read` | Read exact verbatim turns (secret-redacted) from a saved conversation in `recode.db` by `take` ID and message sequence range (`start_seq`..=`end_seq`). |
| `recall_search` | Fast regex/substring search over never-deleted local conversation transcripts (Bitter-Lesson memory). |
| `record_lesson` | Persist a concise, verified project or toolchain lesson (e.g. required build flags, test commands, or invariant rules) so future turns and context compactions never repeat the mistake. |
| `search_subagent` | Run a bounded read-only subagent directly on the project (no repo copy) to answer a broad code search question and return only concise conclusions with file paths and line numbers. |
| `swarm` | Coordinate a live multi-agent Swarm visible in the Swarms panel: set `title`, update task `groups`/`task_title` (`tasks`), `add` specialized workers (`inherit`, `share` git worktree, or `branch`) or sharded batches (`tasks`/`n`), `post` `@mention` updates on the shared board, inspect `status`, list/switch `models`/`model`, attach visual `capture` screenshots, `wait` reactively for worker progress, or `kill` finished workers. For a picture or diagram made together, open one live `canvas` (`width`, `height`, `background`) before adding workers; members `draw` on it at the same time (`marks`, `erase`) and `look` at it (`region`). |
| `use_mcp_tool` | Call an MCP tool that `find_mcp_tools` returned, with the input described there. |
| `verify_ui` | Render and interactively verify a local web UI (project-relative `.html` path or `http://127.0.0.1:PORT` loopback URL) at desktop (`1280x800`), mobile (`390x844`), or `both` viewports. |
| `vm_exec` | Run a shell command inside a clean, isolated Linux sandbox with a safe copy of the project at /work. |

**Limits:** a row is the model's description, not a contract: it gives no inputs, no result and no
limits. The sentences were copied by hand, and the test that checks this page compares names only,
so a sentence here can fall behind the source.

## Not built yet

No source registers a tool by any of these names. A model that calls one gets the error
``unknown tool `<name>` ``.

| Tool | Feature |
| --- | --- |
| `dig_repos` | Digger: reading other repositories. `librarian_subagent`, in the table above, does this today. |
| `set_loop` and friends | The sequencer. |
| `find_tools` | Deferred tools for large MCP catalogs. `find_mcp_tools`, in the table above, does this today. |
| `command_status` | Background commands: waiting for one and reading its new output. |
| `stop_command` | Background commands: stopping one and everything it started. |
| `inspect_media` | Scope: looking at an image or a PDF. |
| `second_ear` | Asking a second model for a plan, a review or a second opinion. |
| `overdub` | Starting a helper agent with its own context. `delegate_investigation`, `delegate_investigations`, `delegate_edit` and `delegate_edits` start helpers today. |
| `needle` | Finding code by what it does and not by its exact text. `search_subagent`, in the table above, answers a broad code search question today. |

What exists today where these would be:

- **Commands.** `execute_command` runs in the foreground and ends when the command exits or its
  timeout runs out. There is no background command to wait for or to stop.
- **Web search.** When `web.search` is written in settings as `provider`, each request asks the
  model provider to switch on its own web search tool. The provider runs the search, not
  Recodeing, and the default alone does not ask. Requests to Anthropic and to OpenAI's Responses
  API carry the tool; the Gemini and chat-completions adapters refuse such a request, and the
  `claude-agent` and `gemini-agent` connections do not read the setting. The search services
  `web.search` can name (`brave`, `tavily`, `exa`, `searxng`), and `web.search_key_env`,
  `web.search_url`, `web.allow_private_addresses` and `web.fetch_max_bytes`, are used by the riff
  tools `search_web` and `fetch_page`, which are off until `riffs.web` is on.
- **Second-model review.** With `--pair`, or with `--second-ear` and a second model set, a second
  model reviews the diff of a turn that changed files, once, before the turn is done. A review
  that asks for changes goes back to the lead model. The agent runs this step itself; it is not
  a tool the model calls. In the dashboard it is on whenever the model for helpers is not the main
  one. Start the dashboard with `RECODE_SECOND_EAR=0` to turn it off. The second model is sent what
  you asked for and up to 16 KiB of the changes, and, when files of a web page changed, up to two
  recent screenshots from the project. It is one more request, which counts towards a spending limit.

**Limits:** this list is kept by hand. `tests/tools-doc.test.cjs` compares names only: every
`### ` section must be a tool that `recode-tools` or `recode-agent` declares, and every tool they
declare must be named on this page. It does not read what a section says, so a section above can
still describe its tool wrongly. It does not read the Pressings tools, which another crate
declares.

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
  their root, so the same checks hold there (no symlinks, no `..` out, the same size limits). A
  file there can be written again without being read first, since the session made everything in
  it. A refused path outside the project names the scratch folder. Limits: no other tool reaches
  it, helpers and swarm roles never do, and it is removed when the connection closes.
- An existing file is read with `read_file` before `write_file` or `patch` changes it. A refused
  call writes nothing and names every unread file in it, so one round of reads is enough. The
  exception is a patch that writes out its edits (no `review_id`) and whose replacements each
  match exactly once: the model wrote out the exact text it replaces, which it can only have from
  seeing the file, often through a shell command that records no read. That file's hash is taken
  when the call is prepared, and the patch is refused if the file changes before it is written.
  Limits: a `replace_all` replacement still needs a read, since it can change text the model never
  saw; so do `write_file`, deletes, and any apply by `review_id`. A patch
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
  (`DYLD_*`, `LD_PRELOAD`) and Recodeing's own keys are omitted. Always set: `RECODE_AGENT=recode`, `PAGER=cat`,
  `GIT_PAGER=cat`, `GIT_TERMINAL_PROMPT=0`, `GIT_EDITOR=true`, `EDITOR=true`, `NO_COLOR=1`,
  `TERM=dumb`.
- With a booth (`--booth auto` or `--booth required`), the command runs inside it. `required`
  refuses to run when the booth cannot be applied. `auto` runs unconfined in that case and the
  result says so in its first line.
- A command sent with `outside_sandbox: true` runs outside the booth only after the person
  approves that call. Its result then starts with a line saying so. Without an approval it does
  not run at all; a later command that does not ask runs inside the booth again. When a confined
  command's output shows a refused write or a failed network lookup, the result ends with a line
  that names this input. See [leaving the sandbox](SAFETY.md#leaving-the-sandbox).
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
- The process runner retains up to 64 KiB per stream. If either stream was cut, or the process was
  interrupted, both streams are omitted from the result: a partial credential may no longer match
  redaction rules. The result reports the omission and any known exit status; it is not rerun.
  VM output is similarly omitted when its captured stream was cut.

Result text:

```
exit code 0            (or: killed by signal 15 | timed out after 30000 ms and was stopped)
--- stdout ---
...
--- stderr ---
...
```

Effect: `non_idempotent_effect`. Facts: `command`, `command_cwd`.

### `command_status`

Wait for a background command and return its new output.

| Field | Type | Meaning |
| --- | --- | --- |
| `pid` | integer, required | From `execute_command`. |
| `timeout_ms` | integer | How long to wait. Default 10000, at most 270000. |
| `pattern` | string | Return as soon as a new output line matches this regex. |

Returns output produced since the last read, whether the command is still running, for how long,
and how long it has been silent. Returns early when the command exits, when `pattern` matches,
or when the person sends a message. Effect: `read_only`.

### `stop_command`

Stop a background command and everything it started: TERM to the process group, KILL two seconds
later. Returns unread output and the final status. Field: `pid` (integer, required).
Effect: `idempotent_effect`.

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

### `edit_file`

Replace one piece of text in a file.

| Field | Type | Meaning |
| --- | --- | --- |
| `path` | string, required | Must exist. |
| `old_text` | string, required | The text to replace. Must not be empty and must differ from `new_text`. |
| `new_text` | string, required | The replacement. |
| `replace_all` | boolean | Replace every occurrence. Default false. |

- `old_text` must occur exactly once unless `replace_all` is set. Multiple or overlapping matches
  are refused. `replace_all` uses non-overlapping exact matches only.
- When there is no exact match, three looser comparisons are tried in order: ignoring CRLF versus
  LF, ignoring trailing spaces, and allowing the same whitespace prefix on each nonblank line.
  These comparisons match whole lines; a unique match is required, and the result says which
  comparison was used. Looser matching never applies with `replace_all`.
- If no match is found, the error reports nearby line numbers when available, without applying an edit.
- The byte-order mark and final-newline state are kept. For a file with consistent LF or CRLF
  endings, replacement newlines use that style. A replacement containing newlines is refused in a
  mixed-ending file. The file is rechecked before replacement, although another writer can race it.
- Initial and recheck reads open the file relative to the project directory without following links.
  Symlinks and hard-linked files are refused; relative paths are limited to 32 components, 4,096
  bytes total and 255 bytes per component. The subsequent write is a separate operation and can race
  concurrent filesystem changes.
- Original and edited files may be up to 8 MiB. Files over 256 KiB are limited to 100,000 lines
  before and after the edit and at most 10,000 exact matches; narrow `old_text` if needed. The
  individual `old_text` and `new_text` inputs remain limited to 256 KiB each. Large edits and their
  diffs use more time and memory.
- Returns a unified diff, redacted before being capped at 16 KiB. Inspect the file when the diff
  is redacted or truncated. The replacement uses a temporary file and rename; it is not an atomic
  transaction with other files or concurrent writers.

Effect: `non_idempotent_effect`. Facts: `writes`.

### `patch_files`

Apply up to 32 exact replacements in up to eight existing UTF-8 project files. Input is an `edits`
array: each entry has one relative `path` and either an `old_text`/`new_text` pair or a
`replacements` array of those pairs. Each old text must match exactly once in the original file;
replacement ranges in the same file must not overlap. The tool checks all targets before writing
and returns a bounded, redacted diff. An optional `review_id` binds the call to a prior preview.
Effect: `non_idempotent_effect`. Facts: `reads` and `writes` for every target.

**Limits:** This is not a transaction. A crash, cancellation or failed write can leave some files
changed. When it detects a potentially partial write, the tool reports an unknown outcome and the
agent stops without retrying; a crash can leave no result. It does not
parse patch envelopes or unified patches, create or delete files, or perform fuzzy matches. The
diff can be truncated, and checks can race concurrent writers. See the [reference](REFERENCE.md)
for file, credential, metadata, permission and review limits.

### `preview_patch`

Accept the same `edits` input and return a redacted diff page and a content-bound
`recode-patch-review@v3` review ID without writing file contents. To continue, supply the returned
`next_diff_offset` as `diff_offset` with the same `review_id`; changed inputs or targets are
refused. `patch_files` can optionally check that ID before applying. Effect: `read_only`. Facts:
`reads` for every target.

**Limits:** The ID is not authentication or proof of review. A page may omit earlier or later
diff content, and the preview does not protect against later concurrent changes. Previous v1 and
v2 IDs need a new preview. A person can inspect the same pages without a model with
`recode patch preview`; see the [reference](REFERENCE.md) for its input, page and request limits.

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

## Web

### `fetch_page`

Fetch a URL and return it as Markdown.

| Field | Type | Meaning |
| --- | --- | --- |
| `url` | string, required | `http` or `https`. |
| `start` | integer | Character offset to continue from. Default 0. |
| `max_chars` | integer | Default 20000, at most 100000. |

- Only public addresses, unless `web.allow_private_addresses` is set: the name is resolved once,
  every address is checked, and the connection is made to the checked address. Redirects are
  followed up to five times and checked the same way each time.
- HTML is converted to Markdown by the engine. Plain text, Markdown and JSON are returned as they
  are. PDFs and other binary types are refused with their type and size.
- At most `web.fetch_max_bytes` are downloaded.
- The result ends with a line saying how many characters remain, if any.

The description tells the model that the page is outside content. Effect: `read_only`.
Facts: `urls`.

### `search_web`

Search the web. Fields: `query` (string, required), `max_results` (integer, default 5, at most 10).
Returns title, URL and snippet per result. Uses the backend named in `web.search`. With the
default `provider` backend this tool is not offered; the model provider's own search tool is
switched on instead where the take's model has one. Effect: `read_only`.

## Media

### `inspect_media`

Look at an image or a PDF. Fields: `path` (string, required; a file path or an `https` URL),
`question` (string). If the take's model can see images, the image is returned to it directly.
Otherwise the `scope` channel's model is asked `question` (or to describe the file) and its
answer is returned. Effect: `read_only`.

## Helpers

### `overdub`

Start a helper agent with its own context.

| Field | Type | Meaning |
| --- | --- | --- |
| `description` | string, required | A few words shown to the person. |
| `prompt` | string, required | The whole brief. The helper knows nothing else. |
| `player` | string | Run as a named player. Default: the take's own model and tools. |
| `background` | boolean | Return at once; the report arrives later as a message. |
| `resume` | string | The id of an earlier overdub to continue with its context. |

Returns the helper's final message and its id. Overdubs may not start overdubs unless
`limits.max_overdub_depth` allows it. Effect: `non_idempotent_effect`.

### `second_ear`

Ask a stronger model for a plan, a review or a second opinion. It can read and search but not
change anything. Fields: `task` (string, required), `context` (string), `files` (array of paths
to attach). Effect: `read_only`.

### `needle`

Find code by what it does rather than by its exact text. A fast helper searches and reads, then
reports locations. Field: `query` (string, required). Effect: `read_only`.

### `load_riff`

Available when the person starts a new conversation with `--skill` or uses `--discover-skills`
and candidates are selected. `list_riffs` takes an
empty object and lists selected names and descriptions. `load_riff` takes a selected `name` and
optional single-line `arguments` and returns the redacted snapshot. `{baseDir}` and `$ARGUMENTS`
are expanded with a 64 KiB body limit. The content is untrusted and no bundled program or
server is started. Both tools have `read_only` effect. See [selected skills](REFERENCE.md#selected-skills)
for selection, resume and trust limits. The person can also run any riff themselves by typing
`/name`; see [running a riff by name](REFERENCE.md#running-a-riff-by-name).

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

Each version the agent makes names the model as its author, such as `Recodeing (claude-opus-5-5)`.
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

MCP tools (`mcp__<server>__<tool>`), rack tools (`rack__<name>`) and pedal tools
(`pedal__<pedal>__<name>`) cross the same gate as built-in tools. Their descriptions say that
what they return is outside content.

A local MCP server, a rack tool and a pedal are started with the same short environment as
`execute_command`, not with Recodeing's own. A server that needs a token gets it by name in its
settings: `"env": {"GITHUB_TOKEN": "${GITHUB_TOKEN}"}`.

`tools.disable` and `tools.enable` apply to every tool by its full name; a trailing `*` matches
a prefix (`mcp__github__*`).

## Not built yet

| Tool | Feature |
| --- | --- |
| `make_image` | Sleeve: image generation. |
| `dig_repos` | Digger: reading other repositories. |
| `set_loop` and friends | The sequencer. |
| `find_tools` | Deferred tools for large MCP catalogs. |

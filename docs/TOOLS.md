# Built-in tools

This is the contract for the tools the model can call: names, inputs, what comes back, and the
rules each one keeps. `recode-tools` implements it. Tool names are plain on purpose.

Rules every tool keeps:

- Input is validated against the schema before anything happens. A bad input is an error result
  that says which field is wrong, not a panic.
- A tool reports what it will touch (`CallFacts`) before it runs, so the gate can rule on it.
- Paths may be absolute or relative to the turn's working directory. `~` is expanded.
- Results are text the model reads, plus a `Display` for the screen and small `data` for the tape.
- Text that came from outside (file contents, command output, web pages) is returned as is and is
  never interpreted as instructions. Tool descriptions say so where it applies.
- Every result is bounded. When something was cut, the result says how much and how to get the rest.
- Cancelling the turn stops the tool promptly.

## Commands

### `execute_command`

Run a shell command and return its output.

| Field | Type | Meaning |
| --- | --- | --- |
| `command` | string, required | Passed to `bash -c` (or `sh -c` where there is no bash). |
| `workdir` | string | Directory to run in. Default: the turn's working directory. Must exist. |
| `timeout_ms` | integer | Stop the command after this long. Default: no limit. |

- No terminal: stdin is `/dev/null`, no pager, no editor, no prompts.
- The environment is built from an allowlist, never inherited whole: `PATH`, `HOME`, `USER`,
  `LOGNAME`, `SHELL`, `LANG`, `LC_*`, `TZ`, `TMPDIR`, `XDG_*`, proxy variables, plus names in
  `booth.env_allow`. Variables that look like secrets (`*_API_KEY`, `*_TOKEN`, `*_SECRET`,
  `*PASSWORD*`), loader injection (`DYLD_*`, `LD_PRELOAD`) and Recodeing's own keys are never
  passed unless named in `booth.env_allow`. Always set: `RECODE_AGENT=recode`, `PAGER=cat`,
  `GIT_PAGER=cat`, `GIT_TERMINAL_PROMPT=0`, `GIT_EDITOR=true`, `EDITOR=true`, `NO_COLOR=1`,
  `TERM=dumb`.
- With a booth (`booth.mode` `auto` or `required`), the command runs inside it. `required`
  refuses to run when the booth cannot be applied. `auto` runs unconfined in that case and the
  result says so in its first line.
- A command still running after `tools.command_yield_ms` (default two minutes) keeps running in
  the background. The result says `still running, pid N` and carries the output so far.
- Output keeps the first 16 KiB and the last 48 KiB of each stream. The cut is marked.

Result text:

```
exit code 0            (or: killed by signal 15 | timed out after 30000 ms | still running, pid 4242)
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
| `path` | string, required | A file or a directory. |
| `offset` | integer | First line to return, counting from 1. Default 1. |
| `limit` | integer | Number of lines. Default 2000. |

- A text file comes back as `N: text` lines. Lines longer than 2000 characters are cut. The last
  line says how many lines the file has when not all were returned.
- A directory comes back as a listing, directories marked with a trailing `/`.
- PNG, JPEG, GIF and WebP images come back as an image the model can see (to a model without
  vision: a note saying so). Other binary files are refused with their size and type.
- At most `tools.read_max_bytes` are returned per call.

Effect: `read_only`. Facts: `reads`.

### `write_file`

Create a file or replace its whole content. Fields: `path` (string, required), `content` (string,
required). Creates missing parent directories. Writes to a temporary file in the same directory,
then renames it into place, keeping the old file's mode. Returns the number of lines written and a
unified diff against the old content. Effect: `idempotent_effect`. Facts: `writes`.

### `edit_file`

Replace one piece of text in a file.

| Field | Type | Meaning |
| --- | --- | --- |
| `path` | string, required | Must exist. |
| `old_text` | string, required | The text to replace. Must not be empty and must differ from `new_text`. |
| `new_text` | string, required | The replacement. |
| `replace_all` | boolean | Replace every occurrence. Default false. |

- `old_text` must occur exactly once unless `replace_all` is set. More than one occurrence is an
  error that lists the line numbers.
- When there is no exact match, three looser comparisons are tried in order: ignoring CRLF versus
  LF, ignoring trailing spaces, ignoring a uniform change of indentation. If exactly one place
  matches, the edit is applied there with the replacement re-indented to fit, and the result says
  which comparison was used. Looser matching never applies with `replace_all`.
- No match at all is an error that shows the most similar lines in the file.
- The file's line endings, byte-order mark and final-newline state are kept. The write is atomic.
- Returns a unified diff and the changed line range. `data` carries the SHA-256 of the file
  before and after, so an interrupted edit can be told apart from a finished one.

Effect: `non_idempotent_effect`. Facts: `writes`.

### `patch_files`

Apply a patch that may touch several files, in the envelope format:

```
*** Begin Patch
*** Add File: path
+line
*** Update File: path
*** Move to: new/path          (optional)
@@ optional context header
 context
-removed
+added
*** Delete File: path
*** End Patch
```

Field: `patch` (string, required). Every hunk is located and checked before anything is written;
either the whole patch applies or nothing changes. Context lines are matched exactly first, then
ignoring trailing whitespace. Returns one unified diff per file. Effect:
`non_idempotent_effect`. Facts: `writes` (every path named, including move targets).

Offered to model families that are trained on this format; other models get `write_file` and
`edit_file`. Both sets work with any model.

### `list_files`

List a directory. Fields: `path` (string, default the working directory), `depth` (integer 1-5,
default 1). Directories first, then files, each with its size. At most 1000 entries. Entries
that ignore rules hide from search are still listed, marked `(ignored)`. Effect: `read_only`.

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
| `context` | integer 0-5 | Lines shown before and after each match. |
| `files_only` | boolean | List matching files with counts instead of lines. |
| `max_results` | integer | Default 100, at most 500. |

Honours `.gitignore` and `.ignore`. Skips binary files. Results are sorted by path, then line:

```
src/agent/loop.rs
  41: fn dispatch(&mut self, call: ToolCall) {
  88:     self.dispatch(next);
tests/loop.rs
  12:     agent.dispatch(call);
3 matches in 2 files
```

When results were cut, the last line says how many matches were seen and suggests narrowing.
A pattern the engine does not support is an error that names the construct. Effect: `read_only`.

### `find_files`

Find files by name.

| Field | Type | Meaning |
| --- | --- | --- |
| `glob` | string | For example `**/*.rs`. Results newest first. |
| `query` | string | Fuzzy match against paths, best first. Give `glob` or `query`, or both to rank within the glob. |
| `path` | string | Where to look. Default: the project root. |
| `limit` | integer | Default 100, at most 1000. |

Effect: `read_only`.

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

Load a riff's instructions into the conversation. Fields: `name` (string, required),
`arguments` (string). Effect: `read_only`.

### `ask_choice`

Ask the person to choose. Fields: `question` (string, required), `options` (array of 2 to 5
strings, required), `allow_other` (boolean). Returns the choice, or says that the question was
dismissed, or that nobody is there to answer (one-shot mode). Effect: `read_only`.

## Other takes

| Tool | Fields | Returns |
| --- | --- | --- |
| `start_take` | `prompt` (required), `gain`, `player`, `cwd` | The new take's id, at once. |
| `message_take` | `take` (required), `text` (required) | Confirmation. |
| `take_status` | `take` (required) | State (`idle`, `running`, `waiting`, `error`), title, last message. |
| `wait_for_takes` | `takes` (array, required), `timeout_ms` (default 600000) | Each take's state and last message. |
| `find_takes` | `query` (required; the reel's search language), `limit` | Matching takes with snippets. |
| `playback_take` | `take` (required), `question` (required) | An answer drawn from that take's record. |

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
| `pressing` | Pressings: published documents. |
| `set_loop` and friends | The sequencer. |
| `find_tools` | Deferred tools for large MCP catalogs. |

# Recodeing CLI reference

This reference preserves the detailed setup, commands, workflows, and limits. Start with the [README](../README.md) or the [documentation index](README.md) for a guided path.

Recodeing is an early coding assistant for the terminal. It can talk to Anthropic, OpenAI,
OpenRouter, or an OpenAI-compatible local server; search, read and edit project files; run
foreground commands; and save conversations locally.

New to the project? Start with the [plain-English guide to Recodeing and its swarm](OVERVIEW.md).

## Try it

You need Rust 1.92 or newer, a C/C++ toolchain, and a provider API key for hosted services. Set
`ANTHROPIC_API_KEY` in your environment and choose a model available to your account. In the
Recodeing checkout, build and run it with:

```sh
cargo build -p recode
./target/debug/recode --model YOUR_ANTHROPIC_MODEL -x "Describe this project"
```

To work in another project, change to that project directory and invoke the built `recode` binary
by its absolute path. To start an interactive conversation, omit `-x` and its prompt; enter `/quit`
to leave. `RECODE_MODEL` can supply the model instead of
`--model`. Without either, Anthropic uses the repository's `claude-sonnet-5-6` default; model
availability depends on the provider and account. To use OpenAI, set `OPENAI_API_KEY` and pass
`--provider openai --model YOUR_OPENAI_MODEL`.

For a running local OpenAI-compatible server, use `--provider local --model YOUR_MODEL_ID`.
The default URL is `http://localhost:11434/v1`. `RECODE_LOCAL_CHAT_URL` can override it with an
HTTP(S) loopback URL whose path is `/` or `/v1`; credentials, queries, and fragments are refused.
No key is sent. OpenRouter uses `--provider openrouter --model PROVIDER/MODEL` and requires
`OPENROUTER_API_KEY`. Both choices require an explicit model or `RECODE_MODEL`.

**Chat provider limits:** Requests use buffered Chat Completions text and function calls. Images,
documents, legacy function calls, server tools, reasoning controls, and live token deltas are not
supported. Responses are limited to 16 MiB; requests have no separate adapter size cap. Servers differ
in their interpretation of `max_tokens` and tool schemas. Tests use a scripted local server, not a
real model, Ollama, or OpenRouter. If a response reports a different model ID, the agent stops
before showing or acting on that reply; an alias reported under a different ID also triggers this
check. Provider routing changes that are not reported cannot be detected. Calls to hosted services
can send project information and incur charges.

Enter `/help` in an interactive session to list its commands, `/help`, `/model`, `/paste`, `/handoff`,
`/mcp` (see [turning a server off for one conversation](MCP_GUIDE.md#turn-a-server-off-for-one-conversation)),
`/undo`, `/redo` and `/rewind` (see [taking back a turn](#taking-back-a-turn)) and `/quit`, then the
riffs you can run by name (see [running a riff by name](#running-a-riff-by-name)).
In the full-screen terminal `/model` opens a list that you search by typing; `1` to `9` pick a row while
nothing is typed. It has [what your accounts offer now](DASHBOARD.md#which-models-are-offered).
A line that is only a slash and letters, such as a mistyped `/hlep`, is treated as a command and
is not sent to the model, unless it names a riff, which then runs. Lines with anything else, such
as `/src/main.rs is the entry point`, are prompts. **Limits:** there are no other slash commands in
the plain terminal session; to send a single slash-prefixed word as text, use `/paste`.

For a multi-line request in an interactive session, enter `/paste`, paste or type the text, then
enter `/end` on its own line to send it as one prompt. Enter `/cancel` on its own line to discard
it. Blank lines are kept. An input stream that ends before `/end` is discarded without a model call.
Paste mode accepts UTF-8 up to 256 KiB, including line endings; `/end` and `/cancel` are reserved
as complete lines. Ordinary terminal pastes are not detected automatically, so enter `/paste` first.

During an interactive terminal session the normal agent can ask a question with two to five
choices when it needs your input. Select a number, type an offered choice exactly, or, when the prompt
allows it, type another answer. A blank line cancels. Numbers always select an option; there are
up to three attempts to give a valid answer. The prompt is labeled as an assistant question and
does not grant permission for file edits or commands.

Try the question flow offline with the included mock script:

```sh
cargo run -p recode -- --no-save --mock examples/mock-ask-choice.json
# At the recode prompt, type any request; then choose a database.
```

**Question limits:** The normal agent accepts answers in an interactive terminal or a live JSON
session. One-shot, non-interactive terminal input, queued JSON input and swarm roles cannot answer
these questions. If an answer is unavailable, the turn stops and a failed saved turn cannot be
resumed automatically. The selected text is returned to the model and may be kept in the
conversation. Recognized credential patterns are redacted before the answer is sent or stored,
but redaction does not catch every secret; terminal
input may also be echoed. The mock script demonstrates the interface, not model judgment.

Run `recode --doctor` before starting to check which provider and model a run with the same flags
would use, whether its key is present, from the environment or saved with `recode setup`, and whether
the command shell and Git appear to be available. For OpenAI use
`recode --doctor --provider openai --model YOUR_OPENAI_MODEL`. It never prints key values or contacts
a provider; a configured key or model may still be invalid or unavailable.

The default permission mode is `workspace`, and commands run in the booth (`--booth required`,
the OS sandbox, with no network), unless you choose otherwise. `workspace` edits files and runs
commands inside the project without asking, and asks before writing outside the project, before changing
one of the project's commands (skills) and before destructive or outward-facing commands when someone can answer: an interactive terminal, the
dashboard, or `--live-input`. `--gate ask` asks before every change and command. A run that cannot
ask (`-x`, piped prompts, `--output-format json`, `--stream-json` without `--live-input`) refuses
the actions that need a question at once instead of waiting. When the mode is the default only
because none was chosen and such a run refused an action, it ends with exit status 1 and the code
`approval_unavailable`, naming the flags that let it act: `--gate free` (acts without asking,
subject to the built-in floor) or `--full-auto`. An explicitly chosen mode keeps exit status 0,
except in a [Walk Away run](STUDIO_AND_CLOUD.md#what-a-walk-away-run-may-do), which nobody watches.
`--swarm` and `--worktree-task` with no chosen mode work in their own copies under the
`workspace` rules.

With `--full-auto`, the normal agent asks the model to summarize a verified edit in one line,
including the files and check result. This instruction stays the same from the first request.
**Limits.** The model can still explain failed checks, missing verification or blockers, and
follow requests for a specific format or more detail. The CLI never cuts a reply short.

**Permission default limits:** A project's gate rules still apply: an `allow` rule in a cloned
project's `.recode/settings.json` skips the question for that tool, even under the default. The
booth still confines commands such a rule allows. A command may write inside the project's
`.git`, so it can commit. On macOS the booth keeps git's hooks, settings and submodule
repositories read-only, and lets no command make or change anything named `.git`, in the
project or in the temp folder. On Linux it cannot, and a run in a git repository says `.git is not protected` at the start.
`booth.protect_git_dir` (off by default) keeps the whole of `.git` read-only on macOS, so that no
command can commit; setting it to `true` on Linux stops the run before anything runs. On macOS
the booth also hides the credential stores in your home folder from commands
(`gate.hide_credentials`, on by default). A run that cannot ask counts its refusals but cannot tell which ones you
would have allowed.

### How much the agent may do

One choice, for the terminal and the dashboard. It lasts until you make another:

| Level | Questions | Commands |
| --- | --- | --- |
| `recode access ask` | Before every change and command | In the sandbox, without the network unless you [allow it for the folder](#network-of-a-folder) |
| `recode access project` | Outside the project, before changing one of the project's commands (skills), and before destructive or outward-facing commands | The same. This is what you get when you choose nothing |
| `recode access full` | None | No sandbox: with your ordinary permissions, and the network |

`recode access` alone says what is in force. `/access full` in the terminal (or `/perm full`) changes the
conversation you are in, and the page's permission menu does the same. `recode --full-access` is for one run. The choice is kept as `gate.mode` and
`booth.mode` in your settings file, so `--gate` and `--booth` still win for one run, and a project's file cannot make
it. A [spending limit](#spend-ceiling) holds at every level.

<a id="network-of-a-folder"></a>`recode access network on` lets the commands of the folder you are in use the network, inside the sandbox, and
`recode access network off` takes that back. It is the answer **Allow the network in this folder** that the agent's
question offers, and it is kept for that folder ([what it allows, and its limits](SAFETY.md#the-network-of-a-folder)).
`/access network on` does it for the conversation you are in as well.

**Limits:** with `full`, whatever the agent reads can lead it to do anything you can do on this computer, such as
delete files outside the project or send your files somewhere. The gate still blocks the few commands it knows to be
catastrophic, and the files it guards; that is not confinement. A change reaches another dashboard or terminal
that is already open at its next start. After `/access` takes a conversation out of `full`, the folders in
`booth.writable` count again from the next start. **Dev Allowlist** and **Full Auto** on the page last until the
dashboard stops.

When you chose any of them, the first line on stderr says which mode and booth a run uses and where
each came from: `flag`, `full-auto`, `your settings` or `default`. A run with only defaults prints no
such line. `recode team status` shows what a run without flags would use. The order is: `--full-auto`, then `--gate` and
`--booth`, then `gate.mode` and `booth.mode` in your own settings file, then the default. A
project's `.recode/settings.json` cannot set either; they are ignored there, with a notice. A
`gate.mode` of `bypass` in settings is refused (`gate_mode_unsupported`).

`--booth required` refuses a command if the OS sandbox cannot be applied; the refusal carries
the code `booth_unavailable`. When the booth is on only by default, the message also says that
nothing ran outside the sandbox and that `--booth off` (or `booth.mode` set to `off` in your
settings file) runs commands without it, and a run on a machine that cannot confine commands
says so at the start. `--booth off` runs commands with your ordinary permissions. `--booth auto`
reports when it falls back to an unconfined command. With a booth on, the agent can ask to run
one command outside it (`outside_sandbox: true` on `execute_command`); you are asked first in
every mode, and lasting answers are kept per project in `outside-sandbox.json` and
`sandbox-network.json` in your data folder ([leaving the sandbox](SAFETY.md#leaving-the-sandbox)). The booth restricts writes and network, not
reads; the project and the temporary folders remain writable (`TMPDIR`, plus the per-user temp
folder on macOS, or `/tmp` and `/dev/shm` on Linux). When a confined command's output shows a
refused write ("Operation not permitted", "Permission denied" or "Read-only file system", in any case), its
result ends with a `--- booth ---` line naming the project and the temp folder, so the model puts
build output there, such as `CARGO_TARGET_DIR=<temp>/cargo-target`. A failed name lookup or connection, and a
server that could not start (`listen EPERM`), get a line about the network instead while it is off or
`loopback`. The lines are added on those
words alone, so a command that prints them for another reason gets one too. Review changes before
using them.

A command without the network fails at once instead of trying again: npm, pip, cargo and uv get
`npm_config_fetch_retries=0`, `PIP_RETRIES=0`, `CARGO_NET_RETRY=0` and `UV_HTTP_RETRIES=0` there. Name one of them in
`booth.env_allow` to pass on your own. **Limits:** other programs, and options that a command or a project gives
itself, keep their retries.

Commands in the booth have no network unless you choose otherwise. `--booth-network`, then
[your answer for the folder](#network-of-a-folder), then `booth.network` in your settings, then `deny` decide what
they may reach: `deny` nothing,
`loopback` services on this machine only, `allow` the whole network, including name lookups and
TLS certificate checks. When it is not `deny`, the line a run without the terminal UI starts with
on stderr names it and where it came from, such as `network allow (flag)`; the terminal UI shows
it on the welcome screen and in the prompt's label, or in the top line when the screen is too small
for the label. A project's settings file can only make it stricter.
`--booth-network` with the booth off is refused before anything runs, because commands outside the
booth already have your whole network. Worktree tasks and helpers use the same network, but not your answer for
the folder; a swarm's check and a
bot's verify command always run with it off and with no extra folders but
[Go's and npm's caches](#go-in-the-booth). `recode acp` reads your answer for the folder and `booth.network`, and has
no flag.

`booth.writable` in your settings lists more folders commands in the booth may write, besides the
project and the temp folders, such as `["~/.cargo/registry"]`. Each entry is an absolute path or
starts with `~/`, and the folder must exist; otherwise the run stops before anything runs, with
the code `booth_writable_invalid`. Commands can empty such a folder but not remove it. An entry may
lead through a link, unless that link is in a folder that commands may write: a command could have
made it, so commands are refused until you name the folder itself. When a write is refused, the
`--- booth ---` line names these
folders too. Worktree tasks and `recode acp` use the same folders. With the booth off the setting
is not used or checked. A project's settings file can set it only once you trust that file.

<a id="more-variables-for-commands"></a>**More variables for commands:** commands get [a short list of environment variables](TOOLS.md#execute_command), without
your keys. `booth.env_allow` in your settings names others to pass on, such as
`["DATABASE_URL", "STAGING_TOKEN"]`, with the booth on or off. The run says at the start which ones commands get and which
are not set. Only exact names work. A pattern, one of Recodeing's own variables (`RECODE_*`), a variable
that loads code into programs (`LD_PRELOAD`, `LD_AUDIT`, `DYLD_*`) and one with a fixed value
(`GIT_EDITOR`, `PAGER` and the like) stop the run before anything runs, with the code
`booth_env_allow_invalid`. The `--until` check gets the same variables. A project's settings file can name some
only once you trust that file.

What a named variable holds is replaced by `[REDACTED:NAME]` in what a command prints, before the model, the
saved conversation or the live view gets it. Values under 8 characters, files and folders that exist, and values
under 16 characters or made of letters only are shown; the last two kinds are hidden too if the name says that it is a
secret, such as `DB_PASSWORD`. **Limits:** the command has the value and can use it as it
likes. An encoded value or a part of one is not found. In a file that a command wrote, the value is like any
other text: the model can read it there. Helper agents, swarm roles, commands in a VM, hooks and MCP
servers do not get these variables, and `recode acp` does not say at the start which ones there are.

<a id="go-in-the-booth"></a>**Go in the booth:** Go needs a build cache, and the usual one in your home folder is read-only
there. A command that uses Go, or that runs in a folder with a `go.mod` or `go.work`, gets a cache of
its own for that project in Recodeing's cache folder (`~/.cache/recode/go`), and only that project's
commands may write it. Yours stays as it is: a command could otherwise leave compiled code there that
you run later outside the booth. The first Go command in a project compiles the standard library, which
takes some seconds and tens of megabytes. A cache nobody used for three days is removed when another project
gets its first one, and you can delete them any time. If `booth.writable` includes your own Go cache, or
`booth.env_allow` names `GOCACHE`, that one is used. **Limits:** a second
worktree has a cache of its own. A script that starts Go from a folder without a `go.mod` is not noticed;
set `GOCACHE` to a folder in the project or the temp folder there. Downloading modules needs the network.

<a id="npm-in-the-booth"></a>**npm in the booth:** npm keeps downloads in `~/.npm`, which is read-only there, and then says that the folder
"contains root-owned files". That is not so, and nothing needs `sudo`. A command that uses `npm` or `npx`, or that runs in a
folder with a `package.json`, gets a cache of its own for that project in `~/.cache/recode/npm`, for the same reasons
and with the same rules as Go's. If `booth.writable` includes `~/.npm`, or `booth.env_allow` names
`npm_config_cache`, that one is used. **Limits:** packages are downloaded once more for each project. `npm install
--global` still needs a folder outside the project. pip, pnpm, bun and cargo need none of this.

**Booth network and folder limits:** `loopback` works only on macOS. Where the booth cannot enforce
it, as on Linux, a run that asks for it stops before anything runs (with the booth off it is not
checked).
On macOS, commands cannot open the ports of [Recodeing's own servers](SAFETY.md#recodeings-own-servers) under
`loopback` or `allow`. Under `loopback`, names do not resolve through DNS (`localhost` still resolves from `/etc/hosts`),
and a command cannot run an IP server of its own. Model requests are made by `recode` itself,
outside the booth, and do not depend on this setting. `booth.writable` folders are read when the
run starts; a folder created later is not added until the next run.

In regular agent turns, the proposed command and its result appear on stderr, tool failures include
their reason, and file edits show a bounded diff. Whole-file writes show a short summary. Result
previews are redacted and capped at 8 KiB; the model's answer remains on stdout. Inspect the file
when a diff is redacted or shortened. If a command's output exceeded capture limits or was
interrupted, the unfinished lines beside each cut are left out, because a partial credential may not
be recognizable ([TOOLS.md](TOOLS.md#execute_command)). The known exit status is retained, and the
command is not repeated automatically.

The normal agent and swarm builder can use `patch` to make up to 128 replacements across up to
eight project files in one call; an entry can also create or delete a file. [TOOLS.md](TOOLS.md#patch)
lists every field. A file can use a single `old_text` and `new_text` pair, or a `replacements`
array, as in this tool input:

```json
{
  "dry_run": true,
  "edits": [
    {"path": "src/example.rs", "replacements": [
      {"old_text": "old first", "new_text": "new first"},
      {"old_text": "old second", "new_text": "new second"}
    ]},
    {"path": "tests/example.rs", "old_text": "old test", "new_text": "new test"}
  ]
}
```

Each `old_text` must occur exactly once in the original file unless `replace_all` is set;
replacement ranges in that file must not overlap. Replacements are matched against the original contents, so one cannot target
text inserted by another. Their order in the input does not change the resulting file. A set of
replacements that leaves a file unchanged is refused. It checks every target and replacement
before the first write; permission checks cover every path. Paths must end inside the project and
be free of links, and each file is limited to 8 MiB. The combined path and replacement input is
limited to 1 MiB. It refuses recognized credential-like text in its inputs, and any edit that would change,
remove or add such text in a file; the text around it can be edited. It does not delete a file that
holds such text. The diff shown for an applied edit
is capped at 24 KiB and is redacted before shortening. On Unix, preflight also refuses two paths
that identify the same file, including case aliases on a case-insensitive filesystem. It refuses
special permission bits and files with visible extended attributes or ACLs, and stops if it cannot
verify attributes. It checks that each replacement can retain the original owner, group and mode.

With `dry_run: true` the call is a preview: it shows a diff without writing file contents, and
returns a `recode-patch-review@v4` review ID and the first page of the redacted diff. An ID works
for one apply, for five minutes, in the process that made the preview. With `dry_run: false` and
that ID the edit is applied; it is refused if the
project path, ordered file paths and replacement pairs, original or proposed contents, redacted
diff, or observed file identity, owner, group or mode differ. An apply without an ID is accepted
only when the gate mode is `workspace`, `free` or `bypass`, and never for a delete. The project path must be UTF-8 and
free of recognized credential patterns and unsafe display controls to make a review ID.

To read the next page, call `patch` again with `dry_run: true`, the same `edits`, the returned
`review_id`, and `diff_offset` set to the previous `next_diff_offset`. The offset counts UTF-8 bytes in the
redacted diff, not lines in a file. The structured result contains `diff_page`, `diff_offset`,
`diff_end`, `diff_total_bytes`, and `next_diff_offset`; `null` means there is no later page. A
nonzero offset requires the review ID. A changed request, target, or rendered diff is refused.
Pages default to 8 KiB and `diff_limit` can be set from 4 bytes to 24 KiB. The terminal can still
shorten larger pages and replaces terminal control characters; JSON output includes the bounded
redacted page. Each page rechecks the files and repeats the edit input in the conversation; large
reviews can use substantial time and context. The normal per-turn request limit still applies, so
a long review may require more than one turn.

The ID is an unauthenticated SHA-256 digest, not proof that a person read every page or approved
the change. `diff_truncated` means a page omits earlier or later bytes. The ID can reveal whether
two reviewed inputs are identical, and redaction cannot recognize every secret.

### Preview an edit yourself

You can inspect the same edit without starting a model. Save an object containing only `edits`,
in the shape above and without `dry_run`, then run from the project root:

```sh
cat proposed-edit.json | recode patch preview --json
```

The `recode-patch-preview-cli@v1` result contains `ok`, `message`, and `preview`. For a later page,
use the returned ID and offset with the same input:

```sh
cat proposed-edit.json | recode patch preview --json --review-id REVIEW_ID --diff-offset NEXT_OFFSET
```

Omit `--json` for terminal text. `--diff-limit` chooses a page size from 4 to 24,576 bytes. The
command reads stdin until EOF, rejects duplicate JSON keys, and accepts at most 4 MiB of JSON;
the tighter path, file and edit-text limits above still apply. It does not contact a model or
write project files. It checks built-in protected paths, including the configured Recode data and
settings directories, and requires a UTF-8 `HOME` to identify them. Protected-path matching is
case-insensitive even on a case-sensitive filesystem. The relevant directory environment variables
must also be UTF-8. It does not load custom tool hooks or project gate
settings. With `--json`,
invalid input and protected-path failures can exit before any JSON is printed. A tool-level
failure returns `ok: false` and exits unsuccessfully.

**Direct preview limits:** This command only previews; it does not apply the edit. It does not
authenticate the input or review ID, and it cannot prove that any page was read. Redaction can miss
secrets, and filesystem checks can race other processes. Stop concurrent writers and recheck the
files before applying a reviewed edit.

**Multi-file edit limits:** `patch` does not parse unified patches. When `old_text` has no exact
match it tries the three whitespace comparisons that [TOOLS.md](TOOLS.md#patch) lists, and no
looser matching. It is not a transaction: it puts back the files it changed when a later write
fails, but concurrent writers, a crash or an I/O error can leave only some files changed. If a write was attempted and its outcome is uncertain, the
turn stops without an automatic retry; inspect the files before continuing. The path and content
checks can race another process, cancellation can wait for file I/O or diff generation, and the
credential detector can miss secrets or reject harmless text. The normal gate and protected-path
checks apply to every target. Custom hooks or per-tool rules that name only `write_file` do not
automatically cover `patch`, and one that names `edit_file`, `patch_files` or `preview_patch`
names no tool the agent has; update those matchers as needed. Some
filesystem attributes may be hidden from the check, and timestamps are not preserved.

Conversations are saved to `~/.local/share/recode/recode.db` by default. `RECODE_HOME` moves the
data under that directory. The command prints the take ID; use `--list-takes` to list saved takes
and `--resume TAKE_ID` to continue a take from its original project with the same
provider and model. `--no-save` keeps a conversation in memory.

A conversation goes on after a turn that failed, for example because the connection dropped, and a take opens
again when `recode` was killed or the machine went down in the middle of a turn. The
model is told what is known of each tool call it was waiting for: it changed nothing, it finished
but its output was not saved, or its outcome is unknown. You are told which tools may or may not have
done something, so that you can review the project first. Nothing is run or sent again by itself.
**Limits:** the output of the calls of the step that was cut off is lost, also of those that had
finished. A command can outlive the `recode` that started it, and is not looked for or stopped. A
lost model request counts as unknown cost, so a take under a spend ceiling stops at its next
request. A few takes that failed in the middle of a step in 1.37.0 or earlier cannot go on (`session_unfinished`);
[fork one](DASHBOARD.md#forking-a-conversation) from an earlier reply.

### Listing saved conversations

`--list-takes` prints the 50 newest conversations of all projects, one to a line. When there are more,
a line on stderr says so. `recode --search-takes 'repo:my-project'` finds those of one project, and
`--search-takes` with words finds them by their text. In the terminal, `/resume` offers the 12 newest of
the project that is open. Both leave out a conversation without a message, which starting the terminal
saves each time. `--search-takes` with a filter alone shows those too.

`--list-takes` redacts recognized credential patterns, replaces terminal control characters, and
shortens long fields; it may still reveal other private information in project paths.

## Taking back a turn

Each saved turn keeps the project's files as they were before it. You can take back what it changed,
in the project in the current folder, also after a one-shot run:

```sh
recode undo
recode undo --list
recode undo TURN_ID
recode redo
```

`recode undo` takes back the newest turn, and `recode redo` puts the files of the last undo forward
again. `--list` shows the recorded turns, the newest first, with the ID that `recode undo` takes.
Nothing is sent to a model. All of the turn's files go back or none does. It is refused, with exit
code 1 and the reason on stderr, when:

- there is nothing to undo or redo, or no turn with that ID;
- a file of the turn changed since, because undoing would lose that work;
- a turn is running in the project, or in a folder around it or inside it, in any window or process. Going back with `/rewind` waits for it too,
  when files would move;
- the list of turns is damaged. The message names the line. The list is left as it is, and turns that end
  or are killed until it is put right are entered then.

When Recodeing is killed in the middle of a turn, by a crash or a power cut, that turn can still be
undone up to the call that was running. The list marks it `cut off`. What that last call changed was not
recorded: it stays, and the undo names the tool, so that you can look. While the disk is full no call can be
recorded, and then the undo names every one since the last that was. A turn that was killed in its
first call has nothing to put back. Then `recode undo` says so and fails, and the next one takes back
the turn before it. What you saved after the crash is never taken for the turn's work.

A changed file of which there is no copy cannot go back, because it was too large, it is or was a link, or the
disk was full. The undo names such files, and so do `--list`, `/rewind` and the answer that there is nothing to undo. A name that
ends with `/` is a folder that could not be read, such as the data folder of a database that Docker made, or
one with too many files to keep the names of. Whether a turn changed something in it is not known. Everything
else in the project is recorded and goes back as usual.

Folders called `target`, `node_modules`, `.next`, `dist`, `.venv`, `__pycache__`, `.turbo` or `coverage`
mostly hold what a program can make again. They are passed over when Git ignores them, before the turn or
after it, so what a turn changed there stays and is not named. One that Git does not ignore, such as a `dist` you commit or
`src/target`, is looked at after the rest of the project. All of it goes back when it has room beside the
other files, and otherwise what changed there is named. Recodeing reads the `.gitignore` files,
`.git/info/exclude` and your own list of ignored files for all repositories for this, and does not start Git.

Of a `.recode` folder, the files that change how Recodeing works in the project go back too: `riffs`, `skills`,
`presets`, `rules`, `rules.md`, `themes`, `toolbox` and `sandboxes`, and an app's `app-db.json`. So a command that an
agent wrote or refined is undone like any other file. The rest of the folder is not recorded: its settings, which an
agent cannot write, and its caches, captures and worktrees.

The files and the list change together. When the disk is full, or the list cannot be saved for another reason,
nothing goes back and the message says so. A file that you save in that moment stays as you saved it, and is
named. If Recodeing is killed while files go back, the turn is still on the
list, and the next `recode undo` finishes it.

Several programs can look at the turns of a project at once, for example after a crash. One at a time
changes the list or moves files, and the others wait up to five seconds for it.

`--json` prints one `recode-undo@v1` object on stdout. After an undo or redo it has `ok`, `action`,
`id`, `label` (the start of your message), `files` and `app_db`; with `--list` it has `undo` and
`redo`, each a list of turns. A turn that was cut off also has `cut_off`, with the tool that was running
as `during`, or `null` when none was. When what several calls changed is not known, `calls` lists all of them
there, and `note_lost` is `true` when the note of what they had changed is missing or damaged. `not_kept` names changed files without a copy, and folders in doubt with a `/` at the end, and is only
there when there are any. A refusal is `{"ok": false}` with a `code` and a `message`, and the
exit code is still 1. The codes are `nothing_to_undo`, `nothing_to_redo`, `undo_not_found`,
`undo_refused`, `redo_refused`, `turn_cut_off`, `turn_running`, `project_error`, `state_file_damaged` and
`state_file_unreadable` for the list of turns, and those of the saved conversations when they cannot be read.

The same undo is at hand while you work, with the same words and refusals:

| Where | Commands |
| --- | --- |
| Terminal UI | `/undo [list\|ID]`, `/redo`, [`/rewind`](AGENT_TUI.md#going-back-with-rewind) |
| Plain terminal session | `/undo [list\|ID]`, `/redo`, `/rewind [n] [chat]` |
| Editors over ACP | `/undo [list\|ID]`, `/redo` |

In a plain session `/rewind` lists your messages. `/rewind 2` goes back to before the second one from
the end, with the files the agent's turns changed since, and `/rewind 2 chat` leaves the files alone.
Your message is printed, to send again as you like, and so is the `recode --resume` command for the
conversation as it was.

**Limits:** a turn with `--no-save` is not recorded. Each file is looked at right before it is replaced, and what
is saved to it between the two is lost. For a turn that was cut off, a file that a tool
gave its old time back counts as unchanged, and after a power cut the last calls before it can be
missing. When the disk is full or its file system has no locks, a killed turn leaves nothing to undo. The
dashboard undoes a turn that was cut off, and does not say so. The current folder is the project: a folder
inside it has its own turns. A turn running with `--no-save` in another process is not noticed, nor is one
of 1.31.0 or earlier by the dashboard. A turn that starts while files go back waits five seconds, and then
starts all the same, and one in a folder around the project or inside it does not wait. A file that a turn
moved into the project, or out of a folder that is passed over, counts as made by it: undoing removes it, and
`recode redo` brings it back until the next turn. What a turn changed through a
link that leads out of the project is not noticed, nor is a change of a file's permissions alone, and empty folders stay
as they are. In a project with several `.recode/app-db.json` files, a turn that 1.31.0 or earlier
recorded can name the wrong one; `recode redo` brings back what its undo replaced. The names
of 100,000 files that are not kept are known; the folders beyond are in doubt. In folders with one of the names
above it is 2,000 names each and 10,000 in all. In a project without a repository of its own, also one that is a
folder inside a repository, those folders are always passed over, and so is a file that Git tracks in a folder it
ignores. A turn that changed nothing but
files in such a folder is not listed. The last 100 turns of a
project are kept. What commands did outside the project stays done. Files over 512 KB, or files
beyond the first 1,500 files or 16 MB that were edited by a shell command rather than a file tool,
are not kept (and are named with that reason). A plain session that is not typed at a terminal, such as one that
a script writes to, ends with the first turn that fails.

## Hooks

A hook is a program of yours that runs at a fixed point of a turn. It is set in `gate.hooks`:

```json
{"gate": {"hooks": [
  {"event": "PostToolUse", "matcher": "write_file|patch", "command": "cargo fmt"},
  {"event": "Stop", "command": "cargo test --quiet || exit 2", "timeout_ms": 300000}
]}}
```

| Event | When | If it exits with status 2 |
| --- | --- | --- |
| `UserPromptSubmit` | You sent a message, also during a turn | The message is not sent, and you see why |
| `PreToolUse` | A tool is about to run | It does not run, and the model is told why |
| `PostToolUse` | A tool has run | The model is told why; nothing is undone |
| `Stop` | The agent is about to end its turn | It goes on, with the reason as its instruction, at most 5 times in a turn |

The command runs with `sh -c`, outside the sandbox, and reads a JSON object on standard input:
`hook_event_name`, and `prompt`, `tool_name`, `tool_input`, `tool_response` or `stop_hook_active`
where they apply. `matcher` is a regular expression for the whole tool name. What its answer means:

| The hook | What happens |
| --- | --- |
| Exits with status 2 | No. The reason is what it writes to standard error |
| Exits with 0 and prints JSON with `"decision": "block"` or `"permissionDecision": "deny"`, at the top or in `hookSpecificOutput`, or `"continue": false` | No, with `reason`. For `Stop`, `"continue": false` lets the agent end its turn |
| Exits with 0 and prints more than 1 MiB, or something that begins with `{` and is not valid JSON | No, since what it says cannot be known |
| Exits with 0 and prints `{"additionalContext": "…"}` | The text goes to the model |
| Exits with any other status, takes too long (30 seconds unless `timeout_ms` says otherwise), is killed or cannot be started | A warning to you. Nothing is blocked |
| Exits with 0 and prints anything else | Nothing is blocked. You get a warning, unless it printed nothing or an approval |

So a hook that must be able to say no has to exit with 2 or answer, also when something goes wrong in
it: write `check || exit 2`. [Solo](SOLO.md#hooks) has the same rules, and both are tested against
`crates/recode-tape/tests/recode-hooks-v1.json`.

**Limits:** `PostToolUse` runs only for calls that `PreToolUse` hooks see, so not for tools without a
permission check, such as `load_riff`. A file that a hook changes has to be read again before the
model can replace it whole. `Stop` hooks do not run when a turn is cancelled, fails or reaches a
limit, or when you closed a question. Helpers and swarm workers run without hooks, except research
helpers, which have `PreToolUse` and `PostToolUse`. A hook cannot approve a call, have you asked
(`ask` is a warning) or change its input. A hook that has ended while something it started still
holds its output open is waited for until its time is over; then its answer counts.
What a hook prints is redacted before the model sees it.

## Running a riff by name

Type `/name` or `/name arguments` as a message to run the riff (skill) called `name` for that
turn. Riffs are looked for in your own folders first (`~/.config/recode/riffs`,
`~/.agents/skills`, `~/.claude/skills`, then each `riff_dirs` entry), then in the project's
(`.recode/riffs`, `.agents/skills`, `.claude/skills`), then among the [built-in
riffs](#built-in-riffs), so a project riff never replaces one of yours with the same name; the
notice says when that happened. A project riff named like a built-in one does replace it for a
line you type, and the notice names its file. Typing the name is the choice to
use it, so a project's riff needs no `--discover-skills`. Before the model is asked, a notice
names the riff and its file.

Your line is kept as you typed it, and the riff's text follows it as a message at your authority,
never in the system prompt. `$ARGUMENTS` becomes what you typed after the name (added at the end
when the riff has no `$ARGUMENTS`), `{baseDir}` becomes the riff's folder, and the files that
come with the riff are listed for the model. The riff is read again each time, so an edit takes
effect at once. A `/word` that names no riff is handled as before, and a path such as
`/src/main.rs` is never a riff name. It works in the terminal session, the TUI, the dashboard,
ACP and `-x` runs.

**Limits:** A riff can add at most 64 KiB to a turn once loaded; a larger one, or one that can't
be read, stops the turn with nothing saved or sent. Riff text grants no permissions: commands
and edits still go through the gate and the booth, and `allowed-tools` and `model` in its front
matter are ignored. Credential-like text in a riff is redacted before it is sent. A front end's
own commands come first, so a riff named like one of them (such as `help`) can't be run by name
there. Nothing a riff ships is run by this; running a bundled script is an ordinary command.
Helpers and sub-agents don't run riffs by name.

## Built-in riffs

`/research`, `/design`, `/visualize`, `/cinematic`, `/autoresearch` and `/investigate-mistakes` come with Recodeing. The
model is told when a request fits `/design`, `/visualize` or `/cinematic` and can load it itself.
`/research`, `/autoresearch` and `/investigate-mistakes`, and any riff with `disable-model-invocation: true`, run only when you
type the name; when a request fits one, Recodeing tells you. [Built-in riffs](RIFFS.md) describes
them, their tools and their settings.

| Command or flag | Does |
| --- | --- |
| `recode riffs list` | Every riff that can run here, where it comes from and its sections |
| `recode riffs show design/type` | The text of a riff or a section |
| `recode riffs match "REQUEST"` | Which riffs a request would be matched to, and on what phrase |
| `recode riffs trace [TAKE]` | What riffs did in a take; the newest without a name |
| `--builtin-riffs on` or `off` | Replaces `riffs.builtin` for this run |
| `--riff-web on` or `off` | Replaces `riffs.web` for this run |

Each `recode riffs` command takes `--json`. **Limits:** matching looks for words, not meaning, and
a trace holds names, sizes, times and counts, not what was said.

## Selected skills

To find candidate skill paths in the current project without opening their contents, run:

```sh
recode skills list
```

The `recode-skill-inventory@v1` report lists candidates under `.recode/riffs`, `.agents/skills`
and `.claude/skills`. It reports each location as complete, missing, partial or unavailable;
inspect `complete` and `issues` before treating the list as exhaustive. Candidate paths are not
selected by this listing command.

To make all candidates in those locations available in a new conversation, opt in:

```sh
recode --discover-skills -x "Review this project"
```

This scans the project and then reads and validates each discovered `SKILL.md` as an in-memory
snapshot. It stops before creating a take, starting an MCP server or contacting a model if the
scan is incomplete, more than eight candidates are found, or any candidate cannot be selected.
It does not choose a subset. If no candidates are found, it reports that and continues without
skill tools. The flag authorizes the startup reads and makes the snapshots available to the model;
the model can list descriptions and load bodies as needed. No personal skill directory is searched
separately, and no skill program or server is started by discovery.

You can select a `SKILL.md` file inside the project for a new conversation. Review it first, then
pass its project-relative path with `--skill`; repeat the flag for up to eight files. The agent
can list the selected names and descriptions and load a skill's instructions when useful. The
selection reads each file once and keeps a snapshot for that process, so later file edits do not
silently change the skill during the conversation. Passing the flag explicitly authorizes these
startup reads; the permission gate applies to the model's subsequent actions.

To review the selected snapshots offline before starting a conversation, run:

```sh
recode skills inspect examples/skills/change-review/SKILL.md
```

The `recode-skill-review@v1` JSON report shows the redacted name, description, path and body that
the agent would use, plus a `review_id`. To require the same project and snapshot at startup, copy
that ID and pass it with the same selection:

```sh
recode --skill examples/skills/change-review/SKILL.md --skill-review-id REVIEW_ID \
  -x "Review this change"
```

For multiple skills, list every path in the inspection and repeat `--skill` for each one. Their
order does not affect the ID. A malformed or stale ID stops startup before a saved take, MCP server
or model request is created. The ID is optional; an ordinary `--skill` selection still works.
To bind startup to a review ID, list and inspect the desired paths, then pass them with `--skill`;
`--discover-skills` cannot be combined with explicit selections or a review ID.

Try the included original review skill with a scripted model, without a provider key:

```sh
cargo run -p recode -- --no-save --mock examples/mock-skill-review.json \
  --skill examples/skills/change-review/SKILL.md -x "Review this change"
```

**Skill limits:** Selection works on Unix, with project-relative paths ending in `SKILL.md`.
Symlinks, hard-linked files, parent traversal and non-regular files are refused. Each file is
limited to 64 KiB, with 256 KiB total. Paths are limited to 4,096 bytes, 32 components and 255
bytes per component. Each file must have bounded YAML front matter with a distinct
`name`, a `description`, and a nonempty body. YAML is limited to 16 levels, 1,024 nodes and
2,048 parser events; anchors, aliases and merge keys are refused.
The agent does not discover a project's skills unless `--discover-skills` is provided, install skills, read
bundled files, or start bundled programs or servers. Front matter accepts
`name`, `description`, `license`, `compatibility` and descriptive `metadata`; other top-level
fields, including `allowed-tools` and `model`, are refused. Of the front matter, only the name and
description are sent to the model; `license`, `compatibility` and `metadata` are neither sent nor
enforced. The normal permission mode still applies to actions the model chooses to take: the
default `workspace` mode runs commands in the sandbox and asks before a destructive or outward-facing
one, or refuses it when nobody can be asked; `--gate ask` asks before each.

**Inventory limits:** Listing is an explicit Unix-only, project-only scan. It does not read skill
bodies, check YAML, activate skills, start programs, or scan personal skill directories. It
examines at most 2,048 entries and 512 KiB of name and type records, returns at most 128 paths,
and descends at most five directories below each search root. It skips symlinks, hard-linked
candidates, names with control, direction or recognized credential patterns, `.git` and
`node_modules`, and reports skipped or unreachable areas as incomplete. An observed candidate
`SKILL.md` ends the search below that directory; `complete` refers to this defined scope, not
every possible skill file in the project. An entry's type can change during or after the scan. A
candidate may be oversized or invalid; use
`skills inspect` to validate it. Directory renames, mount points and mount changes are not
prevented, and filesystem I/O can block. Names that do not match known credential patterns may
still reveal private information.

**Discovery limits:** Discovery is a convenience for a new normal conversation, not a review of
individual skills. It cannot be combined with resume, a swarm, or explicit selection. The scan
and the snapshot read occur separately: a candidate may change between them, and the agent uses
the valid snapshot it reads at startup. Scan completeness covers only the bounded scope above,
not every possible skill in the project. Review individual paths and use a review ID if you need
to bind startup to the inspected redacted snapshots. Skill content may contain private information
that redaction does not recognize and can be sent to the model or saved in the conversation.

**Review limits:** Inspection reads only the paths you name; it does not discover skills or start
an agent, model or program. The ID binds the canonical project path and the selected **redacted,
normalized snapshots**, not the raw files, filesystem identity, or ignored front-matter metadata.
Changing a recognized credential to another value that redacts the same way can leave the ID
unchanged. The ID binds the template and relative directory, not arguments that the model later
provides when loading a skill. The report can contain private text that the redactor does not
recognize. Paths that cannot be safely displayed and bound are refused. IDs are not signatures or
authentication. Review the source and the report; changes after the startup read do not alter the
in-memory snapshot.

The model is instructed to treat selected skill text as untrusted guidance below your direct
request, but this is not a guarantee against malicious instructions. Recognized credentials are
redacted before text reaches the model or saved history; other private text may remain. File
replacing the root with another directory before it is opened, ancestor symlinks, changes during
the initial read, mount points and mount changes are not prevented. Filesystem I/O may block. Skills can be selected only
for a new conversation; on resume, prior loaded text remains in history but skills are not offered
again. Swarm roles do not receive these tools.

## JSON output for scripts

`recode capabilities` prints a `recode-cli-capabilities@v59` JSON object describing the built-in
JSON input and output limits, questions, skills, and delegation support. It does not contact a
provider or open a project. Older builds can report earlier versions; clients should inspect the
format and ignore fields they do not recognize.

**Discovery limits:** This reports what the binary implements, not whether a model account,
permission, sandbox or provider is available. Use `recode --doctor` for local setup checks; it
does not contact a provider either.

The discovery object's fields are:

| Field | Meaning |
| --- | --- |
| `format`, `version`, `line_protocol` | Format identifier, binary version and line protocol identifier. |
| `dashboard` | The local single-session browser command, demo, editor handoff, permissions, receipt limits and supported scope. |
| `model_providers` | Provider choices, local endpoint restrictions, and model-substitution behavior. |
| `file_edits` | Multi-file edit tool, bounds and preflight, atomicity, path and credential limitations. |
| `json_input` | The flag, total-byte and message limits, text-only restriction, delivery rule, EOF requirement and support for controls. Duplicate keys are rejected. |
| `json_output` | The flag, line and queue limits, per-request usage meters, context-window reporting, response progress, and whether a result may be missing after an output failure. On resume the tokens of the whole take are unknown, and the cost is that of the whole take. It is calculated from known prices, and is not the provider's bill. |
| `live_json_input` | The live-input flag, byte and queue limits, EOF behavior and supported controls. |
| `delegation` | The read-only helper flag, project access, parallel batches, and sandbox and background limits; points to `editable_delegation` for editable proposals. |
| `questions` | The choice tool, option limits, terminal availability, and what happens when an answer is unavailable. |
| `skills` | The explicit selection flag, file and total size limits, and discovery, resume and program-start behavior. |
| `conversation_handoff`, `history_search`, `history_read` | The scoped handoff and opt-in history tools, their limits and availability. |
| `manual_compaction` | Paged and full source review, offline draft planning, summary review, apply and model-draft commands, their limits, and whether history is preserved or authenticated. |
| `fixture_comparison` | The offline two-agent fixture comparison command, its formats and limits, and what it verifies. |
| `editable_delegation` | The opt-in editable helper, its proposal format and limits, and whether it applies changes. |
| `mcp` | Offline inventory and inspection, local approval and revocation, their limits, and whether they start servers or integrate tools into the agent. |
| `project_settings` | How an untrusted `.recode/settings.json` is treated, key by key, and the commands and flag that trust it. |
| `recovery` | The undo and redo commands and their JSON format, what is refused, the plain session's commands, the resume flag, and what ACP offers. |

A one-shot run can write [`recode-line@v1`](../spec/recode-line-v1.md) JSON lines to stdout,
with diagnostics on stderr:

```sh
recode --stream-json --model YOUR_ANTHROPIC_MODEL -x "Explain this project"
recode --stream-json --resume TAKE_ID --model YOUR_ANTHROPIC_MODEL -x "Continue"
```

The first line is `system`/`init` with the saved take ID and its initial metadata. When MCP
servers were selected, `mcp_servers` identifies them and their last observed status as the stream
starts: `connected`, `on-demand` for one that starts when it is first called, or another state. This is a snapshot, not a live health check. Pass `--no-save`
for a null session ID and an in-memory conversation. A null ID does not mean the run failed;
clients should use the `result` line, including when interoperating with older readers that assumed
otherwise. On resume, the stream contains only the new turn; previous messages remain in the
model's context. Completed assistant messages and tool results follow in order; the final `result`
is preceded by a `system`/`meter` for each completed main-model request. Each meter includes the
provider's last reported usage and, if known, the build's context-window figure. `context_used` is
present only when fresh input and both cache counts were reported and their sum did not overflow.
When some counts are missing, the sum of the known input counts is only a lower bound, not an
exact context size.
An extra meter can reconcile final shared-budget totals after a later failure or helper work; its
last-request and context fields are unknown. On resume the latest request's usage can be known
while the tokens of the whole saved take remain unknown; the cost is that of the whole take. It is
calculated from the prices this build knows, and is not the provider's bill. Limits in the build can be
outdated, and these values don't guarantee that the next request will fit.

The final `result` reports success or failure. Tool result IDs match the
assistant's tool calls. Direction controls are JSON-escaped so viewing the output cannot apply
them to a terminal; their values are unchanged when parsed. Permission settings and optional
request limits still apply.

When a provider emits response fragments, the CLI can send an informational `system`/`notice`
such as `Model response for step 1 is arriving.` It contains no model text, reasoning or tool
input. The notice is sent at most once per model request, and the request may still fail. Some
providers buffer responses, so it can arrive late or not at all.

**Limits:** This version requires `-x`, `--stream-input` or `--live-input`; it does not support local swarms or
emit live token deltas. Responses are buffered and checked before they are written. For a new
take or unsaved run, final usage includes parent and helper requests; a token field is null if any
admitted request did not report it or its outcome is unknown. On a resumed take the token totals are null, because only
the cost of earlier requests is recorded; the cost is that of the whole take, or null when a part of it is not known. What
helpers cost in a take saved by a version that did not record it is missing there. Cost reservations are not actual charges. A line over 1 MiB or a queue of 32 lines that cannot drain
stops the turn; work already started may have taken effect.
A closed pipe stops the run; a reader that stops consuming output can leave it waiting on the
writer. When output cannot be written, the stream may end without a `result` line. Errors before
the stream is set up (including invalid arguments or provider configuration) may produce no JSON
lines; a saved take may already have been created. The stream can contain project files, take
metadata and tool output; common credential patterns are redacted but other private content may
remain. No failed or uncertain model request or tool call is retried automatically.

For structured prompts, `--stream-input` reads a bounded batch of `recode-line@v1` user messages
from standard input. It can be combined with JSON output:

```sh
printf '%s\n' '{"type":"user","message":{"content":"Explain this project"}}' |
  recode --no-save --stream-input --stream-json --model YOUR_ANTHROPIC_MODEL
```

**Input limits:** Input must end at EOF and contain at most 16 user messages and 256 KiB total,
including line endings. Each message must have one text block; blank lines are skipped. For more
than one message, delivery must be `line_up` (the default). Images, documents, control commands
and duplicate JSON keys are rejected. This is a queued batch, not an interactive input stream.
All input is validated before creating a take or contacting a provider; invalid input is reported
on stderr and may produce no JSON output. Messages then run in order and stop at the first failed
turn. Earlier turns may already have changed files, and are not rolled back. `--context-file`
applies to the first message only. `--stream-input` cannot be combined with `-x` or a local swarm.

For a live session that can receive messages without closing stdin, use `--live-input` with JSON output:

```sh
recode --no-save --live-input --stream-json --model YOUR_ANTHROPIC_MODEL
```

Send a text-only `user` JSON line as above. Its turn starts as soon as the line is complete. While
it runs, further text messages with `line_up` delivery (the default) join a queue of up to 16
messages. `system`/`pending` lines report its size. Send `{"type":"unsend","index":0}` to
remove the first queued message; the index is zero-based when the command is processed.

To steer the current turn, send a text message with `"delivery":"punch_in"` (or `"steer":true`).
It waits until the current model reply and **all** of its proposed tool calls have finished and
their results are recorded. The agent then appends the instruction before its next model request;
queued `line_up` messages still wait for the turn to finish. If the reply was already a final
answer and the turn has another request slot, steering starts a further request in that same turn.
The `user` line with `delivery` set to `punch_in` reports when the message was appended.

When a turn finishes, the next queued message runs. A `system`/`idle` line means the queue is
empty and the session is waiting for more input. Send `{"type":"shutdown"}` while idle to finish;
closing stdin lets the active turn and queued messages finish if no later choice needs an answer.
While a turn is active, `{"type":"cut"}` requests cancellation and discards queued messages.
`{"type":"stop_turn"}` does the same and keeps the session: the turn ends with `turn_finished` and
`stop_reason` `cancelled`, and the next message goes to the same conversation. The model then has what
it had said until then, a result for every tool call of its last reply, and a note that it was stopped.
`{"type":"reread_memory"}` while idle makes the agent read the list of the project's latest conversations
again, which is in its instructions and which it reads once when it starts.

To finish the current turn and then exit without waiting for stdin to close, send
`{"type":"shutdown_after_turn"}`. The session discards undelivered queued messages and reports
their count in a notice. It refuses further user messages but continues accepting answers and
`cut`. If the turn succeeds, it writes the result and exits; a failed or cut turn is reported as
an error. While idle, this command exits immediately.

When the agent needs a choice, it emits a `system`/`ask` line with `question.kind` set to
`choice` and an opaque `id`. Reply with `{"type":"answer","id":"<id from ask>","value":"SQLite"}`,
using an offered option exactly (after trimming whitespace) or another single-line answer when
`allow_other` is true. To dismiss it, send `dismissed: true` instead of `value`. An invalid value
or stale ID produces an
`input_error` and leaves the question open. A matching answer, cut or input EOF closes it with
`system`/`ask_closed`. Dismissal ends the turn without guessing and the session waits for the
next message, which the model reads as the answer; EOF stops the turn. Question IDs match
replies but are not authentication tokens.

With `--gate ask`, a permission question uses the same `ask` event, but `question.kind` is omitted
(or `permission` in compatible clients). Its detail includes the proposed tool name, call ID and
complete input. Review these before replying with `{"type":"answer","id":"<id from ask>","value":"Allow once"}`
or `"Deny"`. Only these exact options are accepted after trimming whitespace. Approval applies to
that one call, not later calls. Dismissal or EOF refuses the call; the agent may continue without
it. The live interface refuses to offer approval when the complete serialized review exceeds
16 KiB or contains recognized credentials or unsafe display characters.

**Live-input limits:** The entire session accepts at most 256 KiB of input, including controls
and line endings. `shutdown` during an active turn, `bounce`,
images and multiple text blocks are rejected with `input_error`; commands are evaluated
when processed. A turn can still succeed after a rejected line, so clients must inspect those
errors. Unlike the batch mode, live input is validated as it arrives; earlier turns may already
have changed files when a later line is rejected. Exceeding the byte limit or an input read error
reports an error and cancels the session. A cut can race with completion and does not roll back
file changes or prove that a provider did no work. A saved conversation goes on after a cut with
`--resume`. One-shot and queued JSON sessions cannot answer permission questions.
The process does not authenticate whoever controls its stdin; a client should render review text
as untrusted data. An approval covers the proposed input, not changes to files or the environment
while the person is reviewing it. The gate is not a sandbox, and a command or external tool may
have effects beyond those visible in its input. There are no live token deltas. The stdin reader
may remain blocked in a detached thread until the process exits. An open question has no timeout and can wait
until an answer, cut, input EOF or interruption. Common credential patterns in choice answers are
redacted before model use or storage; other private information may remain.

**Stop-turn limits:** `stop_turn` does not roll back file changes, and what the stopped request cost
is not known. Of a reply that was cut off the text is kept, and only with `--partial-messages`;
thinking and tool calls the model was still writing are dropped. A command that was stopped may have
done part of its work; its result says so and holds its output until then. The outcome of a stopped
call to an MCP server is unknown, and its result says that. A stop that arrives while the session is
busy between turns, as during `/handoff`, is read after that and stops nothing.

**Shutdown-after-turn limits:** This command does not cancel the active request or tools, and the
turn can issue further model requests and tool calls before it ends. A question can still wait for
an answer; input EOF leaves it unavailable as usual. A steering message already selected for
delivery cannot be recalled by this command. Input processing can race with a turn ending, so only
messages still queued when the shutdown command is processed are discarded. The notice confirms
that the command was processed, not that the turn succeeded. The new `ShutdownAfterTurn` variants
of `recode_core::AgentCommand` and `recode_line::InMessage` require exhaustive Rust matches to be
updated.

**Steering limits:** Steering does not cancel model requests or tool calls already in progress; use
`stop_turn` or `cut` to request cancellation. A waiting choice or permission question still needs an answer. At
most 16 queued messages are accepted; `unsend` works until a message is selected for delivery.
If a turn fails or is cut, queued messages are discarded. Input processing can race with the end of
a turn; a message processed after it ends starts a new turn. If a final answer uses the turn's last
request slot, remaining messages stay queued for a new turn. Steering can require additional paid
model requests. Shared request, output or cost limits may stop a request after its steering message
was recorded, leaving the saved turn failed; review it before starting again. The agent's Rust
`TurnObservation` enum has a new `SteeringMessage` variant, so callers with exhaustive matches
must handle it. Its steering callback must return promptly with the next queued message or `None`;
the agent may poll it repeatedly at a boundary, with a maximum of 16 messages and 256 KiB there.
Empty or oversized callback input stops the turn.

### Python live-session example

After building `recode`, try the included client without an AI account:

```sh
python3 examples/live_session.py --recode target/debug/recode \
  --mock examples/mock-ask-choice.json "Help me choose a database"
```

The mock asks a fixed question; enter `1` or `2`, or type another answer when offered. The client
starts one `--no-save` session with `--gate ask`, displays each question and its review details,
and shuts down when the turn becomes idle. Permission questions require selecting **Allow once**
or **Deny**; blank input or EOF dismisses the question. It does not choose for you. Use `--project`
to select another working directory. For a real Anthropic model, replace `--mock ...` with
`--model YOUR_ANTHROPIC_MODEL` and configure the provider credentials as usual.

**Example limits:** This is a small one-prompt terminal example, not a complete SDK or a remote
control service. It inherits the user's environment and the child process's stderr, displays
model and review text, and cannot identify every secret; do not type secrets into answers. It
escapes terminal control and direction characters, accepts lines up to 1 MiB, allows at most
10,000 events and sends at most 256 KiB of input. It does not support nested agents or other
question types, and it does not impose a model or question timeout. If the example is interrupted
or the stream fails, it attempts to cut the turn and may terminate the child; inspect any changes
before continuing. User-configured gate rules can allow calls without a question; the gate is not
an OS sandbox.

### Interactive live console example

The separate Unix console lets you type new instructions while a session is running:

```sh
python3 examples/live_console.py --recode target/debug/recode \
  --mock examples/mock-ask-choice.json "Help me choose a database"
```

When the mock asks its question, type `/answer 1` or `/answer 2`; use `/dismiss` to decline.
For a real Anthropic model, replace `--mock ...` with `--model YOUR_ANTHROPIC_MODEL` and set
your provider credentials. For OpenAI, use `--provider openai --model YOUR_OPENAI_MODEL` and
set its credentials. Use `--project PATH` to choose a project.

Add `--delegate-edit --max-requests 5` to allow the agent to request an editable helper. The
console uses `--gate ask`; review the permission details and use the displayed answer number to
approve or deny the helper. Its result is an untrusted, bounded diff preview. The helper does not
apply its edits to the source, though the parent agent can make later changes under its own gate.
Add `--delegate-edit-parallel` as well to allow a batch of two or three helpers; use a request
limit large enough for the helpers and parent. See [Editable helper proposals](#editable-helper-proposals)
and [Parallel editable helper proposals](#parallel-editable-helper-proposals) for the limits.

| Input | What it does |
| --- | --- |
| Text or `/queue TEXT` | Queue a new turn. |
| `/steer TEXT` | Add an instruction after the active model reply and its tool results. |
| `/unsend N` | Remove the queued message at zero-based index `N`, if it is still waiting. |
| `/answer N`, `/answer TEXT`, `/dismiss` | Answer the displayed question or decline it. Text answers work only when a choice offers them; permission questions require a displayed number. |
| `/proposal` | Show the latest editable helper proposal's counts, model requests, reported usage, and snapshot omissions. |
| `/proposal paths`, `/proposal diff [PAGE]`, `/proposal summary [PAGE]` | Review its returned paths, diff, or summary. Pages start at 1. |
| `/proposal source` | Show the latest proposal's reported source comparison for listed changed paths. |
| `/proposal list`, `/proposal select N` | List the latest parallel batch and select one proposal for review. |
| `/proposal compare` | Compare the latest batch's reported changes, omissions, usage, and listed overlaps. |
| `/proposal overlaps` | Show exact paths touched by more than one helper in the latest parallel batch. |
| `/proposal clear` | Remove the latest proposal from console memory. |
| `/cut` | Request cancellation of the current turn. |
| `/finish` | Discard queued messages and finish the current turn before exiting. Answers and cut remain available. |
| `/quit` | Use the older shutdown command while idle. |
| `/help` | Show these controls. |

Plain text is always a queued message, even when a question is open. Use `/answer` or `/dismiss`
to respond to that question. The console shows when input is rejected; a rejected answer can be
retried when the server identifies its line. Closing the console's stdin closes the child's input:
the active turn and queued messages may finish, but an unanswered question becomes unavailable.
The selected binary must support steering and `shutdown_after_turn` for `/steer` and `/finish`;
check `recode capabilities` if either is rejected. `/quit` remains available when idle.

The proposal commands read only the last completed editable-helper result or batch held by this
console; they do not send a message to the agent or apply a change. A later result replaces it, a
failed helper clears it, and it is lost when the console exits. The displayed pages cover the
bounded result received by the console, not content the helper omitted or redacted. Review against
the current source: the report is untrusted and the source may have changed since the copy was made.

**Console limits:** This is an example, not a full terminal UI, SDK, sandbox or remote service. It
starts `--no-save --gate ask`, inherits the user's environment and the child's stderr, and does not
authenticate its input. Review permission details before answering; user-configured rules may allow
calls without asking. `/finish` does not cancel running work and can permit more model calls and
tool effects. The console does not stream model token deltas or redraw a partially typed line when
output arrives. It escapes control and direction characters other than line breaks and tabs, but
displayed content may still be sensitive; avoid putting secrets in prompts or answers because
redaction is incomplete. It accepts input lines up
to 16 KiB, a total of 256 KiB sent to the child, output lines up to 1 MiB,
and 10,000 output events. It needs Unix file descriptors, supports one open question and no nested
agent streams, and has no model or question timeout. On interruption or malformed output, it tries
to cut and may terminate the child; review any changes before continuing.

For a small independent consumer, pipe the stream to the included Python 3 example. In Bash,
enable `pipefail` so the pipeline also reports a producer failure:

```bash
set -o pipefail
recode --no-save --stream-json --model YOUR_ANTHROPIC_MODEL -x "Explain this project" |
  python3 /path/to/Recodeing/examples/consume_recode_json.py
```

It writes a `recode-line-client-summary@v1` object with counts and status, without echoing prompt,
project or model text. It checks the initial and final lines, session consistency and tool-call
IDs, and fails if the stream ends early. Its exit code is 0 for success, 1 for an execution
failure or rejected input, and 2 for invalid input or a configuration failure.

**Consumer limits:** This example handles one session from the current CLI, not nested agents or
all possible protocol extensions. It accepts lines up to 1 MiB, IDs up to 256 UTF-8 bytes and
at most 10,000 pending tool calls. It does not validate every protocol field. Unknown error
subtypes are reported as `other_error`; the original stream can still contain private content.

Find saved conversations locally without calling a model:

```sh
recode --search-takes 'retry repo:my-project'
recode --search-takes '"timeout" after:7d'
```

The search uses indexed conversation text and titles, plus filters such as `repo:`, `dir:`,
`after:`, `before:`, `state:`, `tag:`, and `shelved:`. Dates without a time zone use UTC. Use
`shelved:yes` or `held:yes` to find conversations hidden from the default search. Results show
IDs, titles when present, and sanitized metadata; use `--export-take ID` to read the text. Name
or rename a saved conversation locally, using its full ID or a unique prefix:

```sh
recode --rename-take TAKE_ID --title "Swarm reliability"
```

Titles must be a nonblank single line of at most 256 UTF-8 bytes. Known credential patterns are
redacted before the title is stored, but redaction cannot recognize every secret. Titles may
contain private information and appear in list and search results. Very long existing titles are
omitted from listings. A rename replaces the previous title and does not detect simultaneous
renames by another process. Existing conversations are not automatically given a title; list and
search show them as `untitled` until you name them.

**Search limits:** Queries are limited to 8,192 UTF-8 bytes and 64 words, phrases and list
filters; results are capped at 50. Only indexed text is searchable, and `--no-save` conversations
are not stored. Search is token-based, not substring matching; scripts without spaces may not
match individual words. Snippets are not shown. Project paths, titles, and other private metadata may
still appear despite redaction. The database is opened normally and may be migrated, but search
does not recover interrupted takes. Search queries and titles are ordinary command-line arguments
and may be visible in shell history or process listings.

To help prepare a handoff, `recode --export-take TAKE_ID > conversation.md` prints a readable
Markdown transcript of the saved conversation's user and assistant text. It runs locally without
calling a model. You can also use a unique take ID prefix from `--list-takes`.

**Export limits:** This is a reading aid, not a generated summary or an importable backup. It
omits tool inputs and results, reasoning, guidance, and attachments; inspect the project and
original conversation when those details matter. An active or interrupted take may be incomplete.
The transcript can contain private project details: it redacts common credential patterns, but
redaction cannot recognize every secret. Review it before sharing. Exporting loads the saved
conversation in memory, and messages may contain Markdown that imitates transcript headings.

### Manually compact a saved conversation

For a long conversation, review the transcript and any relevant project or tool evidence, then
write your own summary in a UTF-8 file inside the same project. Review the report before applying
the summary with its `review_id`:

```sh
recode --export-take TAKE_ID > conversation.md
# Write and check summary.md yourself.
recode compact inspect TAKE_ID --summary-file summary.md
recode compact apply TAKE_ID --summary-file summary.md --review-id REVIEW_ID
recode --resume TAKE_ID -x "Continue"
```

Inspect and apply work locally without calling a model. Apply appends the summary and copies the effective
guidance into the future model context; the original messages remain in the saved history. The
command refuses active work, a tool call that has no answer yet, missing initial guidance, and a conversation
that changes after review. It does not recover or retry interrupted work automatically. The
summary is untrusted background and may be incomplete or wrong; the review does not inspect the
whole conversation or establish the summary's quality. Export also omits tool inputs and results,
reasoning, guidance and attachments, so check those separately when needed. No token savings are
measured, and a later model request can still exceed its context window. These commands never run
by themselves. What Recodeing does by itself when a conversation gets long is under
[Compaction](MEMORY_AND_VAULT.md#compaction).

**Review and file limits:** These commands are available on Unix. The summary must be a nonempty,
project-relative regular UTF-8 file, at most 64 KiB both as read and after encoding. Parent
traversal, symlinks and hard links in the selected file path are refused. Effective guidance is
limited to eight messages and 256 KiB of stored JSON; recognized credentials in guidance cause
the operation to stop. Recognized credentials in the summary are redacted before the review and
storage, but other private text may remain. The review is limited to 512 KiB before display and
the displayed report to 1 MiB.

The review ID binds the canonical project path, take ID, observed revision counters, effective
guidance and redacted summary. It does not bind raw file bytes, the summary file path, the full
history, or filesystem identity; it is not authentication. Two credentials that redact the same
way can produce the same ID. The project path check is not authentication either. Ancestor
symlinks, mount changes and file changes during the initial read are not prevented. SQLite I/O is
not bounded by these limits, and opening the database may migrate it. If output fails after an
apply, the operation may already have committed; inspect the conversation before trying again.

#### Read a long context in pages

When the current context is too large for a single draft, inspect it offline in pages. Each report
has a `next_cursor`; pass it to the next call until it is `null`. Keep the report's
`context_revision_id` and use it when inspecting the summary you wrote from those pages:

```sh
recode compact page TAKE_ID --limit 16 > page-1.json
# Read page-1.json and copy next_cursor; repeat until next_cursor is null.
recode compact page TAKE_ID --cursor CURSOR --limit 16 > page-2.json
# Write summary.md after reviewing the pages and relevant original evidence.
recode compact inspect TAKE_ID --summary-file summary.md --context-revision-id CONTEXT_REVISION_ID
# Review that report, then apply its review_id as shown above.
```

Pages follow effective model-context order: after an earlier compaction the latest summary comes
first, even when retained messages have lower sequence numbers. `offset` and `scanned_messages`
describe positions in that order. Guidance, reasoning, attachments and provider-specific blocks
are omitted; tool inputs and text results are included after redaction. An empty projected page
can still have a next cursor. A changed conversation makes a prior cursor or context revision ID
fail, so start the review again.

The report's `source` field is redacted serialized text, not a decoded JSON object. Redaction can
make two different field names identical, so treat it as text; parsing it as a JSON map can lose
values. The outer report remains valid JSON and is safe to view as JSON in a terminal.

**Page limits:** Pages default to 16 and allow at most 32 stored messages and 256 KiB of complete
stored JSON. The redacted encoded page is capped at 512 KiB and displayed JSON at 1 MiB; the
cursor is capped at 1,024 bytes. If a single message cannot fit, paging stops without skipping it.
A smaller `--limit` can help when a multi-message encoded page is too large. Pages cover only the
current effective context, not necessarily the entire stored history, and omitted blocks can hold
important evidence. The cursor and revision ID are not authentication or proof that every page
was read or accurately summarized. Path equality is not authentication. Opening the database may
migrate it; SQLite I/O is not bounded by the page limits. Redaction can miss private information,
so treat page files as private. Paging does not call a model or automatically make a summary.

#### Draft from pages with a model

For a context too large for one draft, you can first inspect an offline plan, then ask a model to
summarize bounded pages and merge the results. The plan shows the call count and requested output
token caps; it does not call a model or estimate cost. Supply a maximum request count that includes
the final merge. The optional plan ID binds the later draft to the planned inputs and page layout:

```sh
recode compact plan-paged TAKE_ID --context-revision-id CONTEXT_REVISION_ID > plan.json
# Read plan.json and copy its plan_id; choose a limit at least as large as planned_requests.
recode compact draft-paged TAKE_ID --provider openai --model YOUR_OPENAI_MODEL --max-requests 20 --plan-id PLAN_ID > paged-draft.json
# Review paged-draft.json, its page summaries, and the original evidence.
python3 -c 'import json, sys; sys.stdout.write(json.load(sys.stdin)["review"]["summary"])' < paged-draft.json > summary.md
# Copy review.review_id from paged-draft.json after review.
recode compact apply TAKE_ID --summary-file summary.md --review-id REVIEW_ID
```

The plan reports page offsets, omission counts, which pages need model calls, their encoded prompt
sizes, the system instructions, total call count and requested output-token caps. It does not show
the source text; use `compact page` to review that separately. Supplying `--plan-id` is optional. When supplied, a
mismatch stops the draft before provider setup. The draft report always includes the computed
plan ID and says whether one was supplied; that does not prove a person reviewed it.

The draft command checks the complete page plan before setting up the provider. If it needs more than
the supplied request limit, it stops and reports the required number without calling a model.
Pages with no supported text or tool data are recorded but do not consume a model request. The
report includes each page summary and omission counts, the merged draft, its review ID, request
count, requested output-token caps and observed usage. The draft does not change the conversation. Its context revision ID
is checked before each stage and after the merge; a concurrent change discards the draft.

**Paged draft limits:** This explicitly sends redacted conversation text, tool inputs and text
results to the chosen provider, and multiple requests can incur charges. Redaction cannot detect
every secret. The model gets no tools, but it can follow malicious source text or invent or omit
details; errors in page summaries can carry into the merge. Review the pages, the draft and
original evidence. Guidance, reasoning, attachments and provider-specific blocks are omitted,
although visible text can quote them. The source revision ID is optional and binds counters and
project path, not authenticated source contents or proof of human review.

The limit is 32 pages, each with at most 32 messages and 256 KiB of complete stored JSON: at most
1,024 messages, and fewer when the byte limit is reached. An oversized message is not skipped.
The default page size is 32 and `--page-size` can lower it; use
the same size as offline page inspection to make the page offsets easier to compare.
Each encoded page prompt is capped at 512 KiB and their total at 8 MiB. Each page summary is
capped at 8 KiB encoded, the merge prompt at 1 MiB, and the final report at 2 MiB. The command
requests at most 1,024 output tokens per page and 4,096 for the merge; provider behavior and
actual charges can differ. `--max-requests` must be between 2 and 33. Usage fields are unknown
if any request omitted them or their sum overflowed; actual cost is unknown. The requests are
not recorded in the take's run journal. Failed or interrupted calls may have incurred charges,
and unknown outcomes are not automatically retried. No partial draft is saved for resume.
If the provider reports a different model, the draft stops; an adapter may also report a differing
alias as a model change. The request can still incur charges.
SQLite and provider internals are not bounded by these limits. Mock tests do not establish real
provider behavior or summary quality.

**Plan limits:** The plan ID binds the redacted application-level page prompts, page boundaries,
system instructions, planned call count, requested output-token caps, project path, take and
revision. It does not bind the chosen provider or model, the user-supplied maximum request count,
generated page summaries sent to the merge request, raw credential values, filesystem identity,
or actual cost. It is not authentication or proof of human review. Different
recognized credentials that redact identically can produce the same ID. Plan identity data is
capped at 10 MiB before hashing and the displayed report at 256 KiB. The report can include private
paths and metadata. Planning opens the database normally and may migrate it, but calls no model.

#### Draft a summary with a model

You can first inspect the redacted application-level input offline, then bind the draft request to
that source report. Review the draft separately before applying it:

```sh
recode compact source TAKE_ID > source.json
# Read source.json and copy its source_review_id.
recode compact draft TAKE_ID --provider openai --model YOUR_OPENAI_MODEL --source-review-id SOURCE_REVIEW_ID > draft.json
# Read draft.json and compare the proposed summary with the original evidence.
python3 -c 'import json, sys; sys.stdout.write(json.load(sys.stdin)["review"]["summary"])' < draft.json > summary.md
# Copy review.review_id from draft.json after review.
recode compact apply TAKE_ID --summary-file summary.md --review-id REVIEW_ID
```

The source report shows the system instruction and the redacted conversation prompt, including
tool inputs and text results, without calling a model. `--source-review-id` is optional; when
supplied, a mismatch stops the draft before provider setup. The draft report always contains the
source ID and says whether it was supplied, which does not prove a person reviewed it. Source and
draft review IDs serve different purposes: the source ID binds what is sent, and the draft's
`review.review_id` binds the summary that can be applied.

The summary file must contain exactly the draft's `review.summary` for that ID to match. If you
edit it, review it again with `compact inspect` and use the new ID. If the conversation changes
during generation, the command discards the draft. A change afterward makes its ID invalid on
apply. Models can omit or invent details, so compare the draft with the history and other evidence.

**Draft limits:** This explicitly sends conversation text, tool inputs and text tool results to
the selected provider and can incur charges. Recognized credentials are redacted first, but other
private information may still be sent. The command offers no tools and refuses a tool request or
incomplete model reply. It also stops if the provider reports a different model, including an alias
the adapter treats as different; the request can still incur charges. Guidance records, reasoning blocks, attachments and provider-specific
blocks are omitted and counted in the report; text and tool data can still quote them. A previous
compaction's summary stands in for the earlier model context. The model is instructed to treat all
source content as untrusted, but it may still follow malicious text. The JSON report contains the
draft, effective guidance, project path, usage when reported, and redaction and omission flags; it
can contain private information and should be handled accordingly.

The complete effective context must fit 512 messages and 2 MiB of stored JSON, and the redacted
prompt must fit 1 MiB; otherwise the command stops rather than silently truncating it. It requests
at most 4,096 output tokens and limits received events, but a provider can use or bill differently;
actual cost is unknown. Provider internals and SQLite I/O are not bounded by these limits. The
request is not recorded in the take's run journal. A failed or interrupted request may have incurred
charges, and the command does not automatically retry an unknown outcome. Its review ID and
same-project check have the authentication limits described above. Real providers and model quality
have not been verified by the local mock tests.

**Source review limits:** The source ID binds the redacted application-level system instruction,
prompt, project path, take ID, revision and omission flags. It does not bind the chosen provider
or model, provider-side transformations, raw credential values, or filesystem identity, and it
is not authentication. Different recognized credentials that redact identically can produce the
same ID. Source review opens the database normally and may migrate it; it never calls a model.
The review is capped at 2 MiB before display and 4 MiB for the displayed JSON. `source.json` can
contain private project data even after redaction; review and handle it accordingly.

After reviewing the transcript, you can write your own brief summary and start a fresh normal
conversation with it:

```sh
recode --context-file summary.md -x "Continue the work"
```

**Context file limits:** The file is added to the first prompt and remains in the conversation
history sent on later model requests. It is saved with that conversation unless `--no-save` is
used. It must be a regular UTF-8 file of at most 256 KiB, and a large file uses more input tokens.
The agent redacts common credential patterns but cannot recognize every secret; review the file
before sending it to your provider. File contents are treated as untrusted data, though the model
may still misinterpret them. This starts a new conversation and cannot be combined with `--resume`.
No summary is generated or linked to the original take. `--context-file` also works with `--swarm`;
in that case the encoded context and prompt together must fit the swarm's 16 KiB task limit, and
the task is sent to each role.

### Conversation handoff

To carry recent text from a named saved conversation into a new conversation in the same project:

```sh
recode --context-take TAKE_ID --gate ask -x "Continue the work"
```

Use a full ID or unique prefix from `--search-takes` or `--list-takes`. The CLI checks the saved
project path against the current canonical project path, then adds a `recode-take-context@v1`
snapshot to the first prompt as untrusted background. It reports when older messages were omitted.
The snapshot contains user and assistant text, plus any saved summary text, in chronological order.
It also works with `--swarm`, where every role receives that background.

**Handoff limits:** The CLI reads a contiguous suffix of at most 64 stored messages and 256 KiB
of their complete serialized JSON; it also limits the encoded prompt background to 256 KiB. Tool
calls and results, reasoning, guidance and attachments are omitted from the snapshot, but count
toward the stored-message limits. If the latest message cannot fit, or the selected window has no
user or assistant text, the command stops. A truncated or active conversation can omit important
decisions or results. No summary is generated, and the new conversation is not a continuation of
the original provider's signed history. The project-path check is not authentication or a check of
filesystem identity. The source database is opened normally and may be migrated; SQLite's own
memory use and filesystem I/O are not bounded by the message limits. The snapshot can contain
private text that the redactor does not recognize and will be sent to the chosen model and, unless
`--no-save` is used, saved with the new take. Review the source with `--export-take` first when
appropriate. In a swarm, the encoded background and prompt together must fit its 16 KiB task
limit; an oversized handoff stops before a swarm workspace or take is created. This starts new
work and cannot be combined with `--resume` or `--context-file`.

### Agent history search

To let a normal conversation search saved work in the current project, opt in when starting it:

```sh
recode --allow-history-search --gate ask -x "Find earlier work on retry handling"
```

The agent can call `find_takes` for words or quoted phrases and receives matching take IDs and
bounded previews of indexed text. The current take, other project paths, shelved or held takes,
helper overdubs, and index rows belonging to guidance or tool results are excluded. You can use
an ID with `--context-take` in a new conversation
for a larger text snapshot. Search is available on resumed conversations when the flag is supplied
again; `--no-save` can be used to avoid saving the new conversation.

**History search limits:** The flag authorizes the agent to read matching indexed text, which can
be sent to the provider and saved in the current take. The gate evaluates the tool as read-only
without the database path in its read facts; the flag authorizes this separate scoped access, and
`--gate ask` does not normally prompt for a read. The database must already exist and is opened
normally, so it may be migrated even with `--no-save`. Queries are at most 512 UTF-8 bytes and
64 terms, may not change the default search filters, and return at most ten matches. A full indexed
document is loaded only if it is at most 16 KiB, redacted, and then shortened to a 2 KiB preview; larger
documents are omitted and the result reports it. A preview is not a complete conversation or a
verified summary. Search covers indexed text only, and can miss relevant work. A custom index
entry may contain different text from its associated message; row filtering does not authenticate
its contents. Recognized
credential patterns are redacted, but other private information can remain. The current project
path must be UTF-8; exact stored path equality is not authentication or proof of filesystem
identity. Ranking uses the database-wide full-text index, and database work and SQLite memory are
not bounded by the result limits. An
in-progress SQLite search is not interrupted and can delay cancellation until it returns. This
opt-in is unavailable to swarm roles.

### Agent history reading

To let the agent read bounded pages of visible saved conversations as well as search previews,
enable both permissions:

```sh
recode --allow-history-search --allow-history-read --gate ask \
  -x "Find the earlier retry work and explain what changed"
```

The agent can call `playback_take` with a full take ID. It starts at sequence zero by default;
the result provides `next_after_seq` and `has_more` so the agent can request another page. A
`message_seq` from a search result can be used to start just before the matching message. Each
page contains redacted user and assistant text and saved summary text as untrusted data. Guidance
records, tool input and result blocks, reasoning blocks and attachments are omitted, though visible
text may quote them.

**History reading limits:** This is a separate opt-in because reading pages can send more private
content to the model than searching previews. The gate treats it as read-only without a database
path in its read facts; `--gate ask` does not normally prompt for each read. The current take,
other stored project paths, shelved or held takes, and helper overdubs are unavailable. Each page
examines at most 16 stored messages (eight by default), 64 KiB of complete stored JSON and 64 KiB
of encoded tool-result JSON before protocol wrapping. Skipped message kinds count toward the page
limit and advance the cursor, so a page may contain no visible text even when more records remain.
A message that cannot fit is not
silently skipped; an oversized encoded page is refused. Repeated calls can expose multiple pages
and consume additional model context and requests. The database read checks visibility and loads
the page in one transaction, but a take can change after that snapshot and may be incomplete.
The project-path check is not authentication. Redaction cannot detect every secret. The existing
database can be migrated even with `--no-save`, and SQLite work and memory are not bounded by the
page limits. Cancellation waits for an in-progress read to return. The flags must be supplied
again on resume and are unavailable to swarm roles.

### Ending a run

In a normal terminal session or swarm run, Ctrl-C requests cancellation of active model calls and
commands and waits for running command process groups to stop before exiting. A request may already
have reached the provider, and a command may already have changed files; no action is retried or
rolled back. Interrupted swarm work stays in its workspace; use `--swarm-inspect` to see whether a
phase has an unknown outcome. File operations and snapshot copies in progress are allowed to finish,
and descendants that leave a command's process group may survive. With the opt-in `batch_read`
tool, the coordinator finishes its wait; a worker read that timed out may still be running. Ctrl-C
at an idle prompt exits. At an approval prompt it exits before that tool starts; review earlier
changes. Worktree tasks (`--worktree-task`) stop in the same way: what each one had changed stays on its
branch, no further task starts, and nothing more is merged. This handling is not yet wired to evaluation,
standalone worker batches, or swarm plan/apply commands: these end at once, and a hook or check that runs
then goes on. A swarm stopped this way is not resumed. A conversation goes on with your next message, or with
`--resume`.

A run that is asked to end in another way does the same: when its terminal is closed, and at `SIGTERM`, which `kill`,
a service manager and a cancelled job send. It then ends with exit code 129 or 143. If its work is not over after four
seconds, it stops what still runs, its MCP servers and a `git push` too, and ends. `recode ci fix` ends its repair in the
same way, after six seconds at the latest, and begins no commit and no push then. `recode acp` stops what it runs and ends with exit code 0. So does
`recode dashboard`, which gives up its port first, and is gone after 20 seconds at the latest. A run started with
`nohup` goes on when the terminal is closed. Nothing can be stopped when `recode` itself is killed with `SIGKILL`.
A `recode` that a command of another one's model started has two seconds: if its own command does not listen to
`SIGTERM`, that one goes on.

Checks, hooks, helpers, threads and shell lines are stopped together with what they started: when their time is up,
when you stop them, and when Recodeing ends. They are asked first and have five seconds to put their things in order,
or four when a run was asked to end. What they had started and left running when they ended by themselves goes on. A
check of `--until`, a thread, a swarm, a pin or an automation has not ended while something it started still holds its
output open.
They run in a process group of their own, so they cannot ask you anything in the terminal, and Ctrl-C there reaches
Recodeing, which stops them.

## Inspect MCP configuration

`recode mcp list` prints a `recode-mcp-inventory@v1` JSON report for servers in the user and
current project's settings. It reads stored project approvals, but does not launch a process,
contact a server or read the real values named by server environment references. A server is
marked `project` if any part of its merged definition came from the project.

`preflight` is `disabled`, `stopped`, `awaiting-approval`, or `failed`. `stopped` means the
definition passed this offline preflight and, for project servers, has a matching stored approval;
it does not mean the server was contacted, project trust was checked, or the server is ready.
`error_code` gives a reason when known.
`fingerprint_available` means the configured definition could be fingerprinted, not that the
server is safe. The `servers_started` and `agent_integration` fields are always false for this
offline inspection command; a separate conversation can use explicitly selected personal or
approved project servers.

Each `servers` entry includes `name`, `name_redacted`, `origin` (`user` or `project`), `transport` (`stdio`,
`http`, or null), `deferred`, `preflight`, `error_code`, and `fingerprint_available`. The top
level also has `format`, `environment_values_checked`, `servers_started`, and `agent_integration`.

To review a particular definition, run `recode mcp inspect NAME` from the intended project.
Its `recode-mcp-inspection@v1` report includes the configured command, arguments, URL,
environment and header expressions, tool filter, project root, preflight status, fingerprint and
`review_id`. It does not expand environment references. The review ID binds the project path and
server name to the fingerprint; it is not an authentication or an approval.

After checking the project, definition and limits, a person can record project-server approval:

```sh
recode mcp approve NAME --review-id REVIEW_ID_FROM_INSPECTION
```

The command refuses a changed definition, a different project, a disabled or invalid server, and
an unreadable approvals file. It writes a local approval and prints `recode-mcp-approval-result@v1`;
it does not start or contact the server. Personal servers from the user settings do not use
project approval. Approvals are stored in `~/.local/share/recode/mcp-approvals.json`, or under
`RECODE_HOME/data` when that override is set. Use `recode mcp list` to check the preflight state.

`recode mcp revoke NAME` removes a stored approval for the current project, including one for a
server no longer configured. It reports whether an approval was removed. It does not stop a server
already running in another process. The library checks project approval before later tool, resource
and prompt requests, but an already-dispatched request can still finish and background tool-list
refreshes can continue until the server is stopped.

### Trust project MCP settings

Project MCP trust is a separate decision from approval of each server. Inspect its scope and
current state without loading project settings or starting servers:

```sh
recode mcp project-trust inspect
```

To record that MCP-only trust, use the inspection's `review_id`:

```sh
recode mcp project-trust grant --review-id REVIEW_ID_FROM_INSPECTION
```

The ID binds the canonical project root and its observed directory device and inode. A changed
directory invalidates the review and requires a new inspection. MCP trust does not approve any MCP
server or trust the project's other settings; the settings file has its own review ID, below.
Each project server still needs its own definition-bound approval. Recording trust and approval
does not start it.

From the project root, inspect and approve the server separately, then explicitly select it:

```sh
recode mcp inspect NAME
recode mcp approve NAME --review-id SERVER_REVIEW_ID_FROM_INSPECTION
recode --project-mcp-server NAME --gate workspace
```

The CLI checks project MCP trust before loading project settings for this option, and requires
the selected definition to originate in project settings. It checks every selection before
starting any of them. Repeat `--project-mcp-server NAME` to select up to eight servers; personal
and project server flags cannot be mixed in one conversation. The CLI rechecks trust and each
server's approval before offering or calling its tools. The explicit offline inspection commands
read settings for review without requiring a trust grant. MCP trust applies only to MCP: hooks
and the other settings listed below need [settings trust](#trust-a-projects-settings-file), and
model connections and pedals are never taken from a project file.

`recode mcp project-trust revoke` removes the MCP trust record, the settings trust record and
trust in every [project file](#trust-a-projects-toolbox-scripts-and-sandbox-presets). Revocation does not stop an
existing process or undo work already sent, and background tool-list refreshes can continue until
the server stops. Checks can race with directory replacement, server startup, or dispatch.
Filesystems can reuse directory identities; the ID does not bind directory contents. Project MCP
trust currently supports Unix only.

The trust file is `~/.local/share/recode/mcp-project-trust.json` (or under `RECODE_HOME/data`).
It has the same file size, symlink and uncoordinated-writer limits as MCP approvals and is not
authenticated against other code running as the same user. If command output fails after a write,
inspect the recorded state before trying again.

**MCP limits:** The commands accept at most 256 servers and server names up to 256
UTF-8 bytes. It stops if settings cannot be read or have warnings, rather than silently omitting
them. It validates environment references with placeholders, so it cannot say whether the real
variables exist or whether a connection will succeed. Server names are redacted for common
credential patterns and direction controls are escaped; other private information may remain.
A redacted name is a display value and may not uniquely identify its server.
The report is a snapshot; settings or approvals can change after it is made.
Inspection output may contain private paths and other configuration details. It refuses to display
or fingerprint recognized credentials, including literal values under sensitive environment and
header names, but its detector cannot recognize every secret. An inspection report is capped at
256 KiB; review it before sharing.
Stored version 1 approvals do not match the newer fingerprint and require renewed approval.
Review, approval and revocation require a UTF-8 project path and server name with no recognized
credentials. They do not bind
program contents, files read by a server or the values behind environment references; those can
change after review. The local approvals file does not coordinate concurrent writers, which can
lose one another's updates. A write is refused if the existing approval data contains recognized
credential-like text. The approval file must be a regular file, not a symlink, and at most 4 MiB.
If approval or revocation output fails after the write, inspect the recorded
state before trying again. The library is available to developers with its own
[limits](../crates/recode-mcp/src/INTERFACE.md#limits).

### A settings file that cannot be used

Your spend ceiling, rules and hooks are in `settings.json`, so a run does not go on without a file that is there. When
yours or the project's is not valid JSON, is not an object, is larger than 1 MiB or cannot be read, `recode` names the
file, the line and the reason, and ends before anything is sent (`settings_parse_error`, `settings_not_object`,
`settings_too_large`, `settings_unreadable`). `recode bench`, `recode proof` and an editor's session do the same. The
dashboard starts, asks before every change, and says why when it starts and in the gate editor; a run from it stops as
above. No file at all, and an empty one, are fine.

A setting that no version knows, such as `limts`, is ignored. The start of a run names it with its line, up to five of
them.

### Trust a project's settings file

Every setting with its default, and every `RECODE_*` environment variable, is in [Settings](SETTINGS.md).

A project's `.recode/settings.json` can set anything your own settings file can, but some keys
take effect only once you trust that exact file. Until then your own value is used and every run
prints one notice naming what was held back and how to trust it; the dashboard's gate editor
shows the same notice. Read the file first, then:

```sh
recode mcp project-trust inspect
recode mcp project-trust grant --settings-review-id SETTINGS_REVIEW_ID
```

The inspection's `settings_review_id` binds the project directory and the SHA-256 of the file's
bytes; it is `null` when there is no file, and `settings_status` is `no_file`, `unreadable`,
`untrusted` or `trusted` (after a grant or revoke, also `already_trusted` or `revoked`). Settings
trust and MCP trust are separate: `--settings-review-id` alone does not need or give MCP trust,
and `--review-id` alone does not trust the settings file. Give both to record both; every ID given
is checked before anything is written. Any later change to the file needs a new inspection and
grant. Trust is stored as a `project-settings` entry in the project trust file above. If that
file cannot be read, the settings are treated as untrusted and the notice gives the error code.

The dashboard's gate editor (`GET /api/gate/config`) returns the project file's own hooks and
rules, `settings_trust` (`state`, `held_back`, `notice`) and `settings_digest`, the SHA-256 of
the file. A save (`POST /api/gate/config`) that would add a hook or an `allow` or `delegate` rule
to a file that is not trusted is refused with status 409 and `needs_acknowledgement: true`, and
writes nothing. The editor then asks, listing what waits for trust, and sends the save again with
`acknowledge_untrusted: true` and the `settings_digest` it was shown; the server records trust
for the saved file only when that digest matches the file as it is. A save to a file already
trusted, or in a project with no settings file, needs the matching digest and no
acknowledgement. Each response carries the new `settings_digest`.

What an untrusted project file can do, key by key (`recode capabilities` lists the same under
`project_settings.untrusted_treatment`):

| Keys | Untrusted project file |
| --- | --- |
| `routing.connections`, `ui.verify_command`, `ui.external_cli_worker`, `ui.escalation_provider`, `ui.escalation_model`, `gate.mode`, `booth.mode`, `debugger`, `pedals` | Never applied, trusted or not. Pedals see and can change every tool call, so they load only from your own settings, never from a folder the model can write. |
| `gate.hooks`, `gate.unguarded_files`, `booth.writable`, `booth.env_allow`, `tools.enable`, `web.search_key_env`, `web.search_url`, `tape.hmac_key_env`, `ui.subagent_provider`, `ui.subagent_model`, `ui.verify_max_retries`, `ui.decider_url`, `ui.custom_models`, `ui.keymap`, `gain`, `routing.channels`, `routing.needle`, `routing.on_refusal`, `anthropic.thinking`, `players`, `riff_dirs`, `rack_dirs`, `riffs.image_key_env`, `riffs.image_model`, `riffs.image_url` | Wait for trust; your value is used. |
| `gate.rules` | `reject` rules apply ahead of yours (the project's message is dropped) and `ask` rules after yours. `allow` and `delegate` rules wait for trust. |
| `gate.deny_secret_reads`, `gate.hide_credentials`, `gate.block_git_push`, `booth.report_shell_changes`, `booth.protect_git_dir`, `web.allow_private_addresses`, `tape.enabled`, `tape.redact`, `ui.verify_in_sandbox`, `gate.dev_allowlist`, `riffs.builtin`, `riffs.web`, `web.search` (`none`), `riffs.images` (`drawn`) | Applied only when it is the safer value, or the same as yours. |
| `booth.network` (`deny`, `loopback`, `allow`) | Applied only when it comes no later in that order than yours. |
| `limits.*`, `tools.output_head_bytes`, `tools.output_tail_bytes`, `tools.read_max_bytes`, `web.fetch_max_bytes` | Applied only when it is no higher than yours. |
| `gate.guarded_files`, `tools.disable` | Added to yours. |
| `mcp.servers` | Never in the settings a run acts on, trusted or not. Project servers start only through their own trust step and per-server approval, above. |
| Everything else (theme, font, sounds, `bounce.*` and similar) | Applied. |

**Limits:** Trust does not bind the programs a hook, pedal or player names, or the files they
read. A `null` in a project file that would remove a safeguard you set is held back like a looser
value. Settings trust works on Unix only; elsewhere the keys that wait for trust never apply from
a project file. Other files under `.recode/` are not covered by this trust; see the
[safety limits](SAFETY.md#trusting-a-projects-settings). A run reads `.recode/settings.json` in
the directory it starts in, while `recode mcp project-trust` reviews the project root's file.

### Trust a project's toolbox scripts and sandbox presets

A script in `.recode/toolbox/` runs from the dashboard only once you trust its exact bytes. A
sandbox preset in `.recode/sandboxes/` that asks for network access or setup commands gets them
only once you trust its exact bytes; until then it starts without them, with a notice. Read the
file first, then:

```sh
recode mcp project-trust inspect
recode mcp project-trust grant --file-review-id REVIEW_ID
```

The inspection's `project_files` lists each such file with `path`, `kind` (`toolbox_script` or
`sandbox_preset`), `review_id` and `status` (`trusted`, `untrusted`, or `cannot_review` with an
error code). `project_file_warnings` names toolbox entries that could not be read, such as a
symbolic link. The review ID binds the project directory, the file's path in the project and the
SHA-256 of its bytes. Repeat `--file-review-id` for several files; every ID is matched against
the files as they are now before anything is written, and an ID that matches none stops the
command. A grant or revoke reports `files_changed`. File trust is separate from MCP and settings
trust: none needs or gives another. Any change to a file needs a new inspection and grant. Trust
is stored as a `project-file:PATH` entry in the project trust file.

The dashboard's toolbox list (`GET /api/toolbox`) gives each script a `trusted` flag. A run
(`POST /api/toolbox/run`) of a script that is not trusted runs nothing and returns status 409 with
`error: "toolbox_untrusted"`, `file`, `contents` (credential-like text hidden),
`contents_hidden_text`, `reviewable`, `line_count`, `byte_count`, `script_digest` (the SHA-256 of
the file) and `review_id`. The dashboard shows the path, size and contents and asks; "Trust and run" sends the run again with `acknowledge_untrusted: true` and the
`script_digest` it was shown, and the server records trust and runs the script only if the file
still has that digest. A script that is not UTF-8 text, contains a NUL byte, is over 64 KiB or
has any text hidden is not `reviewable`, and a confirmation for it is refused; trust it from the
terminal. A trusted script runs from a copy of the checked bytes in a new private temporary
folder, removed afterwards, with the project as its working directory. Other refusals have their own codes:
`toolbox_linked` (the script, `.recode` or `.recode/toolbox` is a symbolic link),
`toolbox_too_large` (over 1 MiB), `tool_not_executable` (no such executable) and
`toolbox_trust_unchecked` (trust could not be read; the error code is in the message). A starter
script the dashboard writes is trusted as written.

`GET /api/sandbox` lists each preset with `held_back` when a project preset's network access or
setup commands wait for trust, and `notices` for project presets that were skipped, such as one
whose id is taken by a built-in preset or one of yours, or one that links outside the project
(`sandbox_outside_project`). Starting a held-back preset returns a
`notice`. The terminal UI prints the same notice when it starts such a preset. `vm_exec` never
runs a project preset's setup commands and says so in its result. A `vm_exec` call with
`network: true` follows the run's network rule for commands: it is refused
(`vm_network_refused`) unless commands may use the network, which they may with `--booth off` or
with `--booth-network allow` (or `booth.network: allow` in your settings). The sandbox engine,
`unkernel`, is installed at a pinned version, with npm told to run none of its install scripts.

**Limits:** A trusted script runs with your permissions, outside the gate and the booth; trust
does not cover what it runs or reads. `$0` is the private copy's path, so a script that looks
for files next to itself does not find them. File trust works on Unix only; elsewhere project
toolbox scripts do not run from the dashboard and project presets never get network access or
setup commands.

## Use a personal MCP server

Put your personal server definition in `~/.config/recode/settings.json` (or
`RECODE_HOME/config/settings.json` when that override is set). For example, replace the command
below with the path and arguments of a server you trust:

```json
{"mcp":{"servers":{"my_server":{"command":"/absolute/path/to/server","args":[]}}}}
```

List and review personal definitions without connecting:

```sh
recode mcp list --personal
recode mcp inspect my_server --personal
```

The list uses `recode-mcp-personal-inventory@v1`. The `recode-mcp-personal-inspection@v1` report
contains the unexpanded definition, fingerprint, effective startup timeout and a `review_id`.
`selection_preflight: eligible-offline` means offline checks passed; it does not check the real
environment or connect to the server. To bind
startup to that review, run from the same working directory:

```sh
recode --mcp-server my_server --mcp-review-id REVIEW_ID_FROM_INSPECTION --gate workspace
```

`--mcp-review-id` is optional. When provided, the CLI checks the current personal definition,
server name, canonical working directory and effective startup timeout before starting anything.
Repeat `--mcp-server NAME` to select more personal servers, up to eight. If using review IDs, give
one `--mcp-review-id ID` for every server, in the same order. A stale or mismatched ID stops the
run. IDs are not authentication and do not bind server executable contents, files it reads, or
environment-variable values.

Only selected servers start. Their tools are offered to the normal agent and cross its permission
gate. `--gate free` allows external tool calls without a question; `ask` and the default
`workspace` require approval for each external call unless a rule or remembered approval allows it.
In one-shot and queued JSON modes, calls requiring approval are refused. Live JSON can approve
one call at a time as described above.

The CLI reads **only user settings** for this option. It does not load or start project MCP
settings, even if a project uses the same server name. Without `--personal`, `recode mcp inspect`
merges user and project definitions and its report can differ from the personal server started
by this option.

**Limits:** A selected server starts before the first request or, when its tools are known from the last
24 hours, when one of them is first called ([when a server starts](MCP_GUIDE.md#when-a-server-starts)). It may run code or make network
requests. Server processes are not confined by the command booth and can access resources
available to the user. A booth you required (`--booth required`, `--full-auto`, or `booth.mode`
in your settings file) cannot be combined with either MCP selection flag, because it cannot
confine the server. With the default booth, the selected servers start with a notice that they
are not confined; commands the agent runs stay confined. Environment references are expanded when starting the selected server;
recognizable literal credentials in its definition are refused. The detector cannot recognize
every secret. A local server inherits a limited set of environment variables, including proxy
settings, plus values named in its `env` configuration; it can also read files and access other
resources available to the user. The connector redacts exact environment values of at least eight
bytes passed to the server from its identity, diagnostic errors, stderr and connector subscription
warnings; fragments and encoded values may remain. A tool list is
refused before a model request if a tool name, title, description or schema contains an exact
configured `env` or `headers` reference value of at least eight bytes, or a well-formed inherited
proxy URL containing a username or password. This can also refuse a non-secret value, such as a
path; inspect the server configuration and metadata to resolve it. The hub also refuses a listing
when a raw tool name, title, description, or schema object key matches a known credential pattern.
This check runs before filtering, shortening or naming, and includes tools excluded by
`include_tools`. If a refresh is refused, the server status shows `mcp_sensitive_metadata` and
the previous list stays unavailable for calls until a clean refresh succeeds. Pattern matching can
flag non-secret text, cannot recognize every secret, and does not inspect encoded values. Tool
results, other inherited values, OAuth tokens and some logs are outside the tool-metadata check.
The agent accepts simple string declarations for fields named `api_key`, `password`, or other
sensitive-looking names. These declarations may contain `title`, `description`, `writeOnly`,
`readOnly`, `deprecated`, `format: "password"`, and nonnegative `minLength` or `maxLength`; they
are scanned before use.
Declarations with defaults, examples, or other annotations remain subject to the ordinary scan
and may be refused. Actual tool arguments are checked separately: non-empty values under names
such as `api_key` or `password` are blocked, including placeholders such as `${API_KEY}`. Configure
the server to read credentials from its own environment if its tool supports that instead.
When an unusable schema is reported, a scalar type value is redacted before the warning is
shortened; arrays and objects are described by kind without printing their contents.
For an agent-facing tool call, these protected values are also redacted from text and displayed structured values before
output is shortened or recorded. If one appears in a structured key or encoded image payload, the
result is withheld and its effects are treated as unknown; review before retrying. Other inherited
values, partial or encoded secrets, decoded image contents and OAuth tokens are not covered.
The Rust `Hub::call_raw` API returns unredacted results and needs separate care.
Disabled or deferred selections, missing names, duplicate names, settings
warnings, and startup timeouts outside 1–120 seconds are refused before any server starts. If a
selected server fails or the hub reports a tool-list warning, the turn stops rather than silently
dropping the reported tool. The MCP SDK can drop some malformed entries before the hub sees them.
For a stateless server that advertises tool-list change notifications, Recodeing waits for its
subscription to be acknowledged before offering tools. If monitoring ends, the tools are
withdrawn and the server fails without automatically reconnecting. A change notification also
pauses access to the old catalog until a fresh list succeeds. This depends on the server truthfully
advertising and reporting changes.
MCP tool catalogs are limited to 64 tools and 1 MiB in the agent. Server questions and progress
are not available. The CLI has no MCP OAuth login command, and swarm-role MCP tools are not wired.
These limits also apply to selected project servers. On normal exit, errors, and handled interrupts, the CLI requests server
shutdown and waits for cleanup. Interrupting startup can wait for its configured deadline;
a forced kill, power loss, a process that does not exit, or descendants escaping the server's
process group can leave work running. A server may change behavior without notice, and a dispatched call can have an unknown
outcome; the agent stops without retrying it.

## Using MCP from Rust

An embedding application can construct and start a `recode_mcp::Hub` and call
`Agent::attach_mcp(hub.clone())`. The hub must use the agent's exact canonical project path, so
project approval keys match. The application owns the hub, its server settings and origin labels,
project trust and approvals, startup errors,
and shutdown; attaching a hub does not start or stop servers. A turn snapshots the ready tools and
their definitions. Calls pass the agent's gate, use those exact handles, and are journaled when a
store is attached. External effects are treated as unknown, regardless of server annotations.

Given an agent, trusted merged settings, directories, and the names of project-origin servers:

```rust
let root = project_root.canonicalize()?;
let trust = recode_mcp::ProjectTrust::new(dirs.mcp_project_trust_file());
let options = recode_mcp::HubOptions::new(settings.mcp.clone(), &dirs, root)
    .with_project_servers(project_server_names)
    .with_project_trust(trust);
let hub = recode_mcp::Hub::new(options);
hub.start().await;
// Check hub.status() and report any server errors before using the agent.
agent.attach_mcp(hub.clone())?;
// Run turns, then stop the servers when they are no longer needed.
hub.shutdown().await;
```

Marking project-origin servers and recording trust after a person's authorization are the caller's
responsibility. Without a configured trust store, the caller must enforce trust independently;
per-server approvals still apply. `Agent::offered_tool_names` returns a `Result`, because the
current catalog can fail validation and its trust checks can block on the filesystem. Async callers
can use `Agent::offered_tool_names_with_cancel` to perform those checks on a blocking worker.

**Limits:** The CLI attaches only explicitly selected servers. Only the normal agent profile can use MCP tools;
helpers and swarm roles cannot. A turn refuses deferred MCP tools, more than 64 tools, or a
catalog over 1 MiB. A server's initial listing is allocated before these agent limits apply.
Recognized credentials in tool metadata are refused; text results are redacted before observation
or storage, but the detector cannot find every secret and does not inspect image contents. Server
questions are declined, progress is not forwarded, and other host operations are unavailable.
Tools run sequentially. Server processes run outside the command booth and may access resources
the gate cannot inspect. `--gate free` allows external calls; `ask` and the default `workspace`
ask unless approval is unavailable or other configured policy allows them. A failed or interrupted
dispatched call can have an unknown outcome and stops the turn without retry. The error names
the tool and may include a stable MCP error code, without repeating free-form server error text.
A tool-list change
can race with dispatch, and a server can change behavior without notice. Callers must inspect
server status themselves. Unless a configured server is ready or explicitly disabled, the turn
stops before the model request; an uncertain tool list or reported list warning also stops it.
A server may still change state after that check. Project trust and approval are reread before
offering a project tool; the agent uses a blocking worker so cancellation can stop the turn, though
a hung filesystem read can continue in the background.

## Editors over ACP

`recode acp` serves the [Agent Client Protocol](https://agentclientprotocol.com) on stdin and
stdout, so an editor such as Zed or T3 Code can run Recodeing in its own agent panel:

```sh
recode acp --model YOUR_MODEL
```

It takes the terminal's `--provider`, `--model`, `--gate`, `--booth`, `--no-push`, `--thinking`,
`--no-save` and `--mock` flags, with the same defaults (`workspace` and `required`, unless your own
settings choose). `--gate ask` has each change approved in the editor. Project settings wait for trust as
in a terminal run. A saved conversation can be opened again (`session/load`), and `/undo` and `/redo`
work as prompts. Stdout carries only ACP messages. Editor setup, what works and the limits (it has not yet
been tried in Zed or T3 Code) are in [ACP.md](ACP.md).

## Smaller builds

The released `recode` has every part. When you build it yourself you can leave parts out:

```sh
cargo build --release -p recode --bin recode --no-default-features --features standard
```

| Build | Has | Leaves out |
| --- | --- | --- |
| `minimal` | The agent in the terminal, with every provider, limit and sandbox, the tools for code, and `recode mcp` | `acp`, `dashboard`, `cloud`, `labs`, `riff-tools`, `vm-room` |
| `standard` | `minimal`, editors over ACP, the dashboard with its bots and swarms, and the tools of riffs | `cloud`, `labs`, `vm-room` |
| `labs` | `minimal` and the dashboard with remote agents, Walk Away and the features behind its Labs switch: phone pairing, shared rooms, jam links and preview links | `acp`, `cloud`, `riff-tools`, `vm-room` |
| `full` (the default) | Everything | Nothing |

You can also name the parts themselves: `--features acp`, or `--features standard,labs`. `cloud` and `labs` bring
`dashboard` with them. `riff-tools` is what
the [built-in riffs](RIFFS.md) use to draw charts, diagrams, scenes and pictures, to check pages and sources, to read
the web, and to run research and trials. `vm-room` is the experimental Linux test room of `--swarm-vm` and `--eval-vm`.

A part that was left out is not hidden. Its command or flag says which part is missing and ends with exit code 2
(`feature_not_built`), `recode --doctor` lists it, and the `build` section of `recode capabilities` lists
what this program has and lacks. A riff that names a missing tool says so to the model in the tool's place, and so does
a call of it. Advice, such as that of `recode setup` or of an error about a missing key, names only what the build has.
Without `labs` the Labs switch stays off and says why, the routes of all six answer `501 feature_not_built`, and a
dashboard does not start with `RECODE_LABS=1`. `recode update` replaces a smaller build with the released one, which has
every part.

**Limits.** The parts in a build are fixed when it is compiled. On Linux (x86-64), release builds
are about 27.6 MB for `minimal`, 51.0 MB for `standard` and 53.2 MB for `full`. Leaving out
`cloud`, `labs` and `vm-room` saves little space. The Mac app needs the dashboard. Every dashboard
includes the pages for the labs features. The build lists its database tables and preserves data
that a labs feature saved.

On Linux with glibc and GCC, release builds link the C++ library statically when `libstdc++.a`
is installed. In a short scripted turn the standard build used about 1.7 MiB less peak memory.
Set `CXXSTDLIB_STATIC=0` to keep dynamic linking. Clang, sanitizer builds and builds with an
explicit C++ library setting retain their own link settings.

## Offline demo

The mock provider needs no key and does not contact a model. From this repository, run:

```sh
cargo run -p recode -- --no-save --mock examples/mock-demo.json -x "List the project"
```

The mock follows a fixed script; its answer is not AI-generated. Tests also use mock providers
and local test servers rather than real credentials.

## Finding files

The agent and swarm roles can use `find_files` to find project paths by glob without running a
shell. For example, `{"glob":"**/*.rs","path":"src"}` finds Rust files under `src`; returned
paths are relative to the project root. `path` defaults to the root, and `limit` defaults to 100
results (maximum 1,000). Globs are matched relative to the selected directory. Add a `query`, as in
`{"glob":"*.rs","query":"main","limit":5}`, to rank matching paths by fuzzy name.

Try the tool without a model using the bundled script; the JSON `tool_result` contains the paths:

```sh
./target/debug/recode --no-save --stream-json --mock examples/mock-fuzzy-find.json -x "Find Rust files"
```

The mock's final text is fixed and does not interpret the results.

**Limits:** Without a query, results follow a deterministic path traversal. Ranking considers paths
relative to the selected directory, not file contents. Queries are at most 128 bytes; smart-case
matching uses partial Unicode case mapping. Ranking examines at most 5,000 candidates and 512 KiB
of candidate paths and separators; paths containing newlines relative to the selected directory are
skipped with a notice. All searches honor project `.gitignore` and `.ignore` files and skip symlinks
and protected paths; global Git ignore rules are
not loaded. Paths are JSON-quoted with control and bidirectional formatting characters escaped.
Searches stop at 100,000 entries, 32 levels, a 20-second deadline checked between entries, or 24 KiB
of output, and report incomplete results. Non-UTF-8, very long, and credential-like paths are skipped.
Directory sorting, a complex match, a blocked filesystem call, or the non-cancellable ranking call
can exceed the deadline. The root is opened without following its final symlink; on Unix its identity
is checked before and after the walk, but the walk is path-based and non-atomic. Root replacement
and restoration, intermediate replacements and mount changes can still race. Local worker batches
support fuzzy `find_files` with the version 3 batch format described below.

## Read-only delegated investigations

A normal conversation can opt into read-only helpers that get separate contexts and a filtered
local project copy. Set an explicit shared request limit, for example:

```sh
recode --provider openai --model YOUR_OPENAI_MODEL --delegate-readonly --gate workspace \
  --max-requests 12 -x "Use a read-only helper to investigate the tests"
```

The parent model may call `delegate_investigation` for one `code`, `tests`, or `review` task, or
`delegate_investigations` for one to three independent tasks in parallel. Batch tasks have unique
IDs; their results return in request order as `recode-helper-batch@v2` JSON. Each row has a
`status`: `ok` with the bounded report and tool-error count, or `failed` with a `code`, an `error`
and, for `bad_citations`, the citations. One failed report does not hold back the others; the call
is an error only when every helper failed. (`@v1` had no `status`, and every row had a report.) Each helper has its own context and uses the helper model (see
[Which model helpers use](#which-model-helpers-use)).
They receive their task and filtered files, not the parent conversation or a Git diff automatically;
a review task needs its relevant context in the task.

All parent and helper model requests count toward `--max-requests`. Each helper can make at most
eight requests, and at most three helper attempts may be admitted across single and batch calls in
a user turn. The whole batch is validated and admitted against that helper limit before creating a
copy. A failed snapshot preparation still uses its admitted attempts; a gate-denied call does not.
The model decides whether to use either tool; enabling them does not guarantee a helper will be
called. Use the existing output and cost-reservation flags to set additional limits.

To try the plumbing without a model account, run this from the Recodeing checkout after building:

```sh
RECODE_CHECKOUT="$PWD"
RECODE_HELPER_DEMO="$(mktemp -d)"
printf 'hello\n' > "$RECODE_HELPER_DEMO/public.txt"
cd "$RECODE_HELPER_DEMO"
"$RECODE_CHECKOUT/target/debug/recode" --no-save --gate free --delegate-readonly --max-requests 5 \
  --mock "$RECODE_CHECKOUT/examples/mock-delegate.json" -x "Find public.txt"
```

The fixed responses exercise the helper workflow without contacting a model; they do not measure
the quality of a real model's investigation. The demo file remains unchanged.

To try the parallel path, from the same shell:

```sh
RECODE_PARALLEL_DEMO="$(mktemp -d)"
printf 'example code contents\n' > "$RECODE_PARALLEL_DEMO/public.txt"
printf 'example tests contents\n' > "$RECODE_PARALLEL_DEMO/tests.txt"
cd "$RECODE_PARALLEL_DEMO"
"$RECODE_CHECKOUT/target/debug/recode" --no-save --gate free --delegate-readonly --max-requests 8 \
  --mock "$RECODE_CHECKOUT/examples/mock-delegate-parallel.json" -x "Investigate the demo"
```

**Limits:** This is read-only investigation, not a general editable or background subagent. The
helper cannot run a shell, write files, or start another helper. It uses temporary copies on the
same machine; those are not an operating-system sandbox. The source snapshot excludes ignored,
protected, credential-like, binary, symlinked, hard-linked, and files over 256 KiB; it is limited to 2,000 files, 4,000
entries, and 8 MiB. Missing files in the copy do not prove absence from the original project.
The initial copy opens source files relative to an opened project directory without following
links; files that cannot be opened safely count as unsupported. This is not an atomic view:
ancestor links, mount changes, renames, concurrent writes and special-file replacement remain
outside that check. Editable helpers, standalone swarms and local workers use the same initial reader.
Diff generation, check-copy construction and retained handoff planning also open input files
relative to directory handles. Handoff target reads and worker fingerprint reads use the same
approach, as do `read_file`, `search_code` file reads and the reads performed by `patch`.
Search traversal, enumeration, target path checks, later writes and other worker operations can
still race.
The final report is limited to 16 KiB; omitted report text is not retained. Tool failures are counted, and claims
need verification. The task and relevant file contents can reach your chosen model provider and
incur charges. Temporary copies are normally deleted but may remain after interruption or a crash.
The temporary copy lies outside the project, in the system temporary folder (`TMPDIR`, or `/tmp`).
One-shot `--gate ask` cannot approve writing it. The default, `workspace`, allows it, except when
that temporary folder holds your home folder: the gate then does not treat it as temporary, asks
about it, and a one-shot run refuses it. The scripted examples above pass `--gate free`, which
allows it either way. The
parallel helpers read the same filtered snapshot, not isolated machines. If any started helper
fails or is interrupted, the parent turn stops after the other admitted helpers settle; no helper is
retried and successful reports are not returned to the parent. The error reports each helper's
completion, failure, or unknown outcome. A request budget can admit some helpers and refuse others;
calls already made can still incur charges. A helper's own transcript is not saved as a separate take.

### Which model helpers use

The search helper (`search_subagent`), read-only helpers and editable helpers run on the first of
these that is set:

1. The helper model you chose: `--fast-model` (with `--fast-provider`), the pair partner, or
   `ui.subagent_provider` and `ui.subagent_model` in settings (`RECODE_SUBAGENT_PROVIDER` and
   `RECODE_SUBAGENT_MODEL` in the environment).
2. The Needle model named in settings, used as it is, with its `effort` and `max_output_tokens`:

   ```json
   { "routing": { "channels": { "needle": { "model": "anthropic/claude-haiku-5-5", "effort": "low" } } } }
   ```

3. With `--needle`, or `"routing": { "needle": true }` in settings, the built-in Needle model of
   your connection at low effort: `claude-haiku-5-5` on `anthropic`, `gpt-6-luna` on `openai`,
   `gemini-3.5-flash-lite` on `gemini`.
4. The conversation's own model.

`routing.channels` takes two names, `ear` and `needle`. Any other name stops Recodeing when
settings load, naming the key and the file that set it. The `bounce`, `scope`, `sleeve` and
`aside` channels were removed. A `max_output_tokens` of 0, on a channel or on a `gain.modes`
entry, stops Recodeing the same way: it must be at least 1.

A model that `--fast-model` names (or `RECODE_FAST_MODEL`) and that cannot be used, because its
provider has no key for example, stops the run before anything is sent, also with `--worktree-task`.
So does the partner of `--pair`. A helper, review or escalation model that settings or the other
variables name does not stop it: the run says on stderr that the model is left out and why, and goes
on without it. `--second-ear` with no second model set says that there is no review.

Worktree tasks (`--worktree-task`) choose the model of their helpers the same way. They do not use
`--second-ear`, `--verify-before-done`, `--on-refusal` or the review of changes that `--pair` turns
on. A swarm run and an evaluation have one model, the one that leads: they use none of these, nor
the partner of `--pair`, `--fast-model`, `--needle` or `--effort`. Each names on stderr, before it
starts, which of the options you gave it does not use.

**Limits:** Only `anthropic`, `openai` and `gemini` have a built-in Needle model; on another
connection `--needle` prints a notice and helpers use the conversation's model. So does a Needle
model whose connection cannot be set up, such as one with no key, or one defined only under
`routing.connections`. Automatic compaction uses the chosen helper model or the conversation's
model, never Needle. An editable helper still moves to its escalation model when a failed check
calls for it. Helper requests count toward `--max-requests` and the spend ceiling whichever model
answers them.

### What helpers send back

Every helper's text reaches the parent model the same way, however its turn ended: redacted for
secrets, trimmed, then cut to that helper's limit. The search helper's limit is 8 KiB, and a cut
answer ends with `[conclusion truncated at 8 KiB]`. A search helper that runs out of steps with an
answer in hand returns it this way too, with `stopped_at_step_limit` set in the call's data.
Read-only helpers (alone, in a batch, or an external CLI) and editable helpers' summaries are cut
at 16 KiB, and the call's data says how many bytes were left out.

An empty report, first or corrected, fails that helper's call with code `empty_report`, for every
kind of helper, and the parent's turn goes on. In a read-only batch it marks that helper's row
`failed` and the others are returned. In an editable batch the whole call fails, naming the
helpers with an empty summary, since the batch's proposals are compared with each other. An
editable helper with an empty summary is not checked or retried.

**Limits:** Redaction knows common key shapes, not every secret. The limit counts bytes after
redaction. Cut text is dropped, not kept anywhere.

### Citation check

The search helper (`search_subagent`) and read-only helpers end with a report that cites
`path:line` or `path:start-end`. Before the report reaches the parent model, Recodeing checks each
citation against the files the helper read: the project through the search helper's read filter,
or a read-only helper's filtered copy. A citation passes when the helper could read the file and
the file has that line.

| Written as | Checked as |
| --- | --- |
| `src/a.rs:12`, `src/a.rs:12-14` (also `–` or `..`) | lines 12 to 14 of `src/a.rs` |
| `src/a.rs#L12`, `src/a.rs#L12-L14`, `src/a.rs#L12-14` | the same |
| `src\a.rs:12` | `src/a.rs:12` |
| `Makefile:3`, a name with no `/` and no extension | a citation only if the helper could read such a file; otherwise prose, like `note:3` |
| `C:\work\a.rs:3`, a drive letter | outside the folder, so bad |
| `src/a.rs:L12`, `src/a.rs#12`, `src/a.rs line 12`, `line 12 of src/a.rs`, `lines 3-4 in a.rs` | bad: the helper is asked to write `path:line` |

If any fail, the helper gets them back once with the reason for each, and
its corrected report replaces the first. The correction counts against the same request limit as
the first report: up to eight requests for a read-only helper, `max_steps` for the search helper.

The call fails with code `bad_citations` and the list, and the parent's turn goes on, when:

| Case | Message starts |
| --- | --- |
| The corrected report still has bad citations | the helper's report still cites lines that do not exist |
| The first report used every request | it had no requests left to correct them |
| The corrected report is empty (code `empty_report`) | sent an empty report |

In a batch (`delegate_investigations`), a helper whose report fails this check gets a
`failed` row with code `bad_citations` and the list, and the other helpers' reports are returned.
The batch call is an error, with code `bad_citations`, only when every helper's report failed. An
external CLI helper keeps no conversation, so it is run once more with its task, its first report
and the list.

**Limits:** The check proves a cited line exists, not that it says what the report claims. A path
in a checked form has a `/`, a `\` or a file extension with a letter, or is a bare name of a file
the helper could read. A `\` always reads as `/`, so a file whose name holds one cannot be cited.
In the word forms the path needs the same; other wording, such as `the 12th line of a.rs`, is not
seen, and a sentence like `lines 1-2 in i.e.` can read as a citation. A host name and port without `://`, such as `example.com:443`, reads as a citation;
numeric addresses such as `127.0.0.1:8080` do not. Paths count from the folder the helper read or
the folder the search helper was asked to search; a citation passes if either has the line. A
missing file, a file outside the folder and a file the helper could not read all get the same
reason, so the check does not reveal which. Files are read when the report arrives, so a file
changed since is checked as it is now. Counting stops at the cited line and after 64 MiB of a
file; a line past that is reported as too large to check. Messages list 20 citations, each at most
120 characters and redacted. The correction is one more model turn (one more run for a CLI helper)
and counts toward `--max-requests` and the spend ceiling. Editable helpers are not checked.

### Editable helper proposals

To allow the normal agent to ask one helper for a proposed edit, add `--delegate-edit` and an
explicit shared model-call limit. The helper works in a filtered temporary copy and returns a
`recode-edit-proposal@v5` report with changed paths, a bounded diff, tool-error counts, model
request and reported token counts, a bounded source comparison, and snapshot omissions. It does not apply the
proposal to the original project. The normal agent still has its own tools and can propose or
make subsequent changes under the permission mode you selected.

Try the plumbing without an AI account:

```sh
RECODE_CHECKOUT="$PWD"
RECODE_EDIT_DEMO="$(mktemp -d)"
printf 'before\n' > "$RECODE_EDIT_DEMO/hello.txt"
cd "$RECODE_EDIT_DEMO"
"$RECODE_CHECKOUT/target/debug/recode" --no-save --gate workspace --delegate-edit --max-requests 5 \
  --mock "$RECODE_CHECKOUT/examples/mock-delegate-edit.json" -x "Propose a change"
cat hello.txt
```

The scripted helper edits its copy; `cat` still prints `before`. Normal terminal output shows up
to 8 KiB of the diff. With `--stream-json`, the tool result includes the complete bounded proposal
as JSON text. Both the report and diff are untrusted; compare them with the current project and
review changes before acting. Use an interactive session with `--gate ask` if you want the gate
to ask about the helper and later changes. One-shot mode cannot answer gate questions.

**Editable-helper limits:** The helper uses the same model and shared budget as the parent, up
to eight model requests, and shares the three-attempt per-turn helper limit with read-only helpers.
It has file tools, no shell or nested helpers, and receives no parent history, selected skills or
Git diff. No tests run automatically. The temporary copy is not an OS sandbox. It omits ignored,
protected, credential-like, binary, symlinked, hard-linked and files over 8 MiB; the snapshot is limited to
10,000 files, 64 MiB total and 30 seconds. A missing file in the copy does not prove it is absent
from the source, and a write cannot replace a source file omitted from the baseline. The report
shows at most 64 paths, 32 KiB of diff and 16 KiB of summary; it marks omitted or redacted data.
Comparison stops without a proposal if more than 200 files changed or if a changed file above
256 KiB has more than 100,000 lines. File mode changes are not included in the diff.
The diff is a reading aid, not an authenticated or directly applicable patch. Model claims and reported tool errors are not proof of
correctness. The copy is normally removed after use, but can remain after a crash or failed cleanup.
`--gate workspace` refuses the copy in a one-shot run when the system temporary folder holds your
home folder, as for read-only helpers.
The parent turn stops on an unknown helper outcome without retrying. Project data can reach the
provider and requests can incur charges even if they fail. Redaction does not identify every secret.
The `model_requests` object's `started` and `completed` counts cover only that helper, even when
its budget is shared. A started request was about to be dispatched, not necessarily received by
the provider; a completed request produced a finished response. These are agent-level calls, not a
count of HTTP attempts; a provider adapter can retry certain failures before a response.

The `source_check` compares starting-snapshot contents with the source at the time of comparison,
after the helper finishes and before its copy is removed. Its `comparisons` array corresponds in
order to `changed_paths`; paths counted by `paths_omitted` are not checked. A listed result is
`identical`, `different`, or `unknown`. Two absent files are identical; one absent file is different.
Each entry contains `content_comparison` and `unknown_reason`: the latter is `null` for a known
result and `byte_limit`, `time_limit`, or `unavailable` for an unknown result. The scope is
`listed_changed_paths`, and `comparison_authenticated` is always `false`.
Each entry also has a separate `mode_comparison` for Unix permission and special mode bits:
`identical`, `different`, `not_applicable` when both paths were inspected and either file is
absent, or `unknown` with
`mode_unknown_reason` of `time_limit`, `unavailable`, or `unsupported`. On non-Unix platforms it
is `unknown` with reason `unsupported`. A mode result can be known even when the content check
hits its byte limit. Content and mode are checked separately, not as one atomic snapshot. Mode
comparison does not compare owners, ACLs, or extended attributes.
The comparison reads at most 8 MiB per proposal, including one growth-check byte per file, and
checks its five-second limit between paths, not as an OS I/O timeout. A symlink, hard-linked,
special or unavailable file, an observed change while inspecting or reading a file, or an exceeded
limit results in `unknown`. On Unix, bounded reads compare observed size, mode, link count and
modification and change times, but cannot detect every concurrent modification. Files are opened relative
to directory handles without following links beneath them; opening a root can follow ancestor links.
Concurrent writes, renames and replacements, mount changes, and replacement of special files during
opening are not prevented. It compares bytes in memory without
storing those contents or hashes. It does not check file modes or other paths. The comparison is
not authenticated or atomic, cannot prove that source content stayed unchanged during the run,
and can become stale immediately. Inspect the source again before acting.

The `model_usage` object gives `input_tokens`, `output_tokens`, `cache_read_tokens`,
`cache_write_tokens`, and `reasoning_tokens`. A total is `null` if any helper request omitted that
field or the total overflowed; a reported zero remains zero. Input excludes separately reported cache
tokens, and reasoning may already be included in output. Providers report these counts, which do not
establish cost or billing; `cost_micro_usd` is always `null`. Counts are available only when a
proposal returns. The console also accepts older v1–v3 reports and shows unavailable usage or
source comparisons as unknown.

### Parallel editable helper proposals

Add `--delegate-edit-parallel` alongside `--delegate-edit` and `--max-requests` to let the normal
agent ask two or three editable helpers to work concurrently. Each receives a separate writable
copy of one filtered starting snapshot. The helpers do not see one another's edits. Their proposals
are returned separately in request order as `recode-edit-batch@v5`, each containing a
`recode-edit-proposal@v5` report. No proposal is merged or applied automatically; inspect the source
and any overlapping edits before acting. In interactive `--gate ask` mode, one permission decision
covers the whole batch. A one-shot run cannot answer permission questions.

The batch's `overlap` field lists exact relative paths changed by multiple helpers, the associated
helper IDs, and the total and omitted counts. It considers all changed paths even when an individual
proposal's displayed path list is truncated; at most 64 overlapping paths are shown. For each listed
path, the batch reports whether final helper-copy contents were `identical`, `different`, or `unknown`.
`Identical` means all participating copies match; `different` means at least one differs. Two absent
files count as identical; a mix of absent and present files counts as different. The check
compares bytes in memory without storing contents or hashes, though the separate proposal diff can
contain redacted file text. It reserves at most 8 MiB of reads including one extra check byte per file;
its five-second limit is checked between paths, not an OS I/O timeout. An unavailable file or a limit
produces an unknown result with a reason. Symlinks, hard links and special files are unavailable
to this comparison; directory renames, mount changes and concurrent writes can still race it.

A matching path or different contents do not prove a merge conflict, and different paths can still
interact. Names are compared exactly, so aliases that differ by case or Unicode spelling may be missed.
The comparison is not authenticated or atomic and does not check file modes or the current source.
The console treats overlap information from v1 batches and content comparisons from v2 batches as
unknown. Terminal previews replace text-direction controls; JSON retains the original path values.

Try a scripted pair that proposes conflicting edits to the same file:

```sh
RECODE_CHECKOUT="$PWD"
RECODE_PARALLEL_DEMO="$(mktemp -d)"
printf 'before\n' > "$RECODE_PARALLEL_DEMO/hello.txt"
cd "$RECODE_PARALLEL_DEMO"
"$RECODE_CHECKOUT/target/debug/recode" --no-save --gate workspace --delegate-edit --delegate-edit-parallel \
  --max-requests 6 --mock "$RECODE_CHECKOUT/examples/mock-delegate-edit-parallel.json" \
  -x "Propose alternatives"
cat hello.txt
```

The terminal shows separate `alpha` and `beta` previews, and `cat` still prints `before`.
`--stream-json` returns the full bounded batch as tool-result JSON text. In the interactive console,
use `/proposal compare` for a compact view of each helper's change counts, tool errors, diff flags,
reported requests and usage, and counts of listed source and overlap comparisons. It preserves
unknown usage and reports how many overlapping paths were omitted. Counts for each helper cover
only the listed paths, so omitted paths can make them incomplete. `/proposal overlaps` shows those
paths; use `/proposal list` and `/proposal select N` to inspect individual reports.

**Parallel editable-helper limits:** The batch consumes two or three of the shared three helper
attempts for that user turn, including attempts used by read-only helpers. Every helper uses the
same model and shared request budget; a small budget can admit some helpers and refuse others.
The console comparison is a reading aid, not a merge check or a recommendation. Its reports and
content comparisons are unauthenticated, the source may have changed, and the redaction flags do
not guarantee all secrets were detected.
The source check runs separately for each proposal, so the same path can produce different results
if the source changes while the batch is being compared; the per-proposal limits apply each time.
If any helper fails or is interrupted, all admitted helpers settle, no proposals are returned, and
none are retried. Calls already made can incur charges. Each helper has the same proposal and copy
limits described above. If the serialized batch exceeds 256 KiB after helpers complete, the turn
stops without returning proposals or retrying. The baseline plus up to three work copies can use roughly four times the
64 MiB source snapshot limit before edits; cloning adds filesystem work beyond the initial snapshot
deadline. The snapshot is filtered and is not an atomic view of a changing project, a sandbox, or
proof that the source is still unchanged. Reports and diffs are untrusted and may be incomplete;
their temporary copies can remain after a crash or failed cleanup.

### Background helpers

Add `--delegate-background` alongside `--delegate-readonly` or `--delegate-edit` to let the agent
start a helper and keep working. `delegate_investigation` and `delegate_edit` then take
`"background": true`. The call returns at once with the helper's id (`bg1`, `bg2`, and so on,
counted per turn) and kind, and the helper runs on its own copy as a blocking one would. Batches
(`delegate_investigations`, `delegate_edits`) always block.

A finished helper's report is added to the conversation at the next of two points: after a batch of
tool results, or when the model ends its reply. It holds the text the blocking call would have
returned, headed with the helper's id and task, and it is still untrusted. If the model ends its
reply while a helper is running, Recodeing shows `waiting for background helper bg1`, waits for it,
adds the report and asks the model again. A turn ends normally only when every helper has finished
and every report has reached the model.

A helper that fails stops the turn at the next of those points, as a failed blocking helper does,
and is not retried; a note with its error, such as a copy it could not remove, is saved. Cancelling the turn, an error or the request limit stops every helper still
running, waits for it to remove its copy, and saves a note naming the helper and why it stopped;
a helper that had already finished has its report saved instead. When a question closes the turn,
Recodeing waits for running helpers, saves their reports and ends without asking the model again.

The terminal prints `[background helper bg1 (code) started]` when the call returns, then
`[background helper bg1 finished]` and the line or diff a blocking helper prints when the report
arrives. The TUI shows the report as a row of its own. Line out writes a `helper_report` line; see
[`recode-line@v1`](../spec/recode-line-v1.md#helper_report). A saved conversation keeps each report
as a message of kind `helper_report`.

**Limits.** A helper never outlives its turn; none reports in a later turn. Under a spend ceiling a
background call is refused with `background_unmetered`, and helpers can still run blocking. Up to
three helpers run per turn, background or not, and they share the model request limit with the
main agent, so a busy helper can use requests the main agent wanted. A report can arrive several
steps after its helper started, when the agent may have done the same work; the started result
asks it not to. Waiting at the end of a reply listens for helpers and cancellation, not for new
messages: a message typed meanwhile is delivered at the next point. If the process dies while a
helper runs, the helper is lost, its copy may remain, and a resumed conversation shows that it
started but has no report. An older Recodeing cannot open a conversation that holds a helper
report. With `--provider claude-agent`, the main agent and its helpers share one Claude Code
process: each switch between them starts a new one and sends that agent's whole conversation
again, so background helpers there cost more time and tokens. The app does not pass the flag. Not
measured yet: the flag stays off by default until a
paired eval run shows whether it helps.

## Keep rolling until a check passes

`--until COMMAND` keeps each turn going until a check passes:

```bash
recode -x "Make the date parser accept ISO weeks" --until "cargo test -p dates" --until-minutes 60
recode -x "Fix the auth edge case" --until "pytest" --lock-tests --until-sandboxed
```

After each reply, Recodeing runs the check in the project folder with `sh -c`, its errors merged
into its output. Exit 0 ends the turn. Anything else goes back to the model as the next step, with
the last 6 KiB of the output marked as data, and the turn goes on. When the turn starts, the model
is told the check and the time limit, not to weaken the check or its tests, and to put everything
only you can do (a password, a login, a permission) in one reply whose first line is `NEEDS YOU`.

The turn stops with the error code `keep_rolling_stopped` and a message that says why:

| Stop | When |
| --- | --- |
| Time | `--until-minutes` (default 120, at most 1440) have passed since the turn started, and the check still fails. |
| Needs you | The model's reply starts with `NEEDS YOU`, and the check still fails. |
| Stalled | Two rounds in a row change no files, and the check fails with the same exit code and output. |
| Requests | The turn used its model requests: 1,000 with keep rolling, or fewer under `--max-requests`. |

One run of the check may take the time left, at least 1 minute and at most 30. A check that takes
longer is stopped with its whole process group and counts as a failure. Ctrl-C stops the check and
the turn. In the dashboard and the Mac app, **Keep rolling** beside the message box sets the check
and the time limit for the chat's agent, and **Turn off** clears them.

Limits: by default the check runs on your machine as you, outside the sandbox, with the environment
commands get; pass `--until-sandboxed` to run the check inside the OS sandbox booth instead, also with
`--booth off`. Where the sandbox cannot be had, the check does not run and the turn stops. Pass
`--lock-tests` (also usable without `--until`) to snapshot SHA-256 digests of existing test and
verifier files (`tests/`, `*.test.*`, `*.spec.*`, `test_*.py`, `*_test.rs`, `verify.sh`) before the
turn starts, automatically restore tampered test files, and reject newly added skip markers
(`#[ignore]`, `.skip(`, `pytest.mark.skip`). `--lock-tests` guards existing test files up to
512 KiB (at most 512 files) and pattern-checks common skip annotations; newly created files outside
test paths should still be reviewed in the diff. Files changed by shell commands, rather than the edit
tools, do not count as a change for the stall rule. The time limit is checked between replies, so
a turn can run past it by one reply and one check. Output from a check that was stopped is not
kept. Helpers, swarms, evaluations and `--worktree-task` runs do not keep rolling, and `--until`
with them is refused.

## On refusal: another model answers

When the model's safeguards decline a request, Recodeing stops the turn and says so. With
`--on-refusal`, or `routing.on_refusal` in your settings, another model answers instead:

```sh
recode --on-refusal deepseek                    # DeepSeek's default model, deepseek-flash
recode --on-refusal deepseek/deepseek-reasoner  # a model of your choosing
```

```json
{ "routing": { "on_refusal": "deepseek" } }
```

The value is a connection, or `connection/model`. The flag wins over the setting. When a reply
ends with a refusal, Recodeing:

1. says which model declined, the category the provider gave (`cyber`, for example), and which
   model takes over;
2. drops the declined reply and sends the same request to the other model;
3. keeps the other model for the rest of the session. A new session starts on your own model.

Refusals from the Claude plan (`claude-agent`) count too: Claude Code's `stop_reason: "refusal"`
ends the request as a refusal, not as a broken reply. The Mac app and the dashboard read the
setting from your settings file.

Limits: the whole conversation so far goes to the other model's provider, under that provider's
terms and prices. DeepSeek needs `DEEPSEEK_API_KEY` (`recode setup`, or the dashboard's Models
panel, saves it). A choice that cannot be used (an unknown connection, a missing key) ends the
turn with the reason when a refusal comes; the full-screen terminal also says so when it starts,
and `-x` runs and the dashboard do not. The switch is made once: a refusal from the other model ends
the turn. Text the declining model streamed before it declined stays on screen; the
`--output-format json` summary leaves it out. Helpers, swarms, evaluations, bots and editors over
ACP keep their own models. A project's settings file sets `routing.on_refusal` only once you
trust it.

## Turn limits

```json
{ "limits": { "max_steps": 40, "max_identical_failures": 5, "max_overdub_depth": 0 } }
```

| Setting | What it does | When not set |
| --- | --- | --- |
| `max_steps` | A turn makes at most this many model requests. It holds against unplugged mode, keep rolling and `--max-requests`, and can be higher than the built-in limit | 100, which those raise |
| `max_identical_failures` | A turn ends when the same tool call, with the same input, has failed this many times in a row | Never |
| `max_overdub_depth` | `0`: no helpers. The model is not offered the tools that start one | Helpers can be started, and cannot start others |

A limit ends the turn with a message that names it, and a one-shot run (`-x`) exits with an error. The
conversation goes on with your next message. The first two must be at least 1. A project's settings can
lower a limit, not raise it.

**Limits:** these are limits of the main agent. A helper has a fixed request limit of its own, and `swarm`
and `--eval` runs have theirs. A command that waits for something by failing until it is there also counts
as failing. A turn at its limit in version 1.29.0 or earlier cannot be continued.

For one run, `recode --without-tools execute_command,patch` takes tools away: the model is not offered them, and a call of
one is refused ([names and limits](TOOLS.md#switching-tools-off)).

## Spend ceiling

To stop a take once it has cost a set amount, put a ceiling in `settings.json`:

```json
{ "limits": { "max_cost_micro_usd": 2000000 } }
```

For one run, `recode --max-cost 2` does the same, in dollars. The lower of the two counts.

The setting is in millionths of a US dollar, so 2,000,000 is $2. Before each model request,
Recodeing works out the most it could cost, its worst case: every byte of its input as a token and
its whole output cap, at list price. The request is sent only when what the take has spent, the
worst cases of its requests still in flight and its own worst case fit under the ceiling;
otherwise the run stops with the code `spend_limit`. When the reply comes back, its measured cost
takes the place of its worst case. So requests sent at once, by helpers, worktree tasks or the
dashboard, cannot pass the ceiling together. Each request is priced from the model's list price
in Recodeing's model table. A model the table does not know, such as a
local model, is priced from the `price` you declare on its connection:

```json
{ "routing": { "connections": { "local": { "kind": "openai-chat", "price": { "input": 0, "output": 0 } } } } }
```

The price applies on `anthropic`, `openai-responses`, `openai-chat` and `gemini` connections.
`input` and `output` are micro-dollars per million tokens, so `{ "input": 500000, "output":
2000000 }` is $0.50 and $2 per million. `cache_read` and `cache_write` may be given too; each is
the `input` rate when left out. A price of zero says the requests cost nothing, as for a model on
your own machine: do not declare it for a server that bills you, such as a proxy to a paid
service. Only your own settings file can declare a price, since a project's
`routing.connections` is never applied. The cost is saved with the request, so a resumed take counts what
it spent before, its helpers', summaries' and second-model reviews' too, with or without a ceiling. [Going back](AGENT_TUI.md#going-back-with-rewind) does not reset it. To go on after the ceiling, raise it and resume. Summaries written for automatic
compaction and `/handoff`, and second-model reviews (`--pair`), count the same way, though they do
not count toward `--max-requests`: a review whose worst case does not fit is not sent, and the
turn stops with `spend_limit` after the lead's work. Helpers that run through an external CLI worker
(`ui.external_cli_worker`) report no cost, so under a ceiling they are not started: the helper call
fails with `spend_unmetered` and the turn goes on without them. Without a ceiling they run, and the
cost and the tokens of the run are unknown from then on. That stays with a saved conversation, so it
cannot go on under a ceiling later. The ceiling applies to normal conversations, the terminal UI, the
desktop app, `--eval` (each evaluation run on its own), swarms (one ceiling shared by all roles),
and `--worktree-task` (one ceiling shared by all tasks).

The ceiling is for the whole conversation; what a run says it cost is that run alone. In the summary
of `--output-format json`, `usage.spent_micro_usd` is what the run cost, as its token counts are what
the run used. When it went on with a saved conversation (`--resume`), `usage.take_spent_micro_usd` is
there too: what that conversation has cost in all, this run included, which is what the ceiling is held
against. Each is `null` when a part of it is unknown. The `cost` in the line that a run with
`--max-requests` or another limit ends with is the run's as well. `--stream-json` says what the
whole conversation has cost.

The dashboard's `/oracle` and `/librarian` ask the session's own provider and model, and each
request is saved in an overdub take of the open conversation: a child take hidden from the plain
reel. It counts toward that conversation's ceiling. A saved take's requests, the session's and the
dashboard's, claim their worst cases in its database before they are sent, so each counts against
the others at once, from whichever process sends it. Each answer is capped at 600 output tokens.
The session's meter adds these requests' cost and tokens at the start of its next turn, and
before `/handoff` moves the conversation to a new take. Without an open conversation, or with a
ceiling and a model that has no price, the Oracle and the Librarian answer from their local scan
alone and say why no model answered. They do the same when the model has not finished its answer
after `limits.dashboard_ask_timeout_ms` (15000, so 15 s, by default; it must be at least 1, and a
project may only lower it). The request is abandoned, not sent again, and since the provider may
have done the work, its cost is unknown: under a ceiling, the conversation's next request is
refused with `spend_unknown`.

### A ceiling from outside

`RECODE_MAX_COST_MICRO_USD` in the environment is an upper bound on the setting, in the same unit. It is for
whoever starts `recode` for someone else: the dashboard sets it for a remote agent on this computer, and a bot for
a local worker whose task has a cap. A remote agent elsewhere is started with `--max-cost`. A dashboard that was itself
started with the variable gives no remote agent and no Walk Away run a higher limit than that.

| Setting | Variable | Ceiling |
| --- | --- | --- |
| none | not set | none |
| none | 500000 | 500000 |
| 2000000 | 500000 | 500000 |
| 500000 | 2000000 | 500000 |

It can lower the ceiling, never raise it. The value must be a whole number, at least 1, in digits alone. An empty
value, `0`, a sign, a fraction or a number too large to hold stops the run before any request with
`spend_ceiling_invalid`; the message names the variable and does not repeat its value. `0` is
refused because the setting refuses it too: it means neither "spend nothing" nor "no ceiling".

It holds wherever the setting does, in editor sessions (`recode acp`) as well, and it bounds
`--max-usd` of `recode bench` with a live provider. `recode compact draft` and `draft-paged` count
no spend, so with the variable set they send nothing and stop with `spend_unmetered`.

**Limits.** The bound is on each take, not on a sum: two runs started with the same value may each
spend it. `recode` v1.31.0 and older ignore the variable. `recode
proof` and `recode team status` show the ceiling in the settings, not the variable.

### How amounts are written

An amount that is not zero never reads as zero, in the terminal, in the dashboard and in Solo: a cost of
$0.009 is `$0.0090`, and one below a hundredth of a cent is `<$0.0001`. From one cent on, costs have two
decimals. Costs of single requests, the monitor, benchmarks and evaluations have four, and the line that
says what a run used has six where four would drop a part. A ceiling is never rounded: a ceiling of
2005000 is `$2.005`.

**Limits.** Costs with two or four decimals are rounded to the nearest, so rounded costs may not add up to
their rounded total. `micro-USD` in a message and `_micro_usd` in JSON are whole micro-dollars and are not
rounded. `orbd` writes its own amounts.

### When a cost is unknown

For Claude, the meter uses the five-minute and one-hour write counts reported for each request.
With an API key Recodeing asks for the five-minute cache only, so writes whose lifetime a gateway leaves
out are priced at that. On a Claude plan, and when the counts speak of an hour but do not add up,
the list-price cost is unknown. A spend ceiling reserves the one-hour rate before the call.

Under a ceiling, a request to a model with no price is not sent, since the most it could cost is
unknown: the run stops with `spend_unpriced`. Declare a price, as above. When a request's cost
cannot be known, the ceiling cannot be checked, so the next request is refused with
`spend_unknown`. A cost is unknown when the model had no price, the provider did not
report the token counts, the fast tier was used, another model answered, or the request failed
after it may have been billed: it was cancelled after it was sent, timed out, failed with a server
error, or its reply stream broke. A request that never reached the provider, or that the provider
refused before any reply began (rate limited, overloaded, credentials or plan refused, or the
request rejected as invalid), costs nothing. A context overflow is not counted as free, because a
server on this machine reports one after answering a request it cut short. An unknown
cost stays in the take, so a take with one stops under a ceiling every time it is resumed. Takes
saved before 0.8.1 have no recorded costs and stop the same way. Remove the ceiling to go on with
such a take.

**Limits.** The ceiling is checked before each request, not during it. A worst case counts every
byte of input as a token, where most text takes three or four bytes a token, and the whole output
cap, at the dearer of the input and cache-write rates, so a request can be refused well before the
spend itself reaches the ceiling: raise the ceiling, or lower `--output-per-request`, if one is
refused that you expect to fit. An image counts as 5,000 tokens and a document by its size, which
covers most PDFs but not every one. With `web.search` set to `provider`, the model reads what was
found again after each search in a request, and no provider says how long that can be. So each search
counts at its fee, $10 for 1,000 searches, and as the model's whole context window; a web fetch the
same. A request offers 5 searches, or 1, or none, whichever still fits under the ceiling. When none
fits, a notice says so and the turn goes on without the provider's search; with a window of a million
tokens at $5 a million that is so below about $5. The ChatGPT plan takes no limit on the searches of
a request, so under a ceiling it gets none, and so does a model whose context window is not known. The
`search_web` riff tool has no such cost. A
model that goes on asking after its last search is not counted. List prices can be out of date
and leave out taxes, fees and discounts, so the total is not your provider's bill; set a
provider-side spending limit where you need a hard cap. With a saved take, what helpers,
summaries and second-model reviews cost is kept in its database with their claims, with or without a
ceiling, so a resumed take counts it at the start of its first turn: its cost only, as with the
take's own earlier requests, not its tokens. A claim ends in the same write that saves its request, so a turn
cancelled while that is saved still counts the request at its cost. A claim whose end cannot be
written is tried once more; a process that stops in the middle of a request, or a claim that
still cannot be ended, keeps counting until Recodeing next opens the database. The ChatGPT plan,
Claude Code and Gemini CLI connections do not send the output cap, so on them a request's worst
case counts the model's longest reply instead (128,000 tokens for Claude and GPT models, 65,536
for Gemini): under a ceiling they are refused far sooner, and a model there with no known
longest reply is refused with `spend_unpriced`. Agents that share one ceiling (helpers, swarm roles,
worktree tasks) also share its unknown costs: one agent's interrupted request stops them all.

## Local swarm

For the durable workspace workflow and its `recode imorb` commands, see the
[workspace guide](IMORB.md). That workflow runs the workspace host's goal workers.

Run a one-shot task with `--swarm` to create a private, separate project copy. Two read-only
agents investigate code and tests in parallel, a builder makes changes in the copy, and a
read-only reviewer examines the native diff. The coordinator prints each report, the workspace
path, and a `changes.diff` report when there are changes. The original project is not changed
by the file tools; review the copy and apply any changes yourself.

```sh
./target/debug/recode --provider openai --model YOUR_OPENAI_MODEL --gate workspace --swarm \
  -x "Fix the login bug"
```

To run an explicit test command after building, add `--swarm-check "YOUR_TEST_COMMAND"`. This
command runs in a third copy, only if the OS sandbox can be applied, with a two-minute timeout.
The sandbox restricts writes and network, not reads; temporary directories remain writable. If
the sandbox is unavailable, the check is refused and its error is reported; there is no automatic
unconfined retry. A failed or unavailable requested check makes the CLI exit unsuccessfully after
showing the report. No checks run unless requested. The model roles themselves have no shell tool.
The original project and both swarm copies are requested as protected paths. On Linux the native
sandbox cannot protect paths inside `/tmp` or `/dev/shm`, so checks are refused if the project or
swarm copies are there. Use a project and an existing `--swarm-dir` outside those locations if the
host supports the sandbox.

When building a check, review checkpoint or editable sibling copy, Recodeing refuses common sensitive
path names and scans each file for recognized credential-like text before writing it. It stops if it
finds either; a partial copy of earlier files can remain, and the original work copy is not erased.
The ASCII case-insensitive name check covers `.env` and `.env.*` (including `.env.example`), common
credential files, private-key suffixes, and directories such as `.ssh` and `.aws`. It also covers
contextual stores such as `.docker/config.json`, `.cargo/credentials.toml`, `.config/gh`, `.gitconfig`,
and Git configuration inside `.git`. Ordinary files such as `.cargo/config.toml` remain eligible.
Detection is incomplete and may also reject examples that resemble credentials.

Add `--swarm-review-repair` to have the builder consider the first review and then have the
reviewer inspect the result again. The original diff, final diff, and diff since the first review
are kept in the workspace when they have changes. If the repair attempts a write or changes files,
a completed check is repeated once in a fresh copy. The original and final check results are shown.
If the first check times out or its outcome is unknown, the run stops without repeating it. If a
check could not start and the run continues, any later edit makes it stale. A requested check that failed, could not run, or is stale causes the CLI to exit
unsuccessfully. Additional role turns use more model calls. A copy of the files as they stood
before repair remains in the workspace. The review is model output, not proof of correctness.

Each swarm has one shared limit of 32 admitted model calls by default. Override it with
`--max-requests N`. `--output-per-request N` changes the output-token cap requested for each
call, and `--max-requested-output N` caps the sum of those requested maxima across the run.
Concurrent agents reserve capacity atomically; reservations are not refunded after a failure.
The meter reports fresh input, cache reads and writes, output, and reasoning counts separately
only when every admitted call reported each count; otherwise it prints `unknown`. Reasoning may
already be included in output. On a normal conversation, specifying any of these flags enables the shared
limit for that CLI invocation. Normal turns allow up to 100 requests by default; an explicit
`--max-requests` above 100 raises that per-turn ceiling to the chosen shared maximum, unless
[`limits.max_steps`](#turn-limits) is set. Lower limits
still stop the run at the chosen number, and swarm roles retain their separate eight-request limits.
The tasks of `--worktree-task` share one budget too: each of these limits, and the cost reservation
below, is for all tasks together. A task that reaches one ends with an error, and what it had changed is on its branch.
Budgets are not persisted across a resumed conversation or a new invocation; the
[spend ceiling](#spend-ceiling) is the one exception. In the
[persistent mode](PERSISTENT_MODE.md) a turn has room for 10,000 requests, and a request asks for as long a
reply as the model can give unless `--output-per-request` says less.

A long conversation is made shorter before it
fills the model's context: see [Compaction](MEMORY_AND_VAULT.md#compaction). With `bounce.enabled` turned
off it is not; then a warning comes once in a turn, when 90% of the context is full. Both need the size of
the model's context, which this build has to know, and the number of tokens, which the provider has
to report. Without one of them, or when the size in this build is out of date, a request can still be
too long for the model. You can review and apply your own summary as described under
[manual compaction](#manually-compact-a-saved-conversation), or use one to start a fresh take; export
does not summarize automatically.

For an optional, shared estimate-based guard, pass both `--max-reserved-micro-usd N` and
`--reserve-micro-usd-per-request N`. The second amount is the estimate you choose to reserve for
each logical call, in millionths of a US dollar. Reservations are atomic and never refunded,
including after an unknown outcome. For example, a 5,000,000 limit and a 100,000 per-call
reservation admit at most 50 calls by this guard. This is not a provider billing limit: actual
charges can exceed the amount you chose. Set a provider-side account limit for a hard spending
limit where your provider supports one. This guard is not available for `--eval`.

The request and output limits do **not** cap dollars, input tokens, provider-side fees, or actual
usage if a provider does not honor the requested output maximum. A model call can incur charges even when
its outcome is unknown. The count is admitted logical calls; provider adapters may retry a call
only when their transport rules say the provider did no work.

The copies and diff report remain under the system temporary directory, or under your home
directory when a check was requested. `--swarm-dir` selects another existing parent directory;
remove the workspace when no longer needed. `--no-save` disables
conversation storage, but does not delete the copies. By default, each role and requested check
gets its own saved take. Each workspace also has an append-only `progress.jsonl` phase journal,
even with `--no-save`; it contains phase names and statuses, not task or model text. Completed
runs also retain a small `summary.json` with per-role tool-error counts, counts of observed worker
statuses, and check flags; it contains no task, model, file, command, worker-ID, or tool-output
text. One tool error can cover a batch containing multiple failed worker calls. Run
`recode --swarm-inspect WORKSPACE` to inspect the journal and any summary without a provider or
API key. If the summary cannot be written, the coordinator reports an error and does not record
the run as complete. Older or interrupted workspaces may have no summary; a missing or unreadable
summary leaves these counts unknown. The local files are editable, not authenticated evidence. A started phase
without a finished record has an unknown outcome. For a completion record, inspection requires a
finished build and a finished review after the last build or repair. It rejects completion after a
failed investigation, build, comparison, review or repair. An older or damaged journal missing
these records cannot be treated as complete. A check can fail in a completed run; a handoff is
refused when its latest requested check failed. Inspection also reconstructs a redacted,
bounded diff from retained `base` and `work` copies when possible. It does not verify that the
copies are stable and does not replay any action. The journal is not tamper-evident, and
`--swarm` cannot automatically resume a prior swarm. A swarm cannot ask for approval, so it needs
a chosen mode: with none, it stops before any model request (`approval_unavailable`). An explicit
`--gate ask` refuses builder edits and checks that need approval.

Inspection opens the progress, summary and application records relative to an opened workspace
directory. It refuses a final record file that is a symlink, has multiple hard links, or is observed
changing while read. A missing workspace is an error, not proof that a record is absent. Inspection
of a live run can fail if a record changes; inspect again after it stops.
Workspace path resolution can follow directory symlinks, and these reads are not atomic or protected
against mount changes or every concurrent modification.

For programmatic inspection, add `--swarm-inspect-json` to the inspection command. The
`recode-swarm-inspection@v1` object contains the phase journal, any application journal, and a
redacted preview when one is available. `summary.status` is `available`, `missing`, `invalid`,
or `withheld`; an incomplete or torn run withholds the summary even if a file exists. An
unavailable preview has `null` paths, diff, and truncation flag. A `null` application means no
application journal was found, not proof that no other process changed the project. A journal's
`complete` value must be considered alongside `active` and `incomplete_tail`.
Readers should ignore new object fields and treat unrecognized statuses as unknown. A breaking
format change will use a new version name.

The JSON is a local, unauthenticated observation, not a checkpoint or a replay instruction. Its
paths and diff can contain private information; redaction cannot identify every secret. Treat
decoded content as untrusted, and inspect the workspace before acting on an unknown outcome.
Human-readable swarm runs and inspections replace terminal controls and text-direction characters in
paths and redact recognized credentials; they warn when a displayed path was altered. JSON inspection escapes
these display controls while retaining the recorded file names for a JSON parser. The JSON can still
contain private paths, so review it before sharing.

### Review and apply a swarm proposal

From the target project directory, inspect a finished swarm workspace without contacting a model:

```sh
recode --swarm-plan /path/to/swarm-workspace
```

The plan lists created and updated files, shows a bounded diff, and prints a plan ID. It checks
each affected project file against the swarm's starting copy. A file changed in the project, an
already occupied new-file destination, or a symlink in an affected path is a conflict. If the
retained baseline or proposal contains a hard-linked file, planning is refused. It reads retained
contents and permissions from the same file opened relative to a directory handle.
The suggested apply command includes `--swarm-require-check-match` when a passed check was
recorded, and includes `--swarm-require-context-match` when the plan requested a copied-context
comparison. Those requirements remain in the suggestion if their results are different or unknown,
so the command refuses until they match. If neither requirement is included, the plan says so.
If an executable or workspace path contains recognized display-control or text-direction characters,
the plan does not print a copyable command. The JSON handoff retains the exact workspace path;
use that structured value rather than copying the altered terminal display.
If the diff is truncated or control characters are replaced, inspect the actual files in the workspace
before deciding. A failed requested check or an incomplete swarm run prevents a plan. For a host
check with a retained input reference, the plan compares that reference's regular-file contents
and modes with the current proposal. Older runs and VM checks report the comparison as unknown.

For scripts, request the same plan as a versioned JSON handoff:

```sh
recode --swarm-plan /path/to/swarm-workspace --swarm-plan-json
```

The `recode-swarm-handoff@v1` object contains the plan ID, absolute project and workspace paths,
the last recorded check status, the bounded diff and its truncation flag. Each created or updated
file has a relative path, kind, retained-copy POSIX mode as a decimal integer, and SHA-256 hashes
for the examined contents; `before_sha256` is `null` for a new file. On apply, an existing target
keeps its own mode; the retained-copy mode is used for a new file. `kind` is `create` or `update`;
`check.status` is `passed` or `not_requested`. The JSON uses the same conflict and safety checks as
the human-readable plan. It does not apply files or contact a model. A consumer can pass the
`plan_id` to the separate apply command after a person reviews the result.

The handoff is **not authenticated**. `check.matches_current_proposal` is `true` if the local work
copy's regular-file contents and modes match the retained host-check input and every changed file
captured in the plan also matches that input. It is `false` if an observed comparison differs and
`null` when the comparison is unavailable. By default, a mismatch is reported but does not itself
block apply.
Both checks read files relative to the same opened reference directory, and the planned-file
comparison uses the bytes and modes captured for the plan. Observed file changes during these
bounded reads make the comparison unavailable. On Unix, the work and reference root paths are
checked against their opened directories during the comparison; replacing either root makes the
result unavailable when the replacement is observed. These reads are not atomic. The
comparison does not cover directory state, the test environment, later changes in the target
project, or whether the check actually tested the changed behavior. It is not a tamper-proof
receipt; concurrent filesystem changes can race the comparison. The retained reference is another
private copy of the proposal and consumes disk space. The diff and paths can contain private
project information, and automatic secret detection is incomplete.
Treat the diff as untrusted data when displaying or sharing the handoff; a consumer should use
`diff_truncated` and inspect the actual files when needed.

For an additional, read-only comparison of copied files that the plan does not change, run:

```sh
recode --swarm-plan /path/to/swarm-workspace --swarm-compare-context
```

This compares their current project contents and Unix permission bits with the retained baseline.
It reports aggregate identical, different, unknown and unexamined counts without returning file
contents or names. `different` takes precedence when any difference was observed; otherwise an
unavailable or unexamined file makes the status `unknown`. If there are no copied unchanged files,
the status is `no_files`. Add `--swarm-context-json` for a `recode-swarm-context@v3` report instead
of the human-readable plan. Its plan ID binds the copied unchanged paths and their Unix permission
bits. It also binds fingerprints of eligible baseline contents within the limits described below;
`unbound_files` counts files whose contents could not be bound. The comparison first checks that
each baseline still matches its bound fingerprint and mode. An unbound or changed baseline is
unknown. The plan ID does not bind the current comparison result. Repeat the comparison when
needed. The JSON names its scope and
states explicitly that omitted files, later additions, directories, ownership, ACLs, extended
attributes, timestamps and the execution environment are not included, and that the comparison
is not atomic or authenticated.

When creating a plan, at most 2,000 eligible copied files and 16 MiB of their baseline contents are
scanned and fingerprinted in sorted path order. Protected files, binary or non-UTF-8 content,
credential-like content, and files exceeding the remaining fingerprint budget are not fingerprinted.
Unbound files are unknown in the context comparison. Secret detection is incomplete, and the
fingerprints are local evidence, not authenticated receipts.

The comparison covers at most 2,000 files and 16 MiB of file bytes, including a growth-check byte
per read, with a five-second deadline checked between files. Initial baseline enumeration has its
own 30-second limit checked between entries. A blocked filesystem operation can exceed either
deadline. Protected, hard-linked or unreadable files and symlinked targets are unknown; a missing
target is different. Unsupported entries in the retained baseline can prevent the report. The
report excludes files omitted from the original snapshot, later additions, directories and the
test environment; it is unauthenticated and non-atomic. On Unix, the opened baseline and project
roots are checked against their paths before and after comparison, but intermediate replacements,
root replacement and restoration, mount changes and concurrent writes can still race. The report
alone does not block or authorize an apply.

After reviewing the plan, stop other processes that might edit the project and run the command
it prints, with its exact ID:

```sh
recode --swarm-apply /path/to/swarm-workspace --swarm-plan-id PLAN_ID
```

To require a passed host check whose retained input matches the reviewed plan, add the optional
`--swarm-require-check-match` flag. The command refuses to write if the check was not requested,
the comparison differs, or the evidence is unavailable; it refreshes the comparison before
applying. Older runs and VM checks without a retained host-check input cannot satisfy this flag.
This is an opt-in policy; without it the existing apply behavior is unchanged.

To also require the copied unchanged context to match, add `--swarm-require-context-match`. Before
writing, the command repeats the bounded context comparison and refuses differences, unknown or
unexamined files, and a report with no copied unchanged files. It can be combined with
`--swarm-require-check-match`, or used on its own. This does not check files omitted from the
snapshot, later additions, ownership, ACLs, extended attributes, timestamps or the test environment,
and it cannot prevent concurrent filesystem races. A large project may exceed the comparison
limits and be refused as unverified.

The ID binds the target directory, workspace, affected file paths and contents, new-file modes, the
copied unchanged paths and modes, eligible baseline fingerprints within the stated limits, and the
recorded check-comparison result. It does not bind the current context-comparison result or the
contents of unbound files. This version uses a new plan-ID format; regenerate and review
any plan created by an older version before applying it.
The command rebuilds the plan and refuses it if those details changed. It rechecks all affected project files
before writing the first one and rechecks each destination before replacing it. New files never
intentionally overwrite an existing path. The workspace gets an append-only `apply.jsonl` with a
record before and after each file. Use `recode --swarm-inspect WORKSPACE` to inspect an interrupted
attempt; an existing application journal blocks automatic retries. Review and test the result.
Existing targets are opened relative to the project directory without following links, and the
opened file's metadata is compared with the earlier observation. This does not make the surrounding
path checks or writes atomic. The optional check-match policy does not authenticate the retained
evidence, guarantee the check covered the change, or prevent later filesystem races.

**Limits:** Handoff currently requires Linux. Changed files may be up to 8 MiB; files over 256 KiB
are limited to 100,000 lines before and after the change. File deletions, changes to existing file permissions,
binary files, credential-like contents, protected paths, read-only targets, hard links, visible
extended attributes or ACLs on existing targets, and special permission bits are refused. New files
inherit the target directory's defaults. Replacement also stops if it cannot preserve the original
owner and group. Some attributes may be hidden by filesystem permissions, so their absence cannot be
proven. Up to 200 changed files and 100,000 entries per retained copy are supported; the scan has a
30-second limit checked between filesystem operations. Changes to other project files are not checked
and may invalidate a prior test. Filesystem checks can race
another process; stop concurrent writers. Each file replacement is atomic, but a multi-file apply
is not a transaction: a crash or I/O failure can leave some files changed, directories created or
temporary files behind. The journal says what was observed, and a file with a started but unfinished record has an unknown
outcome. Inspect and reconcile it manually; nothing is replayed or rolled back automatically. The
workspace and its journal are trusted local files, not tamper-evident evidence.

For the investigation of Nanocode's cross-machine approach and a proposed next step for Recodeing,
see [remote execution](REMOTE_EXECUTION.md). Remote workers are not implemented here yet.

### Local worker batch

The first dispatcher runs read-only calls against two separately identified project copies on the
**same machine**. It takes a local JSON file, needs no model or API key, and returns one JSON report
with a result for each requested call. From the Recodeing checkout after building:

```sh
./target/debug/recode --worker-batch examples/worker-batch.json --worker-parallelism 2
```

To let a model-driven conversation or swarm use the dispatcher, start it with `--local-workers`.
The model can then call `batch_read` to request several local reads in one tool call; the terminal
shows each call's status. The model chooses whether to use it. This option is not available for
`--eval` and does not connect remote machines. The option is not saved with a take; pass it again
when resuming if you want the tool available.

To try it without an AI account, from the built Recodeing checkout:

```sh
RECODE_CHECKOUT="$PWD"
RECODE_DEMO="$(mktemp -d)"
printf 'hello\n' > "$RECODE_DEMO/hello.txt"
cd "$RECODE_DEMO"
"$RECODE_CHECKOUT/target/debug/recode" --no-save --gate workspace --local-workers \
  --mock "$RECODE_CHECKOUT/examples/mock-batch-read.json" -x "Inspect the demo"
```

This is a fixed script that exercises the tool; it does not contact a model or measure AI quality.
To try the same mechanism in the swarm from that demo directory:

```sh
"$RECODE_CHECKOUT/target/debug/recode" --no-save --gate workspace --swarm --local-workers \
  --mock "$RECODE_CHECKOUT/examples/mock-swarm-batch.json" -x "Inspect the demo"
```

The swarm demo is also scripted and makes no changes. Swarm roles use the tool on their existing
role copies, so a second filtering step may omit additional files. Each role's report shows up to
64 worker statuses and the number omitted; up to 16 are passed to later roles with the tool-error
count. Worker statuses are not a substitute for verifying the actual files.

To try fuzzy file ranking through the swarm and both workers, add two files in the same demo
directory and run a second fixed script:

```sh
printf 'fn main() {}\n' > "$RECODE_DEMO/main.rs"
printf 'test\n' > "$RECODE_DEMO/main_test.rs"
"$RECODE_CHECKOUT/target/debug/recode" --no-save --gate workspace --swarm --local-workers \
  --mock "$RECODE_CHECKOUT/examples/mock-swarm-fuzzy-batch.json" -x "Find the Rust files"
```

Each role requests a ranked search on both local workers. The terminal shows their statuses; to
inspect ranked paths directly, use the version 3 command-line example below. This script does not
contact a model, change the project, or run tests.

**Agent batch limits:** Each call creates two filtered temporary snapshots and removes them on
normal completion; interruption or a crash can leave copies behind. Project operations are
read-only, but snapshot creation writes to the temporary directory, so the permission gate treats
the tool as a non-idempotent effect. `--gate ask` requires approval; one-shot mode cannot approve.
`--gate workspace` also asks, so a one-shot run refuses, when the system temporary directory is
not treated as temporary: when it holds your home folder, is the filesystem root, or is not an
absolute path. The temporary directory path must be UTF-8 and cannot contain control characters
or recognized credential patterns. Model-visible results over 2 KiB when JSON-encoded are omitted per call and
marked as such; the complete model report is limited to 64 KiB. Call IDs are unique within each
batch, not persisted across tool calls. A timeout after dispatch is an unknown outcome, not proof
that work stopped. If any call has an unknown outcome, the agent shows the statuses and stops the
turn without another model request or automatic retry; your next message goes on in the same
conversation. Snapshots may be incomplete or stale by
the time results are read, and copying them adds overhead; batching is not guaranteed to be faster.

The current input format is `recode-worker-batch@v3`; each call names `local-a` or `local-b`, has a
unique ID, and requests one of the read-only operations below. Paths are relative to the snapshot.
An optional `timeout_ms` on each call is 1–30,000 milliseconds; it defaults to 20,000. Version 1 and
2 batches retain their original operations and report formats; `find_files` and `line_byte_offset`
require at least version 2. A fuzzy `query` requires version 3 and the worker's separately advertised
`find_files_fuzzy` capability. Version 2 does not accept that field. Older Recodeing versions will
refuse version 3. The model-facing `batch_read` uses a version 3 report when a query is requested
and a version 2 report otherwise. `recode capabilities` lists the supported worker formats and
the fuzzy capability without creating a snapshot or contacting a provider.

To see two local workers rank filenames without contacting a model:

```sh
RECODE_CHECKOUT="$PWD"
RECODE_DEMO="$(mktemp -d)"
printf 'fn main() {}\n' > "$RECODE_DEMO/main.rs"
printf 'test\n' > "$RECODE_DEMO/main_test.rs"
cd "$RECODE_DEMO"
"$RECODE_CHECKOUT/target/debug/recode" --worker-batch "$RECODE_CHECKOUT/examples/worker-batch-fuzzy.json"
```

| Operation | Fields inside `operation` |
| --- | --- |
| `list_files` | Optional `path`, default `.`. |
| `read_file` | Required `path`; optional one-based `offset` and `limit` for a line range. Version 2 supports `line_byte_offset` with explicit `offset` and `limit: 1` to continue a long line. Worker snapshots omit files over 256 KiB. |
| `search_code` | Required `pattern`; optional `path` (default `.`), `literal` (default false), and `max_results` (default 20, maximum 100). |
| `find_files` | Required `glob`; optional `path` (default `.`) and `limit` (default 100, maximum 1,000). Version 3 also accepts a fuzzy `query` of up to 128 UTF-8 bytes. |

The report names the worker instance and snapshot for each target. Both copies must have the same
fingerprint when attached. A missing worker, mismatched identity, protected path or changed
snapshot is refused without running that tool. The report keeps successful and unsuccessful calls
separate and preserves input order. The command exits unsuccessfully if any call was not completed.

The dispatcher limits a batch to 16 calls, four concurrent calls overall and two per worker; the
default overall limit is two. A call's timeout includes its time in the queue. The dispatcher
checks the deadline before starting the worker, including when a spawned task first runs. If its
wait expires before the worker task can report whether it started, the outcome remains unknown.
These checks are not a hard real-time guarantee; scheduling can pause between a check and work.
An observed timeout after dispatch is reported as an unknown outcome and is not retried. A blocked
runtime can delay the timeout and return a result after the deadline. A timed-out call keeps its
worker slot until it actually finishes. Cancelling a batch abandons calls still waiting for slots.
A spawned task checks cancellation before invoking the worker, but the check can race dispatch;
calls already starting may continue. Results are redacted before they are returned, then cut at 8 KiB
per call; a raw result above 2 MiB is refused. Snapshot omission counts are included in the report.
Each dispatcher reserves call IDs for its lifetime, including after cancellation or a
not-dispatched result. A reused ID rejects its entire batch before any of that batch is dispatched.
Before indexing IDs, the dispatcher checks the bounded batch for recognized credential-like text;
that scan cannot detect every secret. The dispatcher retains at most 4,096 IDs. This memory is not
shared or persisted, so it does not prevent a new dispatcher or a different ID from repeating a call.
Worker `read_file` accepts line offsets up to 262,145 and line byte offsets up to 8 MiB, matching
the smaller snapshots; the ordinary agent's read limits are larger.

**Limits:** This is local plumbing, not cross-machine execution. Model roles use this dispatcher
only when `--local-workers` is enabled, and it cannot run tests, shell commands, network calls or
model-written code. Each worker snapshot is limited to 2,000 files, 4,000 entries, 8 MiB of file
contents and 32 levels. Fuzzy ranking uses the bounded file-finding limits above on the filtered
snapshot; ranking is not cancellable, so it can continue after a worker timeout. Copying and
fingerprinting each check a 20-second deadline between
filesystem operations; a single operation or directory sort can take longer.
The digest describes the filtered copy, not files omitted from it. Path checks, fingerprints and
redaction are not an OS sandbox and can race filesystem changes; secret scanning is incomplete.
Fingerprint file contents and directory modes are read through no-follow directory handles; on
Unix, the root's identity is checked before and after traversal. The walk is not atomic, and concurrent
writes, renames or mount changes can still make a fingerprint stale or incomplete. Hard-linked
files are refused rather than fingerprinted.
A blocked filesystem operation may continue after its async timeout. Temporary copies are removed
after the report; an interrupted process may leave them behind. There is no durable batch journal:
if the process stops, results can be lost and calls are not automatically resumed.

`recode --doctor` also shows the native sandbox capabilities detected on the current host. It does
not prove that a specific check can be confined: its paths and the actual launch are checked
separately. VM checks use a separate, explicit configuration and are not tested by `--doctor`.
The doctor does not execute the shell or Git, validate a mock script, or verify provider credentials,
model availability or network connectivity. A successful exit does not mean every item is ready.

### Disposable VM checks

On Linux x86-64, an experimental QEMU backend can run an explicit check without mounting the
host project or adding a network device. The check receives a bounded in-memory copy, runs as
an unprivileged guest user, and does not receive the host environment. For Debian-compatible
x86-64 hosts with Python, `gpg`, `dpkg-deb`, a Debian archive keyring, and compatible QEMU host
libraries, create a **new** directory outside the project:

```sh
python3 scripts/setup-vm.py --output /path/to/new-recode-vm
/path/to/recode --no-save --gate workspace --swarm --swarm-dir /path/to/workspaces \
  --swarm-check 'YOUR_TEST_COMMAND' --swarm-vm /path/to/new-recode-vm/config.json \
  -x 'YOUR_TASK'
```

The setup downloads Debian 13 packages after verifying the signed archive index and each package
hash; it extracts files without running package installation scripts. It includes BusyBox and a
small C compiler (TinyCC). The guest is not a complete development environment: it does not
include C++, Rust, standard development headers, or the project's usual dependencies. Checks
must fit the available tools. The installer does not update itself; create a fresh VM directory
with current trusted packages when updates are needed. `--swarm-check-timeout-ms N` sets the
per-check wall-clock timeout, including VM boot (default 120,000 ms).

**Limits:** The configuration pins the QEMU executable, guest kernel, BusyBox, firmware, and
optional guest files by SHA-256. These components and the selected configuration are trusted;
host shared libraries used by QEMU are not pinned. QEMU and the guest kernel can have security
bugs, and verification can race a local process changing files. This backend has not received an
independent security audit. Guest RAM is limited to 256 MiB and runtime has a wall-clock timeout,
but there is no host cgroup or hard host CPU and memory cap. There is no guest network device or
host mount, but this is defense in depth, not a guarantee against a hypervisor escape. A missing
asset, failed verification, failed boot, or unknown result fails closed with no unconfined retry.
The check command and its test inputs are visible to code running in the guest. Project files are
opened beneath a pinned directory without following links; hard-linked files and observed changes
during the copy are refused before the VM starts. Directory identity is checked during and after
the copy. This is not an atomic snapshot: mount changes, transient replacements and concurrent
writes can still race the checks. Before writing the guest image, Recodeing refuses the sensitive
project paths described above and recognized credential-like text in the command, relative file
paths or project contents; binary files are scanned through a lossy text view. A raw Git repository
often contains `.git/config`, so use an appropriately filtered project copy. Detection is incomplete and
can reject example files or strings. No test room can make malicious code trustworthy.

For an offline, scripted example, start in the Recodeing checkout after building the binary:

```sh
RECODE_CHECKOUT="$PWD"
RECODE_DEMO="$(mktemp -d)"
printf 'before\n' > "$RECODE_DEMO/hello.txt"
cd "$RECODE_DEMO"
"$RECODE_CHECKOUT/target/debug/recode" --no-save --gate workspace --swarm --mock "$RECODE_CHECKOUT/examples/mock-swarm.json" -x "Update hello.txt"
```

For a scripted review-and-repair demo, use the same setup with:

```sh
"$RECODE_CHECKOUT/target/debug/recode" --no-save --gate workspace --swarm --swarm-review-repair --mock "$RECODE_CHECKOUT/examples/mock-swarm-repair.json" -x "Change hello.txt to after"
```

## Compare the swarm

`recode --eval` compares a single builder and the fixed swarm using the same model on three
private, built-in file-editing fixtures. Each arm gets an independent copy and the same per-attempt
request limits. It reports passed, failed, and errored attempts separately, along with time,
admitted requests, fresh and cached token counts when known, and unknown cost. Nothing is saved from the model
conversations and the evaluation does not load the current project or user guidance. Generated
temporary directories are removed on completion; a killed process may leave them behind.
The text report also pairs the results for each fixture and attempt, separating both-passed,
single-only, swarm-only, neither-passed and unscored pairs. The CLI creates one result per arm.
For reports constructed through the library, its paired summary leaves duplicate or unrecognized
arms unscored; it does not authenticate the supplied results.

```sh
# Scripted plumbing demo: does not contact a model and is not a quality measurement.
./target/debug/recode --eval --mock examples/mock-eval.json --model offline

# Real comparison: the model is contacted and calls can cost money.
./target/debug/recode --eval --provider openai --model YOUR_OPENAI_MODEL --max-requests 72
```

`--eval-attempts N` sets repetitions per fixture and arm (1 to 5). `--max-requests` limits the
entire evaluation; it is split equally across all attempts before starting. The default is 12
requests per attempt. `--max-requested-output` is split the same way when supplied. Use
`--eval-json` for a versioned JSON report. The command exits unsuccessfully after producing
the report if an attempt could not be scored; a scored failure is not an infrastructure error.
The report ends with what all attempts cost together. When the cost of some attempts is unknown, it
says "at least" and the sum of the others.

The default fixtures check JSON values, unchanged inputs, and an exact C source edit as text;
they do not compile or run model-written code and can reject equivalent C solutions. The default
JSON report is `recode-eval@v2`. The configuration check accepts mathematically equivalent port
numbers without rounding nearby values into a match. Keep earlier v1 results separate because their
configuration grading differs.

For a small multi-file comparison, use `--eval-project`. It checks a configuration rename across
code and documentation, a matching port change in configuration and documentation, and a summary
across two data files. It also checks that unrelated files are unchanged. The report format is
`recode-project-eval@v3`. It accepts exactly equivalent numeric port values and treats an observed
hard-linked fixture file as unavailable, so it cannot produce a passing or failing grade from shared
file data. Earlier project-suite versions use different grading rules. For an offline demonstration
of its plumbing:

```sh
./target/debug/recode --eval --eval-project --mock examples/mock-project-eval.json --model offline
```

These are fixed, synthetic text and JSON fixtures, not real repositories. They do not run the
edited code, and exact text checks can reject otherwise valid solutions. JSON configuration checks
reject duplicate keys; configurations and summaries accept exact equivalent numeric forms such as
`20` and `20.0`. Scripted
mock responses do not measure model quality. `--eval-project` cannot be combined with `--eval-vm`.

To try the same fixture with another coding agent, create a new directory and give that agent the
task printed by the first command:

```sh
recode --fixture-create project-config-rename --fixture-dir /tmp/agent-fixture
# If the other agent requires a Git repository, initialize one in the fixture first.
# git -C /tmp/agent-fixture init
# Run your chosen agent in /tmp/agent-fixture using the printed task, then stop it.
recode --fixture-grade project-config-rename --fixture-dir /tmp/agent-fixture
```

Run `recode --fixture-list` to see all available case IDs and task prompts. The other case IDs
are `project-port-update` and `project-data-summary`. The create
command requires a new directory and an existing parent; it never overwrites an existing root.
The grade command applies the same content checks as `--eval-project`, but ignores a root `.git`
directory so agents can use Git. Neither command
contacts a model or runs the other agent. Track the model, guidance, tools, budgets and timing
yourself when comparing runs: different conditions can make the results incomparable. The commands
print the fixture-suite version; use the same version and case for both sides of a comparison.

**Fixture limits:** These are small, public, fixed tasks and do not establish general performance.
Grading allows at most 32 entries, eight directory levels and 256 KiB per file. It does not inspect
the ignored root `.git` directory; elsewhere it rejects symlinks. On Unix, an observed file with
a link count other than one makes the grade unavailable; hosts unable to check link counts cannot score
these project fixtures. A `.git` symlink or file at the
root is rejected. Grading does not protect against concurrent filesystem changes. Creation can also race with another
process changing the directory. Stop the agent before grading. A
failed creation can leave a partially populated directory for you to inspect or remove. Run other
agents only in an environment whose permissions and sandbox you understand.

### Compare two agents' fixture results

The offline comparison command regrades finished work in separate fixture directories and records
the conditions and measurements you supply. It calls no model and starts no agent. To prepare one
fixture for two agents, run:

```sh
recode evaluate prepare project-config-rename --directory comparison-work \
  --first-agent Recodeing --second-agent "Other agent"
```

This creates a new private `comparison-work` directory containing separate `first` and `second`
fixtures and a `comparison.json` starter manifest. It prints the task but runs no agents or models.
Each run starts as `not_run` with unknown measurements. Run and stop one agent in each folder.
From inside `comparison-work`, record the outcomes and compare the results:

```sh
recode evaluate record comparison.json --output ready.json --first completed --second completed
recode evaluate compare ready.json --text
```

Choose `errored`, `interrupted`, or `not-run` instead of `completed` where appropriate. These are
operator-reported states; recording them does not run agents or verify what happened. The command
creates a new manifest and leaves the source unchanged. It does not collect measurements.

You can optionally provide measurements you recorded yourself. For example:

```sh
recode evaluate record comparison.json --output measured.json \
  --first completed --second completed \
  --first-elapsed-ms 1250 --second-elapsed-ms 1400 \
  --first-input-tokens 4500 --second-input-tokens 5200
```

The available flags are:

| Measurement | First run | Second run |
| --- | --- | --- |
| Elapsed time in milliseconds | `--first-elapsed-ms` | `--second-elapsed-ms` |
| Input tokens | `--first-input-tokens` | `--second-input-tokens` |
| Output tokens | `--first-output-tokens` | `--second-output-tokens` |
| Cost in millionths of a US dollar | `--first-cost-micro-usd` | `--second-cost-micro-usd` |

For example, `250000` micro-USD means $0.25. Values must be non-negative whole numbers up to
18,446,744,073,709,551,615. Omitting a flag preserves its existing value; starter measurements are
unknown. To clear a value, supply `unknown`. An explicitly reported `0` remains zero. Measurements
for interrupted or errored runs may be partial and are labeled accordingly in the comparison.

`record` handles the prepared one-case, one-attempt layout and expects the `first` and `second`
directories in the current directory. A completed run needs its directory present and not a symlink.
The input and output must be filenames in the current directory, and the output must not exist.
A write failure can leave an incomplete new file. Like preparation and grading, recording is not
atomic against concurrent filesystem changes.

Preparation covers one case and one attempt; the comparison format supports more when a manifest
and separate fixtures are prepared manually. The destination must not already exist and its parent
must exist. A failure after creation can leave an incomplete directory. Parent path resolution can
follow symlinks and creation can race concurrent filesystem changes; this is not a sandbox.

To prepare the two copies manually instead:

```sh
mkdir comparison-work
cd comparison-work
recode --fixture-create project-config-rename --fixture-dir first
recode --fixture-create project-config-rename --fixture-dir second
# Run and stop one agent in each directory, using the printed task.
```

After the runs, save a working-directory-relative regular file named `comparison.json`. Replace
the illustrative descriptions and measurements with your own; use `null` for anything unknown:

```json
{
  "format": "recode-fixture-comparison-input@v2",
  "suite": "recode-project-eval@v3",
  "cases": ["project-config-rename"],
  "repetitions": 1,
  "arms": [
    {"id": "first", "agent": "Recodeing", "version": "your build", "model": "your model", "budget": "your limit"},
    {"id": "second", "agent": "other agent", "version": "its build", "model": "its model", "budget": "its limit"}
  ],
  "runs": [
    {"case": "project-config-rename", "attempt": 1, "arm": "first", "state": "completed", "fixture_dir": "first", "metrics": {"elapsed_ms": null, "input_tokens": null, "output_tokens": null, "cost_micro_usd": null}},
    {"case": "project-config-rename", "attempt": 1, "arm": "second", "state": "completed", "fixture_dir": "second", "metrics": {"elapsed_ms": null, "input_tokens": null, "output_tokens": null, "cost_micro_usd": null}}
  ]
}
```

```sh
recode evaluate compare comparison.json > comparison-report.json
```

For a terminal summary of the same results, use:

```sh
recode evaluate compare comparison.json --text
```

The text view lists each run's outcome and reported values, each pair's available metric
differences, and the totals. Measurements from unscored runs are labeled as possibly partial; their
pair differences remain unknown. The view omits fixture paths and file contents. It uses the same
checks as JSON and exits unsuccessfully after printing the summary if any pair is unscored. The text
is for people; use JSON for scripts.

The input and report use `recode-fixture-comparison-input@v2` and
`recode-fixture-comparison@v3`. Manifests using an older project suite need their suite updated to
v3 before regrading; v1 comparison manifests also need their format updated and may need separate
fixture copies. Report v3 adds per-pair metric differences; keep older reports to preserve their
original results.

The report contains one result for each arm, case and attempt, plus counts of both passing, only
the first passing, only the second passing, neither passing, and unscored pairs. A `completed` run
is scored from its fixture directory with the existing project fixture grader. `errored`,
`interrupted`, `not_run`, missing runs and unreadable fixtures are unscored. The command prints
the report and exits unsuccessfully when a pair is unscored; a fully scored comparison exits
successfully even if a fixture failed. The report does not include directory paths or file content.
For each fully scored pair, `metric_differences` compares the first arm's self-reported time,
input tokens, output tokens and cost against the second arm. Each available difference reports
whether the first value is `lower`, `equal` or `higher`, and the unsigned absolute difference in
the same units as a decimal string, preserving large values for JSON clients. A missing measurement
or an unscored pair yields `null` for that difference; reported zero is still zero. These numbers
do not identify a winner or verify the run conditions.
The report includes the grader's package version and fixture-suite version; record its exact build or commit
separately because a package version can cover multiple builds.

Choose one to three distinct project cases and one to five repetitions; each completed run needs a
distinct directory whose resolved path does not contain or sit inside another completed run's
resolved path. Attempts are numbered from one for each case. The two arm IDs must be distinct.
Arm descriptions may include `version`, `provider`, `model`, `guidance`, `tools`, `sandbox`, and
`budget`; they apply to all attempts for that arm. Omit a field or set it to `null` when unknown.
Run metrics are optional non-negative integers; costs are in millionths of a US dollar. Missing
values remain `null`. A run that is not
`completed` must omit its fixture directory. Duplicate or unplanned runs, unknown cases, a different
suite version, reused completed directories, and overlapping resolved fixture paths are rejected.

**Comparison limits:** Conditions and measurements are self-reported, not verified. Different
models, permissions, prompts, budgets, ordering, timing or environments can make results
incomparable. These public fixed fixtures are small and can be overfit; their grades are not an
independent benchmark or a measure of general coding ability. The path and link checks do not prove
separate storage: mounts, hidden files and later changes can still couple runs. No process isolation
or randomization is provided, and the grader does not protect against a concurrent process changing files. The
manifest is limited to 128 KiB and must be a singly linked regular file beneath the working
directory without symlinks; fixture paths can be absolute or relative to that directory. Arm
metadata fields are limited to 256 bytes, arm IDs to 48 bytes, and fixture paths to 4,096 bytes.
Keep secrets out of metadata: the safety scan recognizes only some credential patterns. Reports may
contain private descriptions and measurements, so review them before sharing.

To run three different, behavioral C exercises instead, supply a VM configuration with TinyCC:

```sh
./target/debug/recode --eval --eval-vm /path/to/new-recode-vm/config.json \
  --mock examples/mock-code-eval.json --model offline
```

Before model calls, this checks that the compiler can run a program with a four-byte `int` and
return the harness's success status. It then compiles and runs candidate solutions and fixed tests
in a fresh guest per attempt. This preflight does not prove that the compiler is trustworthy. The
report format is `recode-code-eval@v4`. The harness
returns a distinct success code after completing its checks; the wrapper maps that to a passing guest
exit. An early ordinary zero exit is a failure. Exit code one reports a failed compile or test, and
other or missing guest exit codes are unscored because their cause is uncertain. A VM or compiler
preflight failure stops the evaluation; failure to prepare the test file is unscored. Exit code one
can still reflect an unexpected compiler or environment failure; it is not proof of a code defect.
Earlier code-suite reports use different outcome rules. The tests check observed behavior and cannot
prove the absence of undefined behavior, including signed overflow. The success code and tests are
public and can be spoofed by adversarial guest code. All three suites are small smoke comparisons, not
evidence of general coding ability; none covers real repositories, C++, or Rust. Repeated attempts
alternate which arm goes first; with one attempt the single arm runs first. The order is not
randomized, and real models can vary between attempts.
No live model was tested in this environment.

## Limits

- This is not the complete product in `docs/ARCHITECTURE.md`. The tape writer, background
  commands, multi-file patch tool, MCP tools, general-purpose helpers, browser server, and full
  terminal UI remain unfinished. Commands are foreground-only and time out after two minutes by default.
- Reads and edits support UTF-8 files up to 8 MiB. Whole-file writes and individual edit inputs are
  limited to 256 KiB. Edits of files over 256 KiB are limited to 100,000 lines before and after the
  edit and 10,000 exact matches; large diffs use more time and memory. Reads return up
  to 2,000 lines by default, with an optional one-based offset and limit. Output stops at 96 KiB and lines over 2,000 bytes are
  shortened with a continuation point. `line_byte_offset` continues one line using a zero-based
  UTF-8 byte position in the redacted text; the file must stay unchanged between requests.
  Recognized credentials are redacted from the entire file before paging, so large reads cost more
  time and memory. Files with recognized multiline secrets are refused when redaction
  would change line numbers. `read_file` and `patch` reads open files relative to the project
  directory without following links; hard-linked files and paths beyond 32 components or 4,096 bytes
  are refused. `list_files` opens directory components without following links and returns at most
  1,000 entries and 24 KiB with a truncation notice. It returns names as JSON strings, escapes control and bidirectional formatting
  characters, omits non-UTF-8 and credential-like names with a notice, and applies the read policy
  to each entry. The scanner does not recognize every secret. Its directory paths have the same
  32-component, 4,096-byte and 255-byte-per-component limits, and entry types can change after observation. The
  subsequent edit write, other file-tool path checks, and concurrent changes to an opened file or
  its mount can still race; these checks are not an OS sandbox.
- Search uses the native regex engine with ignore-aware walking. Recognized secrets are redacted
  from complete files before matching or shortening lines; files are skipped if redaction would
  change line numbers, and changed lines do not report a column. Redaction cannot recognize every
  secret. Search is bounded to 20 seconds checked between entries and lines, 100,000 files, 32
  directory levels from the search path, 8 MiB per file and 16 KiB per searched line; matched lines
  are shown up to 2,000 bytes. Paths and snippets are returned as JSON strings, with 24 KiB of output
  at most; byte columns refer to the underlying line before encoding. File reads use a
  project-directory handle without following links; encountered symlinks, hard-linked files,
  credential-like and unsupported paths allowed by policy are skipped with a notice. File paths are
  limited to 32 components, 4,096 bytes and 255 bytes per component from
  the project root.
  The walk is not atomic, and ancestor links, mount changes, renames, concurrent writes and
  special-file replacement during opening can still race. Skipped or shortened work is reported.
  A file read, redaction, match or directory sort can exceed the deadline. The experimental C++ tree API implements serial listing, fuzzy ranking, and
  line search, but requires `no_ignore=1` and refuses symlink following; it does not yet support
  ignore files or multiline matches. The existing product search still uses the Rust walker.
- Edits prefer exact matches and can also use a unique whole-line match with line-ending, trailing
  whitespace or added-indentation differences. Ambiguous and overlapping matches are refused;
  replace-all remains exact. The returned diff is redacted and capped at 16 KiB. A replacement
  containing newlines is refused in a file with mixed line endings rather than guessing its style.
- File tools block known credential paths, and `recode-redact@v1` removes recognized credential
  shapes before sending or saving text. A shell command can still access files that the file tools
  block. No pattern-based redactor catches every secret. Responses are
  buffered before display so they can be checked. [What happens to a reply that holds such a
  shape](SAFETY.md#when-text-looks-like-a-credential).
- At the start of a conversation, the CLI loads user and ancestor `AGENTS.md` guidance (or its
  documented fallbacks), redacts recognized credentials, and keeps a snapshot when saving. A
  resumed conversation keeps its original snapshot; start a new one to pick up changes. `@`
  mentions, symlinked guidance files, and guidance below the working directory are not followed
  automatically. Guidance may contain instructions from whoever wrote the project; it is sent
  as user-message content rather than a system instruction. Project settings are not loaded.
- The swarm's snapshot contains only unignored UTF-8 files up to 8 MiB each, with a maximum of
  10,000 files, 64 MiB and 32 directory levels. A 30-second limit is checked between filesystem
  entries; a blocked filesystem operation may take longer. Known credential paths or values,
  symlinks, binary files, large files, `.git`, `.recode`, and common dependency/cache directories
  are omitted; omission counts are reported, but not every ignored file is counted. Pattern-based
  secret checks cannot identify every secret. The builder refuses to replace an existing source
  file omitted from its copy. A changed file over 256 KiB may have at most 100,000 lines before and
  after the change. Comparing retained copies reads at most 128 MiB in total. Concurrent source
  changes can race the snapshot and later checks.
  Its copies are not an OS security boundary. The diff is capped at 128 KiB and may be redacted,
  incomplete or have terminal control characters replaced; inspect the actual files. The agents
  cannot delete files or run shell commands.
  Each role can make up to eight model requests per turn, including the optional repair turn,
  subject to the shared run limit. The optional cost reservation is an estimate, not a billing cap. The initial swarm
  guidance includes the user config and snapshot-root guidance, not the source's ancestor files.
- OpenAI Responses currently supports text and function calls with buffered replies. OpenAI Chat
  and Gemini remain placeholders. Neither live provider was tested here without API keys.

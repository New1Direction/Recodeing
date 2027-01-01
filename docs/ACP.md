# Use Recodeing from Zed and T3 Code (ACP)

`recode acp` runs Recodeing as an [Agent Client Protocol](https://agentclientprotocol.com) (ACP)
agent. An editor that speaks ACP starts `recode acp` as a child process and talks to it in
JSON-RPC over stdin and stdout. Recodeing's answers, its tool calls and its permission questions
then show up in the editor's own agent panel. The agent is the same one the terminal runs: same
model, same tools, same permission gate, same saved conversations.

Stdout carries ACP messages and nothing else. Notes and warnings go to stderr, which editors keep
in their agent logs.

## Before you start

`recode acp` uses the model you already set up for the terminal. Check it once in a terminal:

```sh
recode setup --check
```

If no model is set up, the editor shows a "Set up a model" step. Choosing it runs
`recode acp --setup`, which asks the same sign-in question as `recode setup`: a Claude, ChatGPT or
Gemini plan already signed in on this computer, or an API key. Editors that cannot open a terminal show the step as a check instead: run
`recode setup` yourself, then choose it again.

You need the full path of the `recode` program for the editor settings below:

```sh
command -v recode
```

## Zed

Add Recodeing as a custom agent server in Zed's `settings.json`:

```json
{
  "agent_servers": {
    "Recodeing": {
      "type": "custom",
      "command": "/full/path/to/recode",
      "args": ["acp"],
      "env": {}
    }
  }
}
```

Then open the Agent Panel and start a new thread with Recodeing. To choose a model or provider,
add flags after `"acp"`, for example `["acp", "--model", "claude-sonnet-5-6"]`. A key that lives
only in your shell profile is not seen by an editor started from the Dock; put it in `env` or save
it with `recode setup`. To see the messages Zed and Recodeing exchange, run `dev: open acp logs`
from the Command Palette.

## T3 Code

In T3 Code, open Settings, then Providers, Add provider, Show more, and choose
**Local ACP command**. Enter:

- Executable: the full path to `recode`.
- Arguments, one per row: `acp`, then any flags, for example `--model` and `claude-sonnet-5-6`
  on two rows.
- A display name, such as Recodeing.

API keys go in the instance's Environment settings, or in your key file through `recode setup`.

## Flags

| Flag | Default | What it does |
| --- | --- | --- |
| `--provider` | `anthropic` | The model provider, as in the terminal. |
| `--model` | the provider's default | The model ID. `RECODE_MODEL` works too. |
| `--gate` | `workspace` | Permissions. `workspace` and `dev` send actions outside the project and risky commands to the editor for approval. `ask` sends every action that changes something. `free` asks nothing. |
| `--booth` | `required` | The command sandbox: `off`, `auto` or `required`. With `required`, a command the sandbox cannot confine does not run, and the error names `--booth off`. |
| `--no-push` | off | Blocks `git push` and the other commands that send commits to a remote repository. |
| `--thinking` | off | Sends the model's thinking summaries to the editor. The `ui.show_thinking` setting does the same. |
| `--no-save` | off | Does not save conversations. |
| `--mock FILE` | none | Uses a scripted `recode-mock@v1` model instead of a provider. For tests. |
| `--setup` | | Runs the model setup in a terminal and exits. Editors run this for "Set up a model". |

The defaults are the terminal's: without `--gate` or `--booth`, `gate.mode` and `booth.mode` in
your own settings file decide, and without those the mode is `workspace` and the booth `required`.
A project's settings file cannot set either. A session can always ask, because each question goes
to the editor, so the default `workspace` never refuses an action the way a run that cannot ask does
(`approval_unavailable`). The mode and booth in force, and where each came from, are printed on
stderr when a session starts.

Settings are read as in a terminal run in the same folder: a project's `.recode/settings.json`
cannot add hooks, `allow` rules or anything else that waits for trust until you trust that file
(`recode mcp project-trust`). What it held back is listed on stderr, never sent to the editor.

## What works

- **The handshake.** `initialize`, `authenticate`, `session/new`, `session/load`, `session/prompt`
  and `session/cancel`, protocol version 1.
- **Sessions.** Each session works in the folder the editor names, with that project's settings
  and guidance. The session id is the saved conversation's take id (`tk_...`), so the conversation
  is in your take list like a terminal one. With `--no-save` the id is an in-memory one.
- **Opening a conversation again.** `session/load` takes a session id and the project's folder, and
  the editor gets the whole conversation back: your messages, the answers, and each tool call with
  its result. Then the next prompt goes on from there. Loading asks no model and runs nothing. If
  Recodeing was killed in the middle of a turn, a message says what may or may not have happened.
  It works for conversations started in the terminal too. A refusal carries a code in `data.code`:

  | Code | Why |
  | --- | --- |
  | `unknown_session` | No saved conversation has this id. One started with `--no-save` is not kept. |
  | `session_other_project` | It belongs to another folder. |
  | `session_busy` | A turn of it is running in another process. |
  | `prompt_running` | A prompt of it is running in this connection. |
  | `session_unfinished` | In 1.37.0 or earlier a turn of it failed in the middle of a step, and nothing can be added there any more. Only an earlier point of it can go on. |
  | `session_not_saved` | `recode acp` was started with `--no-save`. |

- **Undo and redo.** The editor is told about two slash commands, `/undo` and `/redo`. `/undo` takes
  back the files the last turn changed, `/undo list` shows the recorded turns, and `/undo ID` takes
  back that one. They do and refuse what
  [`recode undo`](REFERENCE.md#taking-back-a-turn) does, also with `--no-save`, and no model is asked.
- **Streaming.** Answers arrive as message chunks; thinking, when turned on, as thought chunks.
- **Tool calls.** Each call appears as soon as the model starts writing it, with a kind the editor
  uses for its icon (`read`, `search`, `edit`, `delete`, `move`, `execute`, `fetch` or `other`), a
  one-line title, the files it touches, its input, and then its status and output. Output past
  16 KiB is shortened and says so. When a `patch` is applied and its old and new text are known,
  the editor also gets a diff for each changed file.
- **Permissions.** Each action the gate asks about becomes a permission request with two options,
  Allow and Deny. Only Allow lets the action run. Deny, a dismissed request, an option Recodeing
  does not know, and a request still open when the turn ends all count as no.
- **Cancel.** A cancel stops the turn, sends what was already produced, and answers the prompt
  with the stop reason `cancelled`. The session takes the next prompt as usual.
- **File links.** A file link the editor attaches, for a file inside the project, is read the same
  way as an `@path` mention typed in the terminal. Other links become a line naming them; nothing
  is fetched.
- **Stop reasons.** `end_turn`, `cancelled`, `max_turn_requests` (the request limit),
  `max_tokens` (the model's output limit) and `refusal`. Any other failure is a JSON-RPC error
  whose `data.code` is Recodeing's error code.

## Limits

- Not yet tried in Zed or T3 Code. It was checked with the ACP SDK's own client, driving
  `recode acp` with a scripted model in a scratch folder
  (`crates/recode/tests/acp_cli.rs`), and `session/load` with plain JSON lines
  (`crates/recode/tests/acp_load.rs`), not with either editor.
- Protocol version 1 only. There is no session list, `session/resume`, modes, config options or usage
  updates. The editor has to know a conversation's id to open it, and you cannot change the model
  from the editor.
- `session/load` goes on with the model `recode acp` was started with, as `--resume` does, not with
  the one the conversation began with. Permission questions, notices and the answers to `/undo` and
  `/redo` are not saved, so they are not shown again. Images and documents are named, not shown, and
  text that looks like a credential is left out. The whole conversation is sent at once.
- A conversation that is open and idle in another process can be loaded. The one that writes first
  goes on. The other's next prompt is refused (`session_error`), and nothing is sent; loading the
  conversation again shows what was added, and it can go on.
- There is no `/rewind`: the protocol cannot take messages out of the editor's view. Use it in the
  terminal. `/undo` with a file attached is an ordinary prompt.
- Prompts take text and resource links. Images, audio and embedded file contents are refused.
- MCP servers the editor passes are not started; one line on stderr says so. Recodeing's own
  `--mcp-server` servers are not started by `recode acp` either. Extra folders the editor names
  (`additionalDirectories`) are not used.
- Recodeing reads and writes files on disk, not through the editor, so it does not see unsaved
  changes in an editor buffer, and it runs commands itself rather than in the editor's terminal.
- The model cannot ask multiple-choice questions, because ACP has no place for them outside a
  permission request. It asks in plain text, and you answer in your next prompt.
- Permissions are allow once or deny. There is no "always allow" from the editor; use gate rules
  in your settings for that.
- One prompt runs at a time in a session; a second one sent meanwhile is refused.
- After a turn ends in an error, or on `max_tokens`, `refusal` or the request limit, the session
  takes no more prompts, as in every Recodeing front end. Start a new thread.
- Compaction notices and usage meters are not sent to the editor. Notices go to stderr.
- The "Set up a model" step runs `recode setup`. A session uses the default it saved; it does
  not look for plans by itself.
- `recode capabilities` lists only what ACP offers for recovery (`recovery`), not the rest.
- The SDK (`agent-client-protocol`) is pinned to one version, because its API changes often. Each
  upgrade is deliberate work.

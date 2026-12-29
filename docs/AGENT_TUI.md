# Split-Screen QA Checklist TUI & `recode mcp serve`

Recodeing is a native compiled Rust binary (zero Node runtime required) with a built-in split-screen QA/gameplay checklist pane and one-command MCP server exposure so AI agents can inspect the screen, click or press keys deterministically, and check off verification items live.

## Ask a side question

In the interactive terminal, type `/side Which tests cover this change?` while the main
agent works or when it is idle. Ask a follow-up with another `/side <question>`. Use
`/side` to see the latest answer again. Only `/side send` shares that answer with the
main agent, once, as untrusted text. During a turn it joins the steering queue.
`/side clear` asks the current question to stop and drops the helper's conversation.
Ctrl-C still targets the main turn.

**Limits.** This read-only helper uses the selected model and shares the main budget.
It can read allowed project files. It cannot run shell commands, write files, call MCP
or delegate. It starts with up to 16 KiB of recent chat text from the latest turn
boundary, including the current question when available. Live tool output and private
reasoning are excluded. Follow-ups stay in memory. Each thread allows 12 questions,
each up to 4 KiB and six model requests. The answer preview is capped at 8 KiB.
Clearing a thread cannot undo a provider request that has already been sent.

## Split-Screen Checklist TUI (`--checklist`)

Launch the TUI with any standard Markdown task list:

```sh
recode --checklist QA_CHECKLIST.md --mcp
```

- **Left pane (36% width on terminals >= 60 cols):** Displays checklist title, progress bar, section headers (`##`), item IDs (`#1`, `#2`, ...), status icons, selected-row details, and keyboard hints.
- **Right pane:** Runs your interactive AI agent conversation as usual.
- **Built-in agent tools:** When `--checklist` (or `/checklist load <FILE>`) is active, the agent receives `checklist_read` and `checklist_update`. Whenever the agent calls `checklist_update`, it persists the Markdown change atomically to disk and ticks the left pane live.

### Markdown Syntax

```markdown
# Visual Regression & World QA

## Spawn & Camera
- [ ] Frame rate stays >= 60fps
- [~] Compare screenshot delta
  > Running baseline capture
- [x] HUD contrast legible
- [!] Villager trade room reachable
  > Door hinge blocked at chunk (-2, 4)
- [-] Software WebGL fallback
```

Markers: `[ ]` (`pending`), `[~]` (`running`), `[x]` (`pass`), `[!]` (`fail`), `[-]` (`skip`), with optional `  > evidence` line beneath any item.

### Keyboard & Slash Controls

- `Ctrl-B` or `Tab` (when prompt input is empty): focus the checklist pane (`Tab` / `Esc` / `Ctrl-B` returns to the prompt).
- Inside the checklist pane: `j`/`k` or `Down`/`Up` move selection; `Space` cycles status; `x`/`p` marks `pass`, `!`/`f` marks `fail`, `r` marks `running`, `-` marks `skip`, `0` resets to `pending`; `Enter` switches to the agent and asks it to verify that item with `checklist_update`.
- Slash commands:
  - `/model` (or `/models`): open the interactive model & provider picker modal (`↑`/`↓` + `Enter`), or pass `/model <provider/model | index>` directly.
  - `/resume`: open an interactive picker of the project's 12 newest saved conversations (takes) or pass `/resume <take-id | index>` to reload its full history live.
  - `/effort`: pick or set reasoning effort (`auto`, `none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`).
  - `/access [ask | project | full]`: say or change [what the agent may do without asking](REFERENCE.md#how-much-the-agent-may-do), for this conversation and the next ones.
  - `/until <check-command> [--lock-tests] [--sandboxed] [--minutes N]` (or `/until off`): arm or disarm the autonomous Keep-Rolling verification loop mid-conversation.
  - `/web` (or `/studio`): teleport the active saved conversation directly into Web / Desktop Studio with auto-resume.
  - `/undo [list | id]` and `/redo`: revert or re-apply the files of a turn, not an app's saved data (stored outside the repo so `git status` stays clean, even in non-Git projects). Refused while a turn runs in the project, also in another process. A turn in which Recodeing was killed goes back [up to the call that was running](REFERENCE.md#taking-back-a-turn), and you are told which one that was. `recode undo` does the same [from the command line](REFERENCE.md#taking-back-a-turn).
  - `/rewind [n] [chat]`: go back to before one of your messages, [files included](#going-back-with-rewind).
  - `/checklist`, `/checklist load <FILE>`, `/checklist pass|fail|run|skip|reset <ID> [evidence]`.
- MCP: `/mcp` lists this conversation's MCP servers, and `/mcp off <server>` or `/mcp on <server>` turns one off or on for it (see [turning a server off for one conversation](MCP_GUIDE.md#turn-a-server-off-for-one-conversation)).
- Riffs: `/name` or `/name arguments` runs the riff (skill) with that name for the turn (see [running a riff by name](REFERENCE.md#running-a-riff-by-name)). `Tab` completes riff names after the built-in commands, and `/help` lists them, marking a project's.

### Going back with `/rewind`

`/rewind` lists your messages, the newest first, with how many files changed since each. Choose one, and you are back
at the moment before you sent it:

| | What happens |
| --- | --- |
| Conversation | A new one goes on from there. The one you leave stays saved, and its `/resume` command is shown |
| Files | Those the agent's turns changed since go back, all of them or none. `/redo` brings them forward, until the next turn that changes files |
| Your message | It is in the input box, to change and send again |

`Enter` takes the files back too, and `C` leaves them as they are. `/rewind 2` goes back to before the second
message from the end without asking, and `/rewind 2 chat` does so for the conversation only. A conversation whose last
turn failed cannot go on; going back to before that turn is a way out.

**Your own work stays.** Files that no turn changed are not touched. If you changed a file after one of the
agent's turns that would be taken back, going back would lose that work, so nothing is written and you are told which file it is.
You can still go back in the conversation only.

**Limits:** what commands did outside the project stays done: a database, a push, a commit, an installed package.
What you changed in a file while a turn was running counts as that turn's. Files over 512 KB, or files
beyond the first 1,500 files or 16 MB that were changed by a shell command rather than a file tool, are not
kept; one that changed is named with that reason and left as it is. Files go back at most 100 turns.
Of a turn in which Recodeing was killed, what the call that was running changed is not known: it stays, and you are told.
Folders such as `node_modules`, `target` and `dist` are not covered [when Git ignores them](REFERENCE.md#taking-back-a-turn) or the
project has no repository, nor are changes from version 1.31.0 or earlier. A message sent
while the agent was working cannot be chosen. The new conversation counts what the old one spent toward a
[spend ceiling](REFERENCE.md#spend-ceiling). Files do not go back while a turn runs in the project, in this window or
another one; the conversation alone can. A turn started with `--no-save` elsewhere is not noticed, and an idle session in
the same project does not notice that files went back.

## Expose Any TUI over MCP (`recode mcp serve`)

Run as a headless stdio MCP server backed by `ratatui`'s `TestBackend`:

```sh
recode mcp serve --checklist QA_CHECKLIST.md
```

Or attach over the private Unix domain socket printed when launching `recode --mcp`:

```sh
recode mcp serve --attach /path/to/cache/run/tui-12345.sock
```

Example MCP client config (`~/.config/recode/settings.json` or Claude/Cursor):

```json
{
  "mcp": {
    "servers": {
      "recode-tui": {
        "command": "recode",
        "args": ["mcp", "serve", "--checklist", "QA_CHECKLIST.md"]
      }
    }
  }
}
```

### Exposed MCP Tools

| Tool | Read-only | Purpose |
| --- | --- | --- |
| `tui_snapshot` | Yes | Returns ANSI-free `screen` lines, `components` bounds, `focus`, `input`, `checklist`, and `recent_entries`. |
| `tui_act` | No | Executes ordered `steps` (`press`, `type`, `click`, `wheel`, `focus`, `set_checklist_status`) and returns a fresh snapshot. |
| `tui_find` | Yes | Finds exact `(x, y)` grid coordinates for visible screen text. |
| `tui_cell` | Yes | Returns symbol and fg/bg styles for grid cell `(x, y)`. |
| `checklist_read` | Yes | Returns structured checklist items, statuses, evidence, and completion summary. |
| `checklist_update` | No | Updates an item (`pending`/`running`/`pass`/`fail`/`skip`), redacts evidence, and writes atomically to disk. |

## Limits

- **Background:** the terminal UI paints the theme's background over the whole screen, so contrast does not depend on the terminal's colours; a translucent terminal background no longer shows through.
- **Reply formatting:** replies show headings, bold, inline code, bullets and fenced code. Tables, links, italics and nested formatting show as plain text.
- **Tool lines:** each tool call shows one line of its result. A finished command shows how it ended (`exit 0`, `timed out`, or `exit code unknown` when no exit code was observed) and the last line it printed; a failed tool is marked `✗`. The full output goes to the model, not the screen.
- **Context size:** the top line shows the context used and the window only when the provider reported both; otherwise it shows nothing rather than a guess.
- **Small screens:** below 40 columns or 12 rows the prompt loses its border, and the top line carries the gate, an open network and `unplugged`. Each part of that line shows whole or not at all, in this order: those three, then the context size, then the `recode` wordmark, then the project. Only when the line is narrower than those three together (21 columns, or 33 with the network open) is their end cut.
- **Unix socket attach:** `recode --mcp`, `--mcp-socket`, and `recode mcp serve --attach` use Unix domain sockets (`0700` parent dir, `0600` socket file) and require macOS/Linux; non-Unix builds report an explicit error. Headless `recode mcp serve` works everywhere via stdio JSON-RPC.
- **Screen-grid bounds:** `tui_find` and `tui_cell` match exact single-line substrings rendered inside `width` (`20..400`) × `height` (`6..200`); split-screen layout activates when terminal width is `>= 60` columns and height `>= 8` rows.
- **Riff list:** the TUI asks which riffs exist when it starts and after each turn, so a riff added in between can't be run as a bare `/name`, completed or listed until the next turn ends; `/name arguments` runs it at once. A built-in command wins over a riff with the same name.
- **Checklist file bounds:** Markdown checklists are bounded to `2 MiB` and store single-line sanitized/redacted `  > evidence` quotes directly below items; recognized secrets in evidence are redacted via `recode_tape::redact::redact_string` before hitting disk, though unknown custom secret formats may not be matched.
- **No external TypeScript runtime compilation:** `recode` compiles natively via Cargo to machine code rather than bundling `scriptc`; `recode mcp serve` exposes the Recode TUI and QA checklist directly over standard MCP stdio JSON-RPC.

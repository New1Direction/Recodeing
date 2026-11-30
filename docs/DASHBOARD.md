# Live dashboard and editor launchers

The dashboard is a local browser view of **one normal Recodeing conversation**. Before you start,
it shows the selected project, model source, permission mode and command sandbox. During a task,
it shows messages, tool activity, questions, approvals and reported usage. A short work receipt
summarizes observed activity when a turn ends.

![The Recodeing v0.2.0 dashboard showing the workspace sidebar, orb brand, and structured demo turn.](assets/live-dashboard.png)

*Screenshot from the local `v0.2.0` offline demo. Real-time token streaming, multi-tab Files editing, Git Worktree threads, and strict-CSP Browser OS mode are built in.*

## Try it without an AI account

From the repository root, build the binary (or install via `brew` / `curl | sh` / `bunx recodeing`) and start the offline demo:

```sh
cargo build --locked
./target/debug/recode dashboard --demo
# Or open directly in a frameless standalone window:
./target/debug/recode desktop --demo
```

Open the private link printed in the terminal (or wait for `recode desktop` to open it automatically). Click **Try the demo**, send the suggested task,
and answer the database question. You can also explore **Files** (`⌘L` to send highlighted code to Chat, `⌘S` to save), **History** (spawn isolated Git Worktree threads and click **Diff** / **Open PR**), or try the zero-install [Browser OS](https://new1direction.github.io/Recodeing/) (`?mode=web`). The demo answer is scripted: this checks the interface, not model
quality. No AI provider is contacted. The demo uses a separate temporary project and deletes it
when the listener exits normally. Keep the launching terminal open; after the session ends, press
Ctrl-C there to stop the listener. Add `--exit-after-session` to stop the listener automatically
when the one browser session ends. An abrupt process termination may leave the temporary directory
behind. Starting another session requires running the command again.

The demo still requires a built `recode` binary; it is not an installer or a new-project wizard.
For a custom script, `recode dashboard --project /path/to/project --mock script.json` runs a
scripted mock in that project. A custom mock can request tool actions, subject to the gate rules.

For a real model, select your project, provider and model, and set the provider's credentials in
your environment:

```sh
./target/debug/recode dashboard --project /path/to/project \
  --provider openai --model YOUR_OPENAI_MODEL
```

`RECODE_MODEL` can supply the model instead of `--model`; the demo and `--mock` do not use it.
The default provider is Anthropic. Local OpenAI-compatible servers and OpenRouter are also
selectable; the chat adapter has scripted-server coverage, not real-service compatibility
verification. The link is local to the machine running the command. The terminal launcher does
not automatically open it.

## Before you send a task

Review the project, provider and model displayed on the page. These are the selected settings, not
proof that the provider, credentials, model or sandbox are available. A real provider can receive
relevant project content and may charge for calls. The dashboard starts the child with `--no-save
--gate ask --booth required`. User-configured gate rules can still permit calls without a question.

The required command sandbox restricts writes and network where available, but does not restrict
reads; if it cannot be applied, the command is refused. It does not confine provider requests or
turn project files into a security boundary. See [safety and boundaries](SAFETY.md).

## Use the live session

The composer can queue a turn or steer the current turn. Steering is delivered only after the
current model reply and its tool results, and can lead to additional model calls. A permission
request shows the complete proposed call in a scrollable panel. **Allow once** covers that one
call; **Deny** refuses it. Dismissing a choice stops an unanswered choice turn; dismissing a
permission request refuses that call. An approval does not guarantee that the files or environment
stay unchanged while you review it.

**Stop turn** requests cancellation and ends the session; effects already started may remain.
**End session** discards undelivered queued messages and allows the active turn to finish; it may
still issue further model calls or run tools. A question may still need an answer.

Closing or refreshing the browser interrupts the session. The page asks the browser to warn you
while connected, but the browser or operating system may suppress the warning. There is no
reconnection, automatic retry or rollback; inspect the project and any ongoing work before retrying.

## Understand the work receipt

The receipt reports the turn's observed status and up to 64 tool calls as proposed, started,
blocked, reporting success or reporting an error. It can show paths named in successful tool
inputs and links back to the activity stream. A reported success is the tool's report, not an
independent verification. A command or other tool may affect files beyond named inputs. The
receipt does not establish a complete list of changes, identify which checks ran, or prove that a
task succeeded. Missing or interrupted outcomes remain unknown. Review the project and the tool
results before relying on them.

**Limits:** The receipt is held in the page's memory, is not a saved audit, and does not provide a
complete diff or test provenance. Displayed activity can be redacted, shortened or removed from
the view. If a queued task has not yet been accepted when the connection ends, its outcome may not
appear as a separate receipt.

## VS Code

The extension is included in [`integrations/vscode`](../integrations/vscode). Build `recode` first
and put it on your `PATH`, or configure the executable's absolute path. For a local development
installation on Linux/macOS, from the repository root:

```sh
mkdir -p "$HOME/.vscode/extensions/recodeing-local.recodeing-0.1.0"
cp -R integrations/vscode/. "$HOME/.vscode/extensions/recodeing-local.recodeing-0.1.0/"
```

Reload VS Code and use **Recodeing: Try Offline Demo** from the command palette, or open a trusted
project and choose **Recodeing: Open Live Dashboard** or **Recodeing: Open Agent Terminal**. When
multiple folders are open, choose the project explicitly. The dashboard command opens a terminal
with the private link; the agent terminal starts an interactive session with `--gate ask --booth
required`. Settings under `recode.executable`, `recode.provider`, and `recode.model` are
machine-scoped. A blank model uses `RECODE_MODEL`. The executable must be trusted and available
where the extension host runs.

To ask about selected code, select text in a local project file and choose **Recodeing: Ask About
Selection** from the editor context menu or command palette. The extension opens a dashboard
showing the excerpt and its file and lines. Review it, choose **Add selection to task**, write or
edit your question, and press **Send task**. The excerpt is not sent to the model until those
steps. Unsaved text is labeled; it may differ from the file on disk.

The excerpt travels to the local launcher over a pipe, rather than in process arguments or a
selection file. Recognized credentials are redacted before display, but redaction may miss private
information; review the text before adding it. The project file path must be relative, outside
sensitive paths such as `.env`, and at most 1 KiB; the selection is limited to 8 KiB. The extension
requires a trusted, local `file` workspace, allows at most three selection dashboards at once, and
does not send the whole active file automatically. Closing the selection session stops its listener.

You can also open `integrations/vscode` in VS Code and press F5 to run an extension-development
host. The launcher accepts one `recode-editor-context@v1` JSON line up to 32 KiB followed by EOF;
it rejects duplicate fields, invalid paths and out-of-range selections. A sender that never closes
stdin can leave the launcher waiting; the extension closes it after sending. The extension uses
separate process arguments and a local pipe, but the selected executable must itself be trusted.

## Neovim

With Neovim 0.11 or newer, add `integrations/nvim` to its runtime path before plugins load. For
example, in `init.lua`:

```lua
vim.opt.runtimepath:append('/path/to/Recodeing/integrations/nvim')
require('recode').setup({
  executable = '/path/to/Recodeing/target/debug/recode',
  provider = 'openai',
  model = 'YOUR_OPENAI_MODEL',
})
```

Use `:RecodeDemo` for the offline demo, `:RecodeDashboard` for the browser link, or `:Recode` for
the interactive agent. They run in a terminal split; the live commands use Neovim's current
working directory. You may leave `model` empty to use `RECODE_MODEL`. The plugin does not send
your active file or selection.

## Local access and limits

The listener binds only to `127.0.0.1`. It checks the exact host and browser origin and requires a
fresh, unpredictable capability in the link. The browser removes the fragment from the displayed
URL and keeps it in memory for its WebSocket handshake. The link authorizes **one** connection:
do not share it or publish the launching terminal's output. These measures reduce accidental
cross-site access; they do not protect against malicious software or browser extensions running
as the same user. Do not expose or proxy the listener to a network.

There is one live agent; the dashboard does not display local swarms or durable goals.
Conversations are not saved or resumed by this dashboard, and it has no attachments, nested-agent
views, or automatic recovery.
The page holds up to 400 displayed timeline entries, shortens long tool output for display, and
keeps permission details in full within the CLI's 16 KiB review limit. The bridge accepts input
lines up to 16 KiB and at most 256 KiB per session, retaining room for a stop request; output lines
are limited to 1 MiB and 10,000 events. When input is rejected, stop or close the session and
inspect the project. Unknown context, usage, and cost remain unknown; the CLI does not currently
calculate actual cost.

The VS Code integration has automated launcher tests, but has not been tested in an installed
VS Code host. Neovim launchers were exercised in a headless Neovim instance. Neither integration
provides in-editor diffs, diagnostics, or a hosted extension marketplace package. The dashboard's
local browser tests use scripted mock responses; no live provider was tested. Astryx's composable,
accessible, token-based design principles informed the UI; its React components are not bundled.

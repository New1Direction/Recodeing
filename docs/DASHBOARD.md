# Live dashboard and editor launchers

The live dashboard is a local browser view of **one normal Recodeing conversation**. It shows
completed agent messages, tool activity, the queue and reported usage. You can send tasks, steer
the current turn, answer questions, approve or deny a single tool call, request a stop, and finish
the session. The dashboard launches the existing agent; it is not a simulation.

![The live dashboard waiting for a task in an offline scripted session.](assets/live-dashboard.png)

*Screenshot from the local mock. Model responses are buffered until complete; this is not a
token-by-token stream.*

## Try it without an AI account

From the repository root, build the binary and start a dashboard using a scripted question:

```sh
cargo build --locked
./target/debug/recode dashboard --project "$PWD" --mock examples/mock-ask-choice.json
```

Open the private link printed in that terminal, keep the terminal open, and send a task. The mock
asks which database to use. Your choice is sent to the agent, which returns a fixed response. This
checks the interface, not model quality. After the session ends, press Ctrl-C in the launching
terminal to stop the listener. To start another session, run the command again.

For a real model, choose your provider and model, and set its credentials in your environment:

```sh
./target/debug/recode dashboard --project /path/to/project \
  --provider openai --model YOUR_OPENAI_MODEL
```

`RECODE_MODEL` can supply the model instead of `--model`; `--mock` does not use it. The default
provider is Anthropic. Local OpenAI-compatible servers and OpenRouter are also selectable; the chat
adapter has scripted-server coverage, not real-service compatibility verification. The link is
local to the machine running the command: there is no hosted service or automatic browser launch.

## Use the live session

The composer can queue a turn or steer the current turn. Steering is delivered only after the
current model reply and its tool results, and can lead to additional model calls. A permission
request shows the complete proposed call in a scrollable panel. **Allow once** covers that one
call; **Deny** refuses it. Dismissing a choice stops an unanswered choice turn; dismissing a
permission request refuses that call. An approval does not guarantee that the files or environment
stay unchanged while you review it.

**Stop turn** requests cancellation and ends the session; effects already started may remain.
**End session** discards
undelivered queued messages and allows the active turn to finish; it may still issue further model
calls or run tools. A question may still need an answer. Closing or refreshing the browser
interrupts the session; inspect the project and any ongoing work before retrying. The dashboard
does not reconnect or rerun the task automatically.

The dashboard starts the child with `--no-save --gate ask --booth required`. User-configured gate
rules can still permit calls without a question. The required command sandbox restricts writes
and network where available, but does not restrict reads; if it cannot be applied, the command is
refused. The sandbox does not confine provider requests or turn project files into a security
boundary. Relevant project data can reach the selected provider and may incur charges.

## VS Code

The extension is included in [`integrations/vscode`](../integrations/vscode). Build `recode` first
and put it on your `PATH`, or configure the executable's absolute path. For a local development
installation on Linux/macOS, from the repository root:

```sh
mkdir -p "$HOME/.vscode/extensions/recodeing-local.recodeing-0.1.0"
cp -R integrations/vscode/. "$HOME/.vscode/extensions/recodeing-local.recodeing-0.1.0/"
```

Reload VS Code, open a trusted project, and choose **Recodeing: Open Live Dashboard** or
**Recodeing: Open Agent Terminal** from the command palette. When multiple folders are open, choose
the project explicitly. The dashboard command opens a terminal with the private link; the agent
terminal starts an interactive session with `--gate ask --booth required`. Settings under
`recode.executable`, `recode.provider`, and `recode.model` are machine-scoped. A blank model uses
`RECODE_MODEL`. The executable must be trusted and available where the extension host runs.

You can also open `integrations/vscode` in VS Code and press F5 to run an extension-development
host. The extension launches the CLI as a process with separate arguments; it does not send the
active file or selection automatically.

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

Use `:RecodeDashboard` for the browser link or `:Recode` for the interactive agent. Both run in a
terminal split using Neovim's current working directory. You may leave `model` empty to use
`RECODE_MODEL`. The plugin does not send your active file or selection automatically.

## Local access and limits

The listener binds only to `127.0.0.1`. It checks the exact host and browser origin and requires a
fresh, unpredictable capability in the link. The browser removes the fragment from the displayed
URL and keeps it in memory for its WebSocket handshake. The link authorizes **one** connection:
do not share it or publish the launching terminal's output. These measures reduce accidental
cross-site access; they do not protect against malicious software or browser extensions running
as the same user. Do not expose or proxy the listener to a network.

There is one live agent, not a local swarm or an ImOrb goal. Conversations are not saved or
resumed by this dashboard, and it has no attachments, nested-agent views, or automatic recovery.
The page holds up to 400 displayed timeline entries, shortens long tool output for display, and
keeps permission details in full within the CLI's 16 KiB review limit. The bridge accepts input
lines up to 16 KiB and at most 256 KiB per session, retaining room for a stop request; output lines
are limited to 1 MiB and 10,000 events. When input is rejected, stop or close the session and
inspect the project. Unknown context, usage, and cost remain unknown; the CLI does not currently
calculate actual cost.

The VS Code integration has automated launcher tests, but has not been tested in an installed
VS Code host. Neovim launchers were exercised in a headless Neovim instance. Neither integration
provides in-editor diffs, diagnostics, selected-file context, or a hosted extension marketplace
package. The dashboard's local browser tests use scripted mock responses; no live provider was
tested. Astryx's composable, accessible, token-based design principles informed the UI; its React
components are not bundled.

# Use a Claude plan instead of an API key

Recodeing can send its model requests through your Claude Pro, Max, or Ultra plan by running your
local Claude Code CLI (`claude`). You sign in once with `claude auth login` in your terminal, and
Recodeing runs `claude` as an isolated model harness over its `stream-json` control protocol. No
API key is involved, and Recodeing never reads or stores Claude OAuth credentials itself.

This is the provider `claude-agent`. It is separate from `anthropic`, which uses an API key.
Recodeing never switches between the two on its own.

What was verified, and how: the adapter, CLI, and server routes are covered by tests that run
against a local fake `claude` executable (`cargo test -p recode-llm claude_agent`,
`cargo test -p recode-server claude_agent`, `cargo test -p recode --test claude_agent_cli`), plus
a read-only `recode --provider claude-agent --doctor` check on the host machine. See
[Limits](#limits).

## Connect

1. Install Claude Code (`2.1.248` or later) and sign in:
   ```sh
   claude auth login
   ```
2. Start the dashboard (`recode dashboard`) and open **Models**.
3. Choose **Claude plan** and click **Connect Claude Code**.

Recodeing runs a zero-token `initialize` check against `claude`, confirms the version and login,
and saves the discovered model list (without any secrets) to `claude-agent.json`.

## Use it

In the dashboard, pick one of your Claude plan's models (for example `opus`, `sonnet`, or
`haiku`) in the Models panel. The list is what your `claude` offers now: it is asked again
[by itself](DASHBOARD.md#which-models-are-offered), so a model that came with an update of Claude Code is there without connecting again.

From the command line:

```sh
recode --provider claude-agent --model sonnet --gate ask --booth required
```

`--model` is required (for example `opus`, `sonnet`, `haiku`, `fable`, or a full model id). You
can override which binary Recodeing launches with `RECODE_CLAUDE_PATH`.

If `claude` is missing or not logged in, `--provider claude-agent` stops and says so. It never
uses `ANTHROPIC_API_KEY`.

## How isolation works

Recodeing spawns `claude` with Claude Code's built-in tools, `.claude` settings, `CLAUDE.md`
auto-discovery, auto-memory, auto-compaction, hooks, and fallback behaviors turned off:

- Recodeing's own tools are offered through Claude Code's SDK MCP server protocol
  (`mcp__recode__*`), so every tool call still crosses Recodeing's gate and sandbox.
- Recodeing's history remains authoritative. Switching between models or resuming a conversation
  sends a `<conversation-checkpoint>` catch-up message to a fresh `claude` process.
- Bounce requests (summaries) run in throwaway processes so they do not disturb the main
  session.
- Claude Code's prompt offers the model a scratchpad folder for throwaway files. Recodeing makes a
  fresh folder in the system temporary folder for each connection (`recode-scratch-*`), passes it
  to `claude` as `CLAUDE_CODE_TMPDIR` so the scratchpad lives under it, and removes it when the
  connection closes. `write_file` and `read_file` work inside that folder; see
  [TOOLS.md](TOOLS.md).

## What is kept on disk

One non-secret file: `~/.local/share/recode/claude-agent.json` (under `RECODE_HOME/data` when
set), mode `0600`. It holds only `enabled`, the reported `claude` version, display account info
(email / subscription tier), and the discovered model list.

No OAuth token or API key is ever read from `~/.claude/.credentials.json` or stored by Recodeing.

## Disconnect

In the Models panel, choose **Disconnect** under **Claude plan**. Recodeing removes
`claude-agent.json`. Your `claude auth login` session in Claude Code itself is untouched.

## Limits

- **Local `claude` binary required:** `claude` (`>= 2.1.248`) must be installed and signed in via
  `claude auth login` on the same machine. This does not work in remote or hosted environments
  without a local `claude` CLI.
- **No direct Anthropic API fallback:** `--provider claude-agent` never reads `ANTHROPIC_API_KEY`
  and never falls back to the `anthropic` connection.
- **Cost estimates.** The meter uses the model's list prices. It cannot see your plan charges.
  Five-minute cache writes use the listed short rate. One-hour writes cost twice the input
  rate. A positive write count with no reliable lifetime breakdown leaves the cost unknown.
- **Sampling parameters:** `temperature`, `top_p`, `top_k`, and stop sequences are not forwarded
  to `claude`.
- **Scratch folder:** only `write_file` and `read_file` reach it, only for the main
  conversation, and only while the connection is open. A Recodeing process that is killed leaves
  the folder behind in the system temporary folder. If that folder cannot be made, `claude` keeps
  its own default and the scratchpad is outside what the file tools can reach, as before.
- **Claude Code features intentionally disabled:** Claude Code's built-in tools, hooks, skills,
  auto-memory, and `/usage` commands do not run inside Recodeing; Recodeing's own gate, tools,
  and history govern every turn.

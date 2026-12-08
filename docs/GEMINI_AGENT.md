# Use a Google / Gemini plan instead of an API key

Recodeing can send its Gemini requests through your local Gemini CLI (`gemini`) Google sign-in
so you do not need to paste a `GEMINI_API_KEY`. You sign in once in `gemini` (choosing **Login
with Google**), and Recodeing runs `gemini` as an isolated headless worker over
`--output-format stream-json` with an ephemeral localhost MCP bridge for Recodeing's tools. No
OAuth tokens or API keys are read or copied by Recodeing.

This is the provider `gemini-agent`. It is separate from `gemini`, which uses a direct
`GEMINI_API_KEY` or `GOOGLE_API_KEY`. Recodeing never switches between the two on its own.

What was verified, and how: the adapter, CLI, and server routes are covered by tests that run
against a local fake `gemini` executable (`cargo test -p recode-llm gemini_agent`,
`cargo test -p recode-server gemini_agent`, `cargo test -p recode --test gemini_agent_cli`), plus
`recode --provider gemini-agent --doctor` on the host machine. See [Limits](#limits).

## Connect

1. Install the Gemini CLI and sign in with your Google account:
   ```sh
   npm install -g @google/gemini-cli
   gemini
   ```
   Choose **Login with Google** when prompted (or run `/auth` inside `gemini`).
2. Start Recodeing (`recode open` or `recode dashboard`) and open **Models**.
3. Choose **Gemini plan** and click **Connect Gemini CLI**.

Recodeing checks `gemini --version` and reads only the non-secret login metadata in
`~/.gemini/google_accounts.json` and `~/.gemini/settings.json` (`security.auth.selectedType`), then
saves the discovered model list (without any secrets) to `gemini-agent.json`.

## Use it

In the dashboard or Swarms, pick any model under **Gemini plan** (including **Gemini 4 Neon**), or
click the one-click **Opus 5.5 + Gemini 4 Neon** / **Gemini 4 Neon + Opus 5.5** pairing buttons
— they work with **Claude plan (`claude-agent`) + Gemini plan (`gemini-agent`)** automatically.

From the command line:

```sh
recode --provider gemini-agent --gate ask --booth required
```

You can also pass `--pair opus+neon` or `--pair neon+opus`; if `GEMINI_API_KEY` is unset and
`gemini-agent` is connected, `--pair` automatically selects `gemini-agent` for the Neon side.
Override the binary path with `RECODE_GEMINI_PATH` if needed.

If `gemini` is missing or not logged in with Google, `--provider gemini-agent` stops and says so.
It never falls back to `GEMINI_API_KEY`.

## How isolation works

Recodeing spawns `gemini` with built-in core tools disabled (`"tools": { "core": [] }` via
`GEMINI_CLI_SYSTEM_SETTINGS_PATH`) and strips `GEMINI_API_KEY` and `GOOGLE_API_KEY` from the
child environment:

- Recodeing's own tools are offered over an authenticated ephemeral `127.0.0.1` Streamable HTTP
  MCP bridge (`mcp_recode_*`), so every file edit and command still crosses Recodeing's gate and
  sandbox.
- Recodeing's history remains authoritative. Sequential main-channel turns pass `--resume
  <session_id>` while provider switches and branched turns hand off a `<conversation-checkpoint>`.

## What is kept on disk

One non-secret file: `~/.local/share/recode/gemini-agent.json` (under `RECODE_HOME/data` when
set), mode `0600`. It holds only `enabled`, the reported `gemini` version, display account info
(email / auth type), and the offered model list.

No OAuth token or credential file (`~/.gemini/oauth_creds.json`) is ever read or stored by Recodeing.

## Disconnect

In the Models panel, choose **Disconnect** under **Gemini plan**. Recodeing removes
`gemini-agent.json`. Your `gemini` session in Gemini CLI itself is untouched.

## Limits

- **Local `gemini` binary required:** `gemini` must be installed and signed in via **Login with
  Google** (or Vertex/Cloud credentials, not `gemini-api-key`) on the same machine.
- **No direct Gemini API fallback:** `--provider gemini-agent` strips `GEMINI_API_KEY` and
  `GOOGLE_API_KEY` and never falls back to the `gemini` API-key connection.
- **Cost is unknown:** Gemini CLI plan usage has no per-token dollar price here; cost is shown as
  unknown (`None`), not as zero.

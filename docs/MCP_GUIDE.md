# Connect tools with MCP

MCP is a way to give the regular Recodeing agent tools from another program or service. For
example, an MCP server might offer tools for a database or a development service. You choose
which configured servers to start; the agent can then request their tools through the permission
gate.

![You review a server, Recodeing starts it, and the agent requests a tool through the permission gate. The server returns a result.](assets/mcp-flow.svg)

The server is a separate program or service. Starting a local server can itself run code and
access your files or network, before any tool call reaches the gate. Review its source and
configuration as you would any program you choose to run.

## Try it without an AI account

This demo runs a test server and a fixed mock response. It uses a temporary settings directory,
does not connect to a model, and does not change your normal Recodeing settings. You need Rust,
Cargo, a C/C++ toolchain, and Python 3. Run this from the Recodeing checkout:

```sh
(
  set -e
  RECODE_CHECKOUT="$PWD"
  cargo build --locked -p recode -p recode-mcp --bin recode --bin recode-mcp-fake-server
  RECODE_DEMO="$(mktemp -d)"
  export RECODE_HOME="$RECODE_DEMO/home"
  mkdir -p "$RECODE_HOME/config" "$RECODE_DEMO/project"
  python3 - "$RECODE_HOME/config/settings.json" "$RECODE_CHECKOUT/target/debug/recode-mcp-fake-server" <<'PY'
import json, sys
with open(sys.argv[1], "w", encoding="utf-8") as settings:
    json.dump({"mcp": {"servers": {"demo": {
        "command": sys.argv[2], "include_tools": ["echo"]
    }}}}, settings)
PY
  cd "$RECODE_DEMO/project"
  "$RECODE_CHECKOUT/target/debug/recode" mcp inspect demo --personal
  "$RECODE_CHECKOUT/target/debug/recode" --no-save \
    --mock "$RECODE_CHECKOUT/examples/mock-mcp.json" \
    --mcp-server demo --gate free --stream-json -x "Try the MCP demo"
  printf 'Demo files: %s\n' "$RECODE_DEMO"
)
```

The inspection prints the server definition without starting it. The scripted run starts the
test server and calls its `echo` tool. In the JSON output, look for a `tool_result` containing
`hello from the demo`, followed by `MCP demo complete.` The demo uses the `free` gate and a
known test server; fixed mock responses do not measure model quality. The
temporary directory remains on disk; its path is printed so you can remove it when finished.

## 1-Click MCP Integrations Catalog (`recode mcp presets | add | remove`)

You can install curated personal MCP servers without hand-editing JSON — either from **✦ Studio → 🔌 1-Click Integrations (MCP)** in the dashboard/macOS app or from the CLI:

```sh
recode mcp presets
recode mcp add playwright
recode mcp add github --secret ghp_your_token
recode mcp remove github
```

Built-in presets include `github`, `playwright`, `marrow`, `postgres`, `sqlite`, `linear`, `sentry`, `stripe`, and `recode-tui`. When `--secret` is provided (or pasted in Studio), the credential is saved inside the owner-only (`0600`) `mcp-secrets.json` lockbox in your Recodeing data directory while `settings.json` stores only a `${VAR_NAME}` reference.

### Marrow Browser

Install [Marrow](https://github.com/New1Direction/marrow/releases/tag/v0.4.0) on Linux or
Apple Silicon first. Put `marrow` on the PATH of the process running Recodeing. Choose
**Marrow Browser → Install** in Studio or run `recode mcp add marrow`. Both save the absolute
client path and the arguments `connect recodeing`. They leave a different existing configuration
alone. You can do this before the daemon starts.

Start `marrowd` separately with a dedicated browsing profile. Keep the vault key with
the daemon. For a custom socket, start the daemon with `--socket /absolute/path` and set
`MARROW_SOCKET` to the same path when starting Recodeing. The default is `/tmp/marrowd.sock`.
Check the connection and select the server in the CLI.

```sh
marrow doctor --json
recode mcp inspect marrow --personal
recode --mcp-server marrow --gate ask
```

The preset offers `open`, `snapshot`, `wait`, `act`, `preview`, `screenshot` and `stats`.
For agent requests that explicitly use Chromium, configure a Tier 3 browser on the daemon
and start the session with `RECODE_MARROW_TIER3=1 recode --mcp-server marrow --gate ask`.
Screenshots, Tier 3, automatic escalation and requests for visual rendering require this
opt-in. The usual MCP gate still applies. A refusal sends no action to Marrow.

**Limits.** Studio manages the preset. The CLI runs the tools. Recodeing checks the socket
type, ownership and privacy before sending an agent call. This cannot verify daemon health,
authenticate the peer or prevent a replacement after the check. The daemon controls its own
policies and existing tabs. For a native-only session, leave Chromium and automatic escalation
unconfigured on the daemon and use a fresh profile. The preset controls apply only to this
personal integration. The built-in browser and custom MCP definitions keep their own behavior.
Run `cargo test -p recode --test marrow` to check setup and refused calls with a local fixture.

## Choose where to configure a server

| Server | Configuration | What to review |
| --- | --- | --- |
| Personal | Your user settings, normally `~/.config/recode/settings.json` | Inspect the personal definition and explicitly select it. |
| Project | The project's `.recode/settings.json` | Trust the project's MCP settings and separately approve each server's reviewed definition. |

When `RECODE_HOME` is set, user settings are under `RECODE_HOME/config/settings.json`. A project
definition can combine with a user definition of the same name; inspect the merged definition
before approving it. For either type, configure only servers you trust. Adding a definition does
not start it.

## Use a personal server

Add a server to the `mcp.servers` object in your user settings. Preserve any existing settings;
this example shows the shape to add and uses a placeholder executable:

```json
{
  "mcp": {
    "servers": {
      "my_server": {
        "command": "/absolute/path/to/your/server",
        "args": []
      }
    }
  }
}
```

If the server supports reading its credential from an environment variable, its definition can
look like this. Use the variable name from that server's documentation:

```json
{
  "command": "/absolute/path/to/your/server",
  "args": [],
  "env": {
    "SERVICE_API_KEY": "${SERVICE_API_KEY}"
  }
}
```

Set the variable in your environment before starting Recodeing. The settings contain its name,
not the credential value.

From the directory where you intend to run the agent, inspect it without starting it:

```sh
recode mcp list --personal
recode mcp inspect my_server --personal
```

Read the command, arguments, environment references, and tool filter in the inspection. Copy its
`review_id` and start an interactive conversation from the same directory:

```sh
recode --mcp-server my_server --mcp-review-id REVIEW_ID_FROM_INSPECTION --gate ask
```

Set your provider key and pass `--provider` and `--model` if needed, as in
[getting started](GETTING_STARTED.md#3-use-a-model). The review ID is optional for personal
servers; when supplied, it binds the selection to the definition and working directory you
inspected. It does not bind the executable's contents or the values of environment variables.
The server starts before the first request, or [when one of its tools is first called](#when-a-server-starts). `--gate ask` asks about external tool calls in an
interactive session, unless a rule or remembered approval allows them. A one-shot run cannot
answer a prompt and refuses calls that need approval.

## When a server starts

The first time you use a server, it starts before the first request, because Recodeing has to ask it
which tools it has. The answer is saved. In your next conversations its tools are offered from that
list, and the server starts when one of them is first called. A server you select and do not use
costs no waiting and runs nothing.

- **Permission comes first.** The call goes through the gate, and only then does the server start. Trust
  and approval of a project server are checked again at that moment.
- **The tool must still be the same.** If the running server describes a tool differently than it was
  offered, or no longer has it, the call is not sent. The model is told and sees the new description.
- **A saved list counts for 24 hours**, for one project, and only for the exact definition it came from.
  After that, or when you change the definition, the server starts at once and is asked again.

`/mcp` shows such a server as `on-demand`. To start every selected server before the first request, as
earlier versions did, set `start` in your settings:

```json
{ "mcp": { "start": "now" } }
```

Use that while you are writing a server: with a saved list, a tool you have just added is not offered
until something starts the server. The lists are in `~/.cache/recode/mcp-tools`; deleting them is safe.

## Many tools

Up to 8 MCP tools, or 4 KB of descriptions, are sent with every request. The rest are held back. The model finds
them with `find_mcp_tools` and calls them through `use_mcp_tool`. The gate, your rules, approval
questions and the saved record all see the MCP tool itself, under its own name.

The list of tools a request sends stays the same when a tool is found. It is the first part of a request, so the
provider's prompt cache keeps working. What this saves is [measured here](../bench/mcp/README.md).

## Use a project server

From the project root, first inspect and record trust for the project's MCP settings. Copy the
`review_id` from the inspection into the grant command:

```sh
recode mcp project-trust inspect
recode mcp project-trust grant --review-id PROJECT_TRUST_REVIEW_ID
```

This trust is limited to MCP settings; it does not approve a server or enable project hooks.
Trusting the project's hooks and other settings is a separate grant with the inspection's
`settings_review_id` (see
[Trust a project's settings file](REFERENCE.md#trust-a-projects-settings-file)). Now
inspect the server's merged definition, copy its separate `review_id`, and approve it:

```sh
recode mcp inspect my_server
recode mcp approve my_server --review-id SERVER_REVIEW_ID
```

Trust and approval do not start the server. To use it, select it explicitly in an interactive
conversation from the project root:

```sh
recode --project-mcp-server my_server --gate ask
```

The CLI requires both decisions before starting the server and checks them again when offering
and calling its tools. Project MCP trust currently supports Unix. See the
[project trust reference](REFERENCE.md#trust-project-mcp-settings) for its scope and limits.

## Turn a server off for one conversation

In the terminal session or the TUI, enter `/mcp` to list this conversation's servers, each with
whether it is on, its state and how many tools it has. `/mcp off my_server` takes that server's
tools out of the conversation from the next model request, and `/mcp on my_server` offers them
again. A tool call to a server that is off is refused with its name, so the model can do without
it or ask you. A server that is off is not checked before a turn, so one that fails to start no
longer stops the conversation. Nothing is stopped: the server keeps running for the session.

The choice is saved with the conversation, so resuming it keeps the same servers off, and a
`/handoff` carries the choice to the new conversation.

**Limits:** Turning a server on offers only what your settings, project trust and approvals
already allow. A change of tools mid-conversation means the next request can't reuse the cached
prompt, so it costs more once. A server that was not ready when a turn started still ends that
conversation in this session, as before; turn it off at the start, then send your message. The
choice is by name, so a new server later given the same name starts off in that conversation. The
dashboard and `recode acp` have no MCP servers, so they have no `/mcp`.

## Stop using a server

Leave the conversation with `/quit`; Recodeing requests server shutdown on normal exit. For a
project server, remove its saved approval or the project's MCP trust when you no longer want
them:

```sh
recode mcp revoke my_server
recode mcp project-trust revoke
```

Revocation does not stop a server already running in another process or undo a call already sent.
Removing a personal server from your settings prevents it being selected in a future conversation.

## Publish pages from other agents

Recodeing can also be the server. `recode press mcp` offers the Pressings tools
([recode-pressing@v1](../spec/recode-pressing-v1.md)) to any agent that speaks MCP, so Claude Code,
Codex or another agent can publish a page that opens in Recodeing's Pressings gallery. Each
version records the name the agent's MCP client sends as its author: `claude-code` for Claude
Code, `codex-mcp-client` for Codex (checked with Claude Code 2.1.335 and Codex 0.174.0).

Claude Code:

```sh
claude mcp add pressings -- recode press mcp
```

Codex, in `~/.codex/config.toml`:

```toml
[mcp_servers.pressings]
command = "recode"
args = ["press", "mcp"]
```

The agent gets seven tools: `publish_pressing`, `edit_pressing`, `read_pressing`,
`list_pressings`, `get_pressing`, `delete_pressing` and `pressing_guide`. `recode press mcp`
starts the Pressings server in the background if it isn't running, so the links in its results
open. Set `RECODE_PRESS_AUTOSTART=0` to keep it from starting one. [PRESSINGS.md](PRESSINGS.md)
covers the gallery and the server.

Limits: an agent can publish, edit, read and list pressings, and ask for one to be deleted. It
cannot confirm a delete or share a page: the person does those in the gallery. `publish_pressing`
reads files from absolute paths with the permissions of the `recode press mcp` process, not the
agent's: its host's file rules never see those paths. It checks every file's size before reading
any, and refuses files in Recodeing's data folder (its keys, history and the Pressings folder),
files whose names look like they hold secrets (`.env`, `id_ed25519`, `*.pem` and the like), and
any file that holds the gallery token. Links work only on this Mac.

## Limits

- MCP tools are currently available to the normal agent, not local swarm roles or durable-goal workers.
  Select up to eight personal servers or eight project servers; do not mix both kinds in one run.
- A booth you required (`--booth required`, `--full-auto` or `booth.mode` in your settings file)
  cannot be combined with MCP server selection: the command booth cannot confine the server.
  Under the default booth, selected servers start with a notice that they are not confined;
  commands the agent runs stay confined. The permission gate applies to tool calls. A server that starts
  before the first request starts without a question; one that starts on a call starts after the gate allowed it.
- A saved tool list was checked for credentials when it was saved, against the values its environment
  had then. The list of the running server is checked against the current ones.
- If a server cannot start when a tool is called, that call fails with the reason, and the next message
  stops until you turn the server off with `/mcp off` or start a new conversation.
- Tool output and descriptions are external data. A server can change behavior without notice,
  and a call that was already sent may have an unknown outcome. Recodeing does not automatically
  retry it. Redaction is limited and may miss secrets or encoded values.
- A tool list is refused if a raw tool name, title, description, or schema key matches a known
  credential pattern, even if the tool is excluded by `include_tools`. After a refused refresh,
  server status reports the error and calls stay blocked until a clean list is received. This
  check can flag non-secrets and cannot find every secret.
- Simple string field declarations named `api_key` or `password`, including `format: "password"`,
  can be offered to the model. Definitions with defaults, examples, or other annotations may
  still be refused. Non-empty argument values under these names are blocked, even if the value is
  a placeholder such as `${API_KEY}`. Configure the server to read credentials from its own
  environment; a tool that requires a non-empty credential argument cannot be called that way.
- The CLI has no MCP OAuth login command. Review IDs do not verify server binaries, files, or
  environment values. Inspection is offline and cannot prove that a server will connect or is safe.

The [CLI reference](REFERENCE.md#inspect-mcp-configuration) has the full command, transport,
credential, monitoring, and shutdown limits.

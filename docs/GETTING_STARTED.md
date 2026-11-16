# Getting started

This guide takes you from a checkout to a local demo, then to an optional real conversation. The
demo is a useful first step: it uses fixed responses and does not contact an AI model.

## 1. Build the command

You need Rust 1.92 or newer, Cargo, and a C/C++ toolchain. From the Recodeing checkout:

```sh
cargo build --locked
RECODE_BIN="$PWD/target/debug/recode"
RECODE_CHECKOUT="$PWD"
"$RECODE_BIN" --doctor
```

This builds the terminal and the bundled workspace runtime. Cargo may download dependencies.
`--doctor` reports local configuration and native sandbox
capabilities without contacting a provider; it cannot confirm that an API key or model is valid.
Keep `RECODE_BIN` and `RECODE_CHECKOUT` in the same shell for the examples below.

### Try the dashboard offline

```sh
"$RECODE_BIN" dashboard --demo
```

Open the private link printed in the terminal, choose **Try the demo**, and send the suggested
task. Answer the question to see the scripted result. This uses a temporary project and no AI
provider; it exercises the interface rather than model quality. Keep the terminal open while
the dashboard is in use, then press Ctrl-C to stop the listener. An abrupt termination may leave
the temporary project behind. See the [dashboard guide](DASHBOARD.md) for permissions, editor
launchers, and receipt limits.

## 2. Try the swarm without an account

Create a disposable project containing one file:

```sh
RECODE_DEMO="$(mktemp -d)"
printf 'before\n' > "$RECODE_DEMO/hello.txt"
cd "$RECODE_DEMO"
"$RECODE_BIN" --no-save --swarm \
  --mock "$RECODE_CHECKOUT/examples/mock-swarm.json" \
  -x "Update hello.txt"
cat hello.txt
```

The printed report identifies the swarm workspace, its work copy, and its diff. The original
`hello.txt` still says `before`; the scripted builder's proposal is in the work copy. The mock
is not an AI response and its success does not measure model quality. Copies and reports remain
on disk even with `--no-save`; remove the demo and workspace when you no longer need them.

## 3. Use a model

Choose a supported provider and, when it needs a key, set it in your environment using your usual
secure method. From the project you want to work on:

```sh
cd /path/to/your/project
"$RECODE_BIN" --provider openai --model YOUR_OPENAI_MODEL --gate ask --booth required
```

This starts an interactive conversation. Type a request and use `/quit` to leave. For Anthropic,
set `ANTHROPIC_API_KEY` (or `ANTHROPIC_AUTH_TOKEN`) and use
`--provider anthropic --model YOUR_ANTHROPIC_MODEL`. OpenAI uses `OPENAI_API_KEY`. Model
availability depends on your account, and calls can incur charges.

For a running OpenAI-compatible model server on this machine, use
`--provider local --model YOUR_MODEL_ID`. The default endpoint is `http://localhost:11434/v1`.
To use a different loopback port, set `RECODE_LOCAL_CHAT_URL`, for example
`http://127.0.0.1:1234/v1`. The endpoint cannot name a remote host, include credentials, or have
a query or fragment. Start the server and install its model separately. For OpenRouter, set
`OPENROUTER_API_KEY` and use `--provider openrouter --model PROVIDER/MODEL`.

**Provider limits:** The chat adapter uses buffered text and function calls, not live token
streaming, images, or reasoning controls. It has been tested with a scripted local server, not a
real model or gateway; compatible servers and model IDs may behave differently. If a provider
reports a different model ID, the agent stops before acting on its reply. It cannot detect a
provider's routing changes that are not reported in the response.

`--gate ask` asks before actions that change things when an interactive terminal is available.
`--booth required` refuses a command if the OS sandbox cannot be applied. These flags do not prevent
project information from being sent to the model provider, and the command sandbox restricts
writes and network, not reads. Review requested actions and results.

For one prompt, add `-x "YOUR REQUEST"`. One-shot mode cannot ask for approval: an action that
requires it is refused. To paste a multiline prompt interactively, enter `/paste`, paste the text,
and enter `/end` on its own line. `/cancel` discards a paste.

## 4. Choose a working style

| Option | What it does |
| --- | --- |
| No `--swarm` | A regular agent conversation. The default `--gate free` can edit files and run commands without asking. |
| `--gate ask` | In an interactive session, ask before actions that change things. One-shot mode refuses those requiring approval. |
| `--booth required` | Require the native sandbox for shell commands; it does not sandbox every part of the agent. |
| `--swarm` | Run the fixed team on separate copies and leave a proposal for review. |
| `imorb` | Plan and control a durable, budgeted goal using the included workspace runtime. |
| `--no-save` | Keep conversation history out of the local conversation store. Swarm workspaces can still remain on disk. |

For a real swarm task, add `--swarm -x "YOUR TASK"`; see the [swarm guide](SWARM_GUIDE.md).
Inspect the workspace before applying anything to the original project.

## Where next?

- [Learn the workflow](OVERVIEW.md) and [explore it visually](explorer.html).
- [Understand the trust boundaries](SAFETY.md).
- [Connect an MCP server](MCP_GUIDE.md), including a scripted demo without an AI account.
- [Look up all CLI options and limits](REFERENCE.md).

## Limits

Normal mode defaults to allowing changes and commands without asking, and commands are not
sandboxed by default. Model requests send conversation and relevant project information to the
provider. Copies can omit files, redaction does not catch every secret, and no model review or
check guarantees correctness. The detailed [reference](REFERENCE.md#limits) describes the
specific limits and platform requirements.

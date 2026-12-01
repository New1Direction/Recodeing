# Safety and boundaries

Recodeing can read project files, send relevant information to a model provider, and—in normal
mode—edit files or run commands. Choose the permissions and environment deliberately, and inspect
the result before relying on it.

## What goes where

| Part | What it can contain or do |
| --- | --- |
| Model provider | Receives the conversation and relevant project information needed for a request. Calls can incur charges. |
| Normal conversation | Uses the current project. The default `free` gate allows changes and commands without asking, subject to the built-in floor. |
| Opt-in read-only helper | Uses a filtered temporary local copy, shares the parent model-request budget, and can send task and file data to the model provider. The copy is not an OS sandbox. |
| Swarm base and work copies | Hold a filtered snapshot of project files. Investigators read the base; the builder edits the work copy. Copies alone are not a sandbox. |
| Optional check copy | Receives a copy of the proposal and runs your explicit command with a required OS sandbox or configured VM. |
| Retained host-check reference | Holds another private copy of regular files from before a host check, so a later plan can compare them. It is not an authenticated receipt. |
| Local conversation store | Saves conversations by default. `--no-save` disables conversation storage, but does not remove swarm workspaces. |
| Workspace host and orbs | Store goal state and evidence on the host and run work in configured containers. Model providers can receive relevant project data and scout reports. |

## Permissions are separate from isolation

`--gate ask` asks before changing actions when there is an interactive terminal. In one-shot mode,
changes requiring approval are refused. It does not stop all reads or stop the provider receiving
project context. `--gate workspace` and the default `--gate free` have different rules; see the
[reference](REFERENCE.md#try-it).

The gate treats external tools as having unverified effects, regardless of their own read-only
claims. By default, `ask` and `workspace` modes ask before those calls; configured rules or
remembered approvals can allow them. `free` allows them; `bypass` skips the core checks but still
runs hooks. `--mcp-server NAME` starts an explicitly selected personal server;
`--project-mcp-server NAME` requires MCP-only project trust and a separate approval of that
server's definition. MCP server processes are not confined by the gate or the command
booth, and can access resources available to the user.
The MCP library marks server-reported failures and errors after possible dispatch as having unknown
side effects; callers should stop and review before retrying.

`--booth required` requires the native sandbox for a normal shell command and refuses the command
if it cannot be applied. The sandbox restricts writes and network, not reads, and temporary
locations remain writable. `--booth auto` can run a command without confinement when the sandbox
is unavailable and reports that fallback. It is not equivalent to `required`. The CLI refuses to
combine `--booth required` with either MCP selection flag because the booth cannot confine MCP servers.

Swarm role agents have file tools but no shell. An explicit `--swarm-check` is separate: it runs
in a check copy with the required OS sandbox or a configured VM. A VM adds a different boundary,
but its QEMU, kernel, and other components are trusted; it is not independently audited and has no
hard host CPU or memory cap. Read the [VM limits](REFERENCE.md#disposable-vm-checks).

Durable goals use a workspace host, containers and a different verification model. Read the
[workspace guide](IMORB.md) and [runtime security limits](../orbd/docs/security-limitations.md)
before using it; a container and passing checks are not guarantees of safety or correctness.

## What a project cannot do on its own

A project you cloned is untrusted input. Opening it, in the terminal or the dashboard, does not
by itself run anything it ships or send your credentials anywhere it chooses:

| What the project ships | What happens |
| --- | --- |
| `routing.connections` in `.recode/settings.json` (a model address, key variable or extra headers) | Ignored, with a notice. Only your own settings file and the command line decide where a key is sent. |
| `ui.verify_command`, `ui.external_cli_worker`, escalation model settings | Ignored, with a notice. |
| `.recode/automations.json` with a command | Listed as not approved and never scheduled until you run it once from the dashboard. |
| Executables in `.recode/toolbox/` | Listed without being run. A description is read from a `# recode-tool:` comment line. A script runs only when you press Run. |
| `.recode`, or a file in it, as a symbolic link | The dashboard refuses to write through it. |

**Limits:** Other project settings still apply, including the gate mode, limits and theme, and
project MCP servers have their own trust step. The Claude and Codex command-line tools started
from the dashboard read the project's own configuration for those tools; Recodeing does not
check what they will run. Pi is started with its project-local files ignored unless the gate
mode is `free`. The hooks and gate rules editor in the dashboard saves to the project
settings file, but the agent in this build does not run or apply them. Instructions inside
project files, such as `AGENTS.md` and skills, are still read by the model.

## Copies, secrets, and handoff

The snapshot is filtered. Ignored files, binaries, symlinks, large files, and some sensitive
content may be missing, so an agent can work with an incomplete view. Redaction removes recognized
credential patterns before sending or saving text, but it cannot detect every secret. A local
worker's missing-file result does not prove the original file is absent.

Review the proposal, actual files, and any check result. A diff can be shortened or redacted, and
a test can become stale after changes. On Linux, the plan checks affected files against the
starting copy; applying a plan requires a separate command and exact plan ID. Stop concurrent
writers first. Multi-file application is not atomic, and an interrupted attempt needs inspection.

Ctrl-C requests cancellation during a normal turn or swarm run. A model request may already have
reached its provider and a command may already have changed files. File operations can finish
before exit, and an in-flight outcome can be unknown. No action is automatically retried or
rolled back. Inspect the workspace and journals before continuing.

## Limits

No combination of these controls guarantees safety, secrecy, or correctness. The OS sandbox does
not prevent reads, a project copy does not confine a model or a process, and the VM is defense in
depth. Use a disposable environment when appropriate, keep backups, and consult the
[full limits and cleanup instructions](REFERENCE.md#limits).

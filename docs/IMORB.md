# Use durable workspaces and goals

Recodeing's durable-goal workflow uses isolated workspaces, spending limits and
checks to coordinate four roles. The workspace host runs its own goal workers;
it does not run the local swarm's agents inside an orb. The local `--swarm` and
durable goals are two execution paths within Recodeing.

![A reviewed goal flows through two parallel scouts, a builder and a reviewer before you inspect the result.](assets/durable-swarm.svg)

The two scouts can run in parallel. Their reports are checked against their
completion receipts, redacted for recognized credential patterns and passed to
the builder as untrusted claims. The builder's independently checked diff is
passed to the reviewer as data. The reviewer sees it from a base workspace;
the reviewer does not automatically apply that diff.

## Before you begin

- Build the workspace from its root with `cargo build --locked`. This
  builds `recode`, `orbd` and `orbd-runner` in the same target directory. By
  default, `recode imorb` uses the `orbd` next to the `recode` executable;
  `--orbd` explicitly selects another compatible binary when needed.
- Set up an existing workspace host, its supervisor and **four distinct orbs** for
  the same project and intended base commit. The [runtime setup instructions](../orbd/docs/getting-started.md)
  cover Docker, project provisioning, provider credentials and model access.
- Choose real model IDs and fixed per-role dollar and token limits. The reviewer
  must use a different concrete model from the builder. The example values are
  placeholders, not model recommendations.
- Choose real baseline and proposal checks for your project. The baseline must
  pass on the original project; the proposal checks must test the desired
  change. Use a `negative_control` on a proposal criterion when the test
  should fail on the original base and pass with the change.

## Prepare and inspect a plan

Copy [the example configuration](../examples/imorb-swarm.json), then edit its
objective, acceptance criteria, orb names, model IDs, budgets and commands.
`protect` and `require` contain project-relative paths; their enforcement is
performed by the workspace host. Do not put credentials in the configuration.

```sh
cp examples/imorb-swarm.json /path/to/my-swarm.json
RECODE_BIN="$PWD/target/debug/recode"
IMORB_HOME=/path/to/existing/imorb-home

"$RECODE_BIN" imorb plan /path/to/my-swarm.json
```

`plan` prints the translated goal and contacts no model. Review the commands,
workspace names and limits before creating the draft:

```sh
"$RECODE_BIN" imorb create /path/to/my-swarm.json --goal my-task-001 \
  --home "$IMORB_HOME"
"$RECODE_BIN" imorb show my-task-001 --home "$IMORB_HOME"
```

Creating a draft stores an immutable plan and does not start an agent. Its
deadline starts at creation, even while it is in draft or paused. Reusing an ID
with the same plan is idempotent; a different plan needs a new ID. `show` uses
the host's read-only inspection path. `create` opens the workspace host and may apply
its normal database migrations.

## Start and follow the goal

Once you have reviewed the plan and are ready to spend, start it explicitly:

```sh
"$RECODE_BIN" imorb start my-task-001 --confirm-spend \
  --home "$IMORB_HOME"
"$RECODE_BIN" imorb show my-task-001 --home "$IMORB_HOME"
```

An existing `agentd` supervisor is required to execute admitted steps.
Starting a goal may incur model charges. Use the run IDs and evidence shown by
the workspace host to inspect the proposal, checks, reports, cost and any blocked state.
The bridge limits command output to 64 KiB. If a large goal cannot be displayed,
use `orbd host --home "$IMORB_HOME" goal show my-task-001` and its
individual run inspection commands directly; those views follow the host's
redaction rules.

```sh
"$RECODE_BIN" imorb pause my-task-001 --home "$IMORB_HOME"
"$RECODE_BIN" imorb cancel my-task-001 --home "$IMORB_HOME"
```

Pause stops admitting new work, but already admitted work may continue. Cancel
requests cancellation; completed effects are not undone. If a command's outcome
is uncertain, inspect the same goal before taking another action. The bridge
does not retry state-changing commands automatically.

## Limits

This is an early implementation, not a benchmark or a guarantee of correctness.
Reports and diffs may contain misleading instructions and must be treated as
data. Receipt checks establish provenance, not truth. Report sharing is limited
to 8 KiB and refuses missing, changed, excessively large or private-key-marked
reports; pattern redaction cannot recognize every secret. The report and relevant
project data can reach the builder's model provider, so opt in only where that
sharing is appropriate.

The goal's reviewer produces findings; its semantic judgment is **not** a
blocking approval gate. The workspace host's optional review gate has its own rules.
The reviewer runs baseline checks in its base workspace, while the builder's
proposal is verified in the builder workflow. A passing test or completed goal
does not prove the change is good. Inspect the actual diff and proof before you
choose whether to apply it. This workflow does not automatically apply,
merge, push or deploy a change. Check the workspace host documentation for its token
accounting, isolation, provider and recovery limits.

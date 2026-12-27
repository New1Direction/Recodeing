# Architecture migration

Recodeing serves the same project from the terminal, a local dashboard and editors. A person who moves between them should see the same file history, available models and spending limits. This change puts the decisions those clients share in the crates below them.

## Where to start

| Question | Implementation | What to check |
| --- | --- | --- |
| What belongs in a build? | [Feature map](../features.json) and [crate dependencies](../ARCHITECTURE.md#crates) | Each name belongs to a feature. A small build identifies the missing part when asked for it. |
| Can I reverse a turn? | [Recovery](../../crates/recode-agent/src/recovery.rs) and [file snapshots](../../crates/recode-ext/src/turn_undo.rs) | The project and saved turn match. Edits since the snapshot are preserved. |
| What may a run spend? | [Run budget](../KERNEL.md) and [spending limits](../../crates/recode-core/src/spend_ceiling.rs) | All clients honor the applicable limit. Missing usage remains unknown. |
| Who can run a tool? | [Command checks](../../crates/recode-gate/src/command.rs) and [shared test cases](../../orbd/tests/shared_rules.rs) | An approval stays tied to the operation the person reviewed. |
| What happens after an interruption? | [Workspace agent](../../orbd/src/coder.rs) and [approved operations](../../orbd/src/approved_push.rs) | The workspace host reads its journal before acting. It pauses if the result is uncertain. |
| How are project files shared? | [Outgoing checks](../../crates/recode-tape/src/outgoing) | The CLI, dashboard and workspace host apply the shared checks before sending files. |

## Compatibility

The full build remains the default. The [command reference](../REFERENCE.md) describes smaller builds. The [upgrade guide](../UPGRADING.md) covers data from earlier releases. The [architecture map](../ARCHITECTURE.md#what-keeps-it-so) lists the checks for feature coverage, compatibility, dependencies and build size.

The [workspace supervisor](../../orbd/src/coder.rs) still exposes the same entry points. The run journal, model accounting, operator approvals, tool calls and independent verification each have a distinct role. The existing database, lease and transaction boundaries remain in place.

## Verification

Run `scripts/check-light.sh` for the document, page and feature checks. Use `scripts/check.sh` and `scripts/lint.sh` for the compiled workspace. The [contributing guide](../CONTRIBUTING.md) covers the native tests. The [Docker checks](../../.github/workflows/orbd-docker.yml) need a disposable host.

To compare the two engines, start with the [recorded results](../SOLO.md#compared) and [short-turn measurements](../LOOP_LATENCY.md#one-short-turn). These describe the builds and hardware recorded with each run. The full comparison runs on a quiet machine with `bench/engines/run.sh --full`.

## Limits

The scripted runs measure overhead. They cannot establish model quality or savings on real requests. Disk latency and concurrency can change the outcome. Some earlier builds used more time per command even as memory use decreased.

Undo covers saved changes inside a project. It cannot reverse external actions. If a remote operation is interrupted and its outcome cannot be confirmed, the operator may need to verify the result before continuing.

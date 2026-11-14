# Remote execution: investigation and proposed direction

Recodeing has a small local worker batch, described in the README. Both workers run on one host
and use separate filtered snapshots. Normal conversations and swarm roles can opt in to a
model-facing batch tool. The batch has no durable journal or automatic resume. The remaining
remote worker-batch execution described here is a design: Recodeing cannot attach remote machines
to that batch or run model-written JavaScript cells today. The included ImOrb runtime has its own
[remote runner](../orbd/docs/runners.md); the `recode imorb` goal workflow does not yet use it.

## What we found

[Nanocode's Code Mode executor design](https://github.com/nanocodexyz/nanocode/blob/884c2d387149787902a1b168988f354a0d9d840e/crates/runtime/code-mode/src/remote/executors.rs)
lets one cell call tools on separately named machines, called hands. A cell can issue independent
calls concurrently and return a compact result. A hand can provide tools without running the cell
itself. A cell is a program coordinating tool calls; it is not itself another AI agent.

Nanocode's [workspace runtime documentation](https://github.com/nanocodexyz/nanocode/blob/835216843afc6310213ffd692cbab0bbda2e8af4/crates/backends/codex/WORKSPACE_RUNTIME.md)
describes remote runner identity, authenticated attachment, workspace routing, reconnection and
outcome handling. In particular, a call that was not dispatched is different from a sent call
whose result was lost. Its [hands measurement script](https://github.com/nanocodexyz/durable-cloudflare/blob/85344f22d0243e27a285984c6a2e087ba8fbbdfb/scripts/measure-hands.mjs)
exercises parallel calls, partial failures and machine-to-machine handoff. Nanocode's
[README](https://github.com/nanocodexyz/nanocode/blob/884c2d387149787902a1b168988f354a0d9d840e/README.md)
states that it is dual licensed under MIT or Apache-2.0. This note uses its published ideas; no
Nanocode implementation was copied into Recodeing.

The appeal is fewer model/tool round trips and the ability to use distinct machines for distinct
jobs. It does not make each underlying tool call free, guarantee a shorter run, or synchronize
files automatically. `Promise.all` can return an error while other calls continue; a coordinator
must retain each call's outcome rather than treat the group as one transaction.

## Proposed Recodeing approach

1. **Start with a bounded dispatcher.** The local prototype has named workers, fixed read-only
   capabilities, bounded concurrent requests and per-call results. Adding the existing test runner
   and any actual transport remains future work. Do not expose an unrestricted remote shell or
   model-written code runtime in the first remote milestone.
2. **Keep authorization at the destination.** A worker checks its own allowed operations, project
   root and limits. The coordinator cannot grant a capability merely by naming it. Attachments
   need authenticated, encrypted transport, explicit user configuration and revocation; do not
   infer trust from a hostname. Credentials stay out of model input, logs and worker payloads.
3. **Pin both worker and workspace identity.** A request selects an attached worker and a specific
   version of the project snapshot. Reconnection must not silently redirect to another machine or
   a different workspace, even if it uses the same display name. Transfer only the project files
   needed and allowed by the existing snapshot rules; preserve the provenance of test results.
4. **Keep uncertainty explicit.** Give every call a stable ID and distinguish not dispatched,
   completed, failed with a known result, and outcome unknown. A disconnected or timed-out call
   that may have started is not automatically repeated or sent to a different worker. If an
   authenticated worker can prove the result of the original call from its journal, it can report
   that result; otherwise the person must reconcile it. Cancellation does not imply rollback.
   The local dispatcher rejects reused IDs during its own lifetime, with a 4,096-ID cap. This is
   only an in-memory guard; it is not a durable journal or protection across different dispatchers.
5. **Treat outputs as untrusted and bounded.** Cap concurrency, input, output, elapsed time and
   retained data at both ends. Redact before storage or hashing. Preserve individual results for
   partial failures and do not let a single failure erase the status of other calls. Remote tests
   do not approve or directly apply edits; the local review and handoff remain separate.

One possible first use is to run the same test suite on two explicitly configured environments
using identical sanitized snapshots, then report both results and their snapshot IDs. This needs
an actual transport and worker program before it can run; the current VM is not that transport.

## How to evaluate it

Use local fake workers and deterministic fault injection first: an absent worker; refusal before
dispatch; disconnect before and after a side effect; late or duplicate replies; a restarted worker
under the same name; partial parallel success; cancellation; oversized output; and capability or
workspace mismatch. Verify that no ambiguous operation is repeated and no other worker is chosen
as a fallback. Then exercise two real, explicitly connected machines with a harmless read-only
job before trying checks or writes.

Compare the dispatcher with ordinary sequential tool calls on the same tasks, models, snapshots,
limits and worker conditions. Record model requests, tool calls, wall time, returned context size,
failures and unknown outcomes. A scripted demo establishes plumbing, not model quality or a general
speedup.

## Limits

This document does not establish a wire protocol, a security audit, a network service, a JavaScript
sandbox, or an automatic recovery mechanism. A remote worker can be compromised or return false
results. Snapshot matching and checks improve traceability but do not prove correctness. Hidden
credentials and unsafe host configuration remain risks that require explicit host policy.

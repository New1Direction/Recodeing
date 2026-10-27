# Local workbench, chat and clients

## Sub-features

Run filtering, chat with durable queued follow-ups, opt-in task starts and spending
confirmation, pause/resume/stop, scoped approval decisions, cursor-based activity,
verification diffs, proof/receipt integrity and separate recorded/lost-call cost.
The Rust read-only inspector and JavaScript client share the journal; operator
commands call the existing contractor rather than introducing another agent loop.

## How to get to it

On an existing initialized host run `orbd host workbench`. Open its local address
on the same machine, or use a same-port SSH forward. Enter its private token from
ORBD_HOME/workbench.token; never expose that token in evidence. Add `--control`
for operator access and keep agentd running separately. No public bind or generic
Portal proxy is supported. Without the flag, no write/control endpoint is enabled.

## Drive

Run `cargo test --test platform workbench -- --nocapture` (also in the fast checks).
No Docker or provider key is needed. The tests use isolated synthetic host records
and exercise the real binary, HTTP server, Rust reader and JavaScript client.
Expected: exclusive run-scoped cursors survive server restart with new auth;
foreign/unauthenticated requests fail; read-only mode never changes runs; modified
or escaping evidence fails integrity checks. Control-mode checks cover message
cursors, exactly one queued instruction on duplicate delivery, conflicting IDs,
explicit spending, occupied-orb continuation, approval run/hash, pause/resume/stop
and real SIGKILL after execution. The uncertain command must not replay on restart.

After disposable-host prerequisites pass, run the full suite for
`agent_acceptance_survives_supervisor_kill`: start via HTTP twice with one ID, then
verify actual Docker tools, scripted model turns, independent checks and supervisor
recovery in the same run. Scripted models do not measure coding/review quality.

In a real browser also exercise login failure, run switching/filtering, keyboard
tabs, event expansion, Changes, Proof, empty state, tamper warning, connection loss
and narrow layout. Also send/reload, switch per-run drafts, deny an approval,
check continuation's spend gate, inspect the new-task form, and reconnect after
auth loss with a pending delivery. Inspect screenshots and an interaction clip.
Do not equate synthetic inspection records with live-model coding results.

## Evidence and limits

Retain test stdout/exit status and browser assertions. Large histories/traffic,
filesystem races, live-provider recovery and cross-browser coverage are not
established by the deterministic journeys. See docs/workbench.md.

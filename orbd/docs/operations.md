# Operations and troubleshooting

**Keep one explicit home, inspect the journal, and do not turn an uncertain outcome into an automatic retry.**
This is a development operator guide, not a production deployment or disaster-recovery certification.

## Host processes

Every command/process belonging to an installation must use the same `ORBD_HOME` (default
`~/.orbd`). Bun and the intended `orbd` binary must be on PATH. For learning, use separate
foreground host shells; for ongoing work use systemd or your host's equivalent service manager.

| Process | Needed for | Notes |
|---|---|---|
| Docker Engine | Managed containers and snapshots | Trusted host infrastructure |
| `orbd host agentd` | Advancing coding runs and journaling model/tool work | Configure provider/prices here, not only in a client shell |
| `orbd host egress serve` | Granted outbound HTTPS | One gateway listener; no grant means no access |
| `orbd host serve --bind 127.0.0.1:7600` | Authenticated service previews and wake-on-access | Keep loopback-only unless a separately secured proxy is configured |
| `orbd host workbench [--control]` | Local chat, run controls and evidence; read-only without the flag | Loopback-only, separate rotating token; agentd still required; [access and client API](workbench.md) |
| `orbd host runnerd` | Optional remote job protocol | Private-address transport only; see runner trust limits |

Use the service manager to stop the exact daemon you started. Do not use broad process-name
kills, bulk Docker label deletion, firewall flushes, or a second daemon pointed at a different
home as a recovery technique. The processes exiting when `host.db` disappears is a safety
measure, **not** a shutdown API; do not delete state to stop them.

Lock-status checks inspect Linux `/proc/locks` by device and inode; they never
acquire the control lock. This lets status polling overlap supervisor startup
without impersonating another owner. `/proc/locks` must be visible to the control
host. Status is only a snapshot: starting a supervisor still requires its actual
exclusive `flock`, and a genuine second supervisor is refused. Never delete a
lock file to bypass that guard.

## Orb lifecycle

| Command | Effect | Keeps workspace? |
|---|---|---|
| `host create NAME --repo …` | Prepare/restore, then activate; only committed source copied | Creates its own copy |
| `host suspend NAME` | Freeze the container and withdraw runtime credentials | Yes; processes frozen |
| `host wake NAME` | Renew credentials, unfreeze and run a new activation | Yes |
| `host stop NAME` | Graceful drain/deactivation and container stop | Yes; processes end |
| `host start NAME` | Reconcile isolation and start again | Yes; new processes |
| `host destroy NAME` | Delete that orb/container and its per-orb state | **No**; snapshots are retained |

Pause an active agent run before planned maintenance and inspect outstanding work. An orb's
freeze is not an agent-level approval, cancellation, model retry or budget extension. Do not
assume a stop/start makes an ambiguous command safe to repeat.

## Inspect state before intervening

```bash
orbd host list
orbd host status work
orbd host contract --orb-name work
orbd host agent list
orbd host agent status <run>
orbd host agent watch <run>
orbd host agent approvals
orbd host agent proof <run> --json
orbd host agent receipt <run>
orbd thread show <run>
orbd thread search 'verification'
```

Status contains source, state, hooks, services, worker and task records. Event output can
include project code and model-written content: treat it as sensitive project data and
untrusted text, not fresh operator authorization. Pattern-based secret redaction is not a
guarantee that arbitrary logs contain no secrets.

## Services and previews

For a server that already exists in the orb and listens on `0.0.0.0:$PORT`:

```bash
orbd host service register --orb-name work web \
  --command 'bun server.ts' --port 4000 --health /healthz --start
orbd host service list --orb-name work
orbd host service logs --orb-name work web
orbd host portal-open --orb-name work web
```

The last command requires the portal daemon and prints a token-bearing URL. Treat that URL
as a credential; do not commit it or include it in screenshots. The service is only routed
after registration. A portal request can wake a stopped/suspended orb. Static services in
`.agents/orbd.toml` have separate per-orb bookkeeping from dynamic host-registered services.

Portals have no built-in TLS. Do not expose the HTTP listener directly to an untrusted
network. A separately configured TLS/auth proxy needs its own review; this guide does not
authorize changes to shared infrastructure.

## Scoped dependency access

Start the egress daemon, then use setup-only `host create --allow-egress …` or a run's
`agent start --allow-egress …`. For a deliberate operator CLI installation:

```bash
orbd host egress grant --orb-name work --allow registry.npmjs.org \
  --ttl-secs 600 --reason 'Install the reviewed dependency'
# Save the returned grant ID; inspect access, then revoke that exact ID.
orbd host egress log --orb-name work
orbd host egress revoke <grant-id>
```

Only public IPv4 HTTPS destinations on port 443 are supported. Private, loopback, host and
metadata targets remain denied even if their names appear in a grant. Credentials bind to
the current orb endpoint; revocation/expiry closes open tunnels with a bounded delay. See
[the exact boundary](security-limitations.md), including allowed-destination abuse limits.

## Troubleshooting

| Symptom | Inspect / safe next step |
|---|---|
| `docker info` fails | Confirm the daemon and your user's Docker access. Do not chmod the socket world-writable |
| nftables/bridge prerequisite failure | Check noninteractive `sudo -n nft` and `bridge-nf-call-iptables=1`; ask the host administrator to fix prerequisites. Do not bypass isolation |
| Legacy/weakened profile refused | Preserve work and use a reviewed recreation/migration plan. Changing DB fields is not profile adoption |
| Orb frozen after isolation reconciliation error | Fix the prerequisite or mismatch; `host start NAME` can reconcile and wake it. Inspect the event history first |
| Setup or resume failed | Read `host status NAME`, hook status/log tail, executable bits, dependency grants and timeouts |
| New local edits or skills absent | Creation copies committed HEAD. Commit reviewed changes and create a new orb; snapshots are not a live sync |
| Dependencies cannot download | Check proxy daemon, grant lifetime/suffix, HTTPS/IPv4 compatibility and egress audit; avoid broad grants |
| Service has no preview | Check its bind address, `$PORT`, health path, service logs and portal daemon/auth |
| Run paused after a model error/crash | Keep its unknown-cost reservation; inspect recorded turn/attempt before considering one explicit replacement |
| Run paused after a tool | Reconcile the external outcome; `resume --resolve <call>=retry\|fail\|applied` is an operator decision, not a general retry recommendation |
| Run paused for a nonproductive tool loop | Inspect the repeated failures, steer a changed approach and explicitly resume; the remaining budget/deadline is unchanged |
| Resume reports changed or unknown workspace freshness | Reinspect source, tests and Git status; ignored files are excluded, and an unavailable/limited scan is not evidence of freshness |
| `load_skill` refuses changed or unadmitted content | Review the skill update and preserve the current work; a new explicitly authorized run is required to admit updates or load skills from a legacy run |
| Test-integrity warning or truncated scan | Inspect the cited diff and scan limits; warnings are heuristic review signals, not automatic failure or proof of test quality |
| Checks pass but run will not complete | Inspect protected/required paths, nonempty diff, proof criteria, mutation survivors and configured cross-model verdict |
| A run is Completed but a bundle hash mismatches | Stop treating it as verified. Preserve the evidence and investigate tampering/corruption; do not edit the manifest to make it green |
| GitHub CI has no started steps and a billing/spend annotation | The repository owner must resolve GitHub Billing & plans. Local green tests do not count as independent published-head CI |

`retry-model` authorizes one replacement of the **exact** journaled request, not a fresh
task or a larger budget. The old unknown charge remains unknown. See [agent recovery](agent.md#durability-and-the-journal).

## Preserve work and recover without Amp

Git contains reviewed source and project knowledge. The private host home contains
`host.db`, credentials/secrets, agent journals/proof bundles, per-orb state, logs and artifacts.
Docker holds workspace layers and snapshot images. **A source clone or a copy of only
`host.db` is not a complete backup.**

Before destructive maintenance, preserve candidate diffs and evidence, stop new dispatches,
and plan a consistent backup of SQLite/WAL state, filesystem artifacts and required Docker
data. Do not casually copy a live database file without its consistency guarantees. Backups
may contain keys, tokens and private source; protect them as secrets. A full-host restore
under load is not an established acceptance result.

For source recovery and historical verified backup/model evidence, see
[independence](independence.md). Snapshot deletion and `host destroy` are irreversible for
the data they remove; inspect exact names/keys first. No idle auto-suspend, multi-host
scheduler or remote snapshot registry is provided.

[Documentation index](README.md) · [Security limitations](security-limitations.md)

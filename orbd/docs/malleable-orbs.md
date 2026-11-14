# Malleable orbs: installs, live services, Portals and scoped egress

For an operator walkthrough, see [operations](operations.md). This reference describes
dynamic services; static `.agents/orbd.toml` services have separate bookkeeping.

An agent (or operator) can change an orb's environment at runtime: install dependencies,
build, start a long-running service and hand a human an authenticated preview URL. Each of
these changes stays inside that orb. The control host never installs anything, the base
snapshot is never modified, and network access is granted per orb, scoped to host suffixes,
time-limited and audited.

```diagram
┌──────────────── control host ────────────────┐        ┌──────── orb (container) ────────┐
│ agentd ── register_service ──► orbservices   │ exec   │ setsid <cmd>  (pid file, log)   │
│                                   │          ├───────►│ listens on $PORT                │
│ portal (127.0.0.1:7600) ── token ─┴─ route ──┼───────►│                                 │
│ egress proxy (internal gw:7720) ◄────────────┼────────┤ HTTPS_PROXY (execute_command)   │
│   allowlist per orb + audit log ──► internet │        │ orbd-isolated (default-deny)   │
└──────────────────────────────────────────────┘        └─────────────────────────────────┘
```

## Dynamic services

Services live in `host.db` (`orb_services`, `orb_service_events`, migration 0006). They are
separate from the static services an orb declares in its own `orb.db`.

- `register_service` (agent tool) and `orbd host service register --orb-name O NAME --command C --port P [--health /path] [--cwd .] [--env K=V] [--restart on-failure|always|never] [--start]`
  record the desired state.
- **Start:** `docker exec -d` runs the command under `setsid`, from
  `/workspace/project/<cwd>`, with `PORT` set. Its pid goes to `/orb/state/services/<name>.pid`
  and its output to `<name>.log`.
- **Health:** the host probes the orb's IP over HTTP. 2xx and 3xx count as healthy.
  `register_service` waits up to 60 s and returns the Portal URLs plus a log tail, so the
  agent sees errors such as a missing package.
- **Reconcile:** on orb start or wake, every service whose desired state is Running is started
  again, following its restart policy.
  - Stop and suspend mark the service Stopped.
  - Destroy deletes its rows.
- **CLI:** `orbd host service list|start|stop|restart|logs`.

## Portals

`orbd host serve` routes `/orbs/<orb>/<service>/…` to dynamic services first, then to the orb's
static ones.

- Every request needs the orb's portal token. A wrong or missing token returns 401.
- `orbd host portal-open --orb-name O SERVICE` makes sure the service is running and healthy,
  then prints its authenticated URL.
- Only registered service ports are routed. Arbitrary container ports are never exposed.
- The portal binds to loopback by default. It must not be exposed on an untrusted network until
  TLS, host isolation and authentication there have been enforced and tested.

## Scoped egress

Managed orbs remain on the internal `orbd-isolated` bridge through setup, idle periods,
runs and completion. Verified host nftables rules deny direct host, peer and forwarded
access. There is no return to an unrestricted network; `--network full` is refused.

With `--allow-egress registry.npmjs.org`, the run gets a grant. Grants are also available as
`orbd host egress grant --orb-name O --allow SUFFIX --ttl-secs N`, and they are:

- per orb, optionally per run;
- a list of bare host suffixes;
- time-limited (run deadline + 10 min);
- revocable (`orbd host egress revoke ID`).

`orbd host egress serve` is an HTTP CONNECT proxy on the internal gateway (port 7720; it
refuses to bind a public address).

- **Identity:** a current runtime credential must match the live Docker endpoint. Source
  IP alone is not authority; another orb cannot reuse a copied credential.
- **Allowed requests:** it forwards only CONNECT requests whose host matches an active grant,
  and only when the host resolves to public addresses.
- **Denied requests:** it answers 403 for unknown orbs, hosts not on the allowlist, and
  private or loopback targets.
- **Audit:** every attempt is recorded in `egress_log`, viewable with `orbd host egress log`.

The host supplies proxy settings and scoped runtime credentials when executing commands;
setup and fresh verification get their own bounded authorization. Credentials are renewed
across lifecycle changes and withdrawn on stop/suspend. Tools that ignore proxy settings
get no direct network. Only public IPv4 port-443 HTTPS is supported, with forbidden address
ranges rejected before connecting. See [security limitations](security-limitations.md) for
the exact authentication, revocation and destination guarantees.

The proxy and portal daemons exit once their home's `host.db` is gone. Without this, a killed
test run once left a stale proxy holding port 7720. The next proxy then failed to bind, and
the stale one answered 403 for every orb.

## Acceptance (Test 3)

`tests/agent.rs::malleable_orb_installs_builds_serves_and_previews_without_contaminating_base`

A scripted model drives a restricted run with `--allow-egress registry.npmjs.org`:

1. **Install:** `bun add ms` succeeds through the proxy (`pipefail`, so a failed install
   cannot hide behind a pipe).
2. **Denied egress:** `curl https://example.com` is blocked during the run.
3. **Build:** the agent writes `app.ts`, a Bun server that uses `ms` and serves `/healthz`.
4. **Serve:** it registers it as service `dash`, which becomes healthy.

The test then checks:

- `node_modules/ms` exists in the orb.
- The audit log allows `registry.npmjs.org` and denies `example.com`.
- The Portal answers 401 with a wrong token and 200 with the dashboard page.
- `portal-open` prints the URL.
- A second orb created from the same snapshot has no `ms`, no `app.ts` and no `dash` service:
  the base is not contaminated.

## Limits

- Only CONNECT (HTTPS) is proxied. Plain-HTTP fetches are denied.
- Allowlisting works on host suffixes, not URLs or paths.
- A service that daemonizes itself escapes the pid file. It is still contained by the orb.
- Health checks are HTTP only.

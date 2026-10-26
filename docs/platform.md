# Managed orb platform

For installation and a complete no-key example, use [getting started](getting-started.md).
This is the technical reference for the single-host platform. It has five parts:

- **Sandboxes:** every orb is an isolated container with resource limits.
- **Templates and snapshots:** orbs start from a base template. After a successful
  `.agents/setup`, the prepared orb is committed as a snapshot that later orbs reuse.
- **Many orbs:** one registry, with create, start, stop, suspend, wake and destroy.
- **Portals:** one authenticated reverse proxy that reaches services inside orbs, and wakes
  orbs on access.
- **Secrets:** a host store, delivered only to resume hooks at start and wake.

```diagram
┌──────────────────────────── host (one machine) ───────────────────────────────┐
│ orbd host … (CLI)              orbd host serve (portal proxy :7600)           │
│   │  ~/.orbd/host.db  registry: orbs, snapshots, events   secrets.env (0600)  │
│   │                                                                           │
│   ├── docker image orbd-base:<hash>        (template, built once)             │
│   ├── docker image orbd-snapshot:<key>     (docker commit after setup)        │
│   └── network orbd-isolated (internal, default-deny firewall)                   │
│                                                                               │
│  ┌── container orbd-<name>  (--cpus/--memory/--pids-limit, tmpfs /run/orb) ─┐ │
│  │ tini → orbd agent → orbd up (supervisor, restarted on crash)             │ │
│  │          ├── bun worker.ts  (local worker, fenced spool)                 │ │
│  │          ├── services (.agents/orbd.toml)  e.g. bun server.ts :PORT      │ │
│  │          └── hooks: .agents/setup (provision boot) · .agents/resume      │ │
│  │ /workspace/project  ← clone of repo HEAD (container disk; in snapshots)  │ │
│  │ /orb/state          ← bind mount ~/.orbd/orbs/<name>/state (never in      │ │
│  │                       snapshots): orb.db, spool, artifacts, logs, runtime │ │
│  │ /opt/orbd/orbd      ← host binary, read-only bind mount                   │ │
│  └──────────────────────────────────────────────────────────────────────────┘ │
└───────────────────────────────────────────────────────────────────────────────┘
```

## Quick start

```bash
cargo build
export ORBD_HOME=~/.orbd                      # default
orbd host init                                # builds the base template
orbd host create demo --repo path/to/git/repo --size small
orbd host list
orbd host exec demo                           # interactive bash inside the orb
orbd host submit demo '{"steps":[{"op":"write","name":"out.txt","content":"hi"}]}'
orbd host suspend demo                        # freeze; a portal request wakes it
orbd host stop demo                           # cold stop; `start` or a portal request wakes it
orbd host create demo2 --repo path/to/git/repo  # same repo → restored from snapshot, no setup
orbd host snapshots list
orbd host destroy demo2
```

Run the portal daemon in a separate foreground shell or under your service manager:
`orbd host serve --bind 127.0.0.1:7600`. After registering a service, use
`orbd host portal-url demo web` for its authenticated URL; treat its token as a credential.
Use `snapshots delete <key>` or `snapshots gc` only after inspecting what you intend to remove.

The optional project contract includes executable `.agents/setup` and `.agents/resume`,
plus `.agents/orbd.toml` for hook timeouts and services. Services must
listen on `0.0.0.0:$PORT` so the portal can reach them from outside the sandbox.

The first-party profile requires Linux bridge netfilter and privileged nftables access
(`sudo -n nft`). Setup has no external access by default. Start `orbd host egress serve`
and pass `--allow-egress registry.npmjs.org` to `host create` when setup needs that HTTPS
registry. This setup-only authorization is withdrawn before snapshot publication.
Agent runs use their own explicit grants; unrestricted networking is unavailable.

## Lifecycle

| Command | What happens | Processes | Resume |
|---|---|---|---|
| `create` | Resumable steps: register, then create the container (from a snapshot on a key hit, otherwise the template), then copy a clean clone of `HEAD`, then a provision-only boot (setup, then exit), then commit a snapshot (setup path only), then start | – | runs at first activation |
| `stop` | The supervisor drains and deactivates (services and worker stop), then the container stops. Secrets are withdrawn | gone | – |
| `start` (after stop) | Secrets written, container started; the boot marker on tmpfs is gone, so this is a **wake** | new | **runs** (new epoch) |
| `suspend` | `docker pause` (cgroup freezer). Secrets withdrawn | frozen | – |
| `wake` (after suspend) | Secrets written, `docker unpause`, then the host files a wake request that the supervisor handles as a new epoch | **same** | **runs** (new epoch) |
| Supervisor crash inside the orb | The agent restarts `orbd up`; this is a **reconnect** | same worker and services | **not** run |
| `destroy` | Container removed, orb state deleted. Snapshots are kept | gone | – |

Every lifecycle command takes a per-orb `flock`, so concurrent CLI and portal wakes serialize.
`create` records each step before moving on. If a crash interrupts it, running the same
`create` again resumes from the recorded step. Tests cover `host.after_container_create` and
`host.after_provision`: one container results and setup runs once.

## Snapshots (real)

- The key is the content-addressed environment key from `docs/snapshot-contract.md`. Its
  base image component is the template's image id.
- A snapshot is published only when setup succeeded, the repo tree is clean, and snapshots are
  enabled. The provision-only boot leaves a **stopped** container: setup has run, but resume
  has not, no secret has been delivered, and the boot-marker tmpfs is not part of the image.
  The host then runs `docker commit` on it.
- **Credential audit.** Before publishing, the image is scanned for credential-like files:
  `.ssh/*`, `.netrc`, `.git-credentials`, `.aws/credentials`, `.docker/config.json`,
  `gh hosts.yml`, `.env`, `*.pem`, `id_*`, and `.npmrc` containing `_authToken`. A hit
  deletes the image and records "snapshot rejected by credential audit". The orb itself keeps
  running.
- **Never captured:**
  - `/orb/state` (bind mount): the database, spool, artifacts, logs, and `runtime/secrets.env`.
  - `/run/orb` (tmpfs).
  - The orbd binary (bind mount).
  - Container env, which holds no secrets by construction.
- **Restore.** A hit creates the container from `orbd-snapshot:<key>` with
  `ORBD_RESTORED_FROM=<key>`. The agent records `provision_source = snapshot:<key>` and never
  runs setup. TTL is 72 h; `snapshots gc` removes expired ones.

## Portals

- **Routing.**
  - Host-based: `http://<service>--<orb>.localhost:7600/`. `*.localhost` resolves to
    loopback in browsers and curl.
  - Path-based: `http://<host>:7600/orbs/<orb>/<service>/`. The prefix is stripped and sent
    as `X-Forwarded-Prefix`. Use this behind another proxy, such as an Amp portal.
- **Auth.**
  - Each orb has its own token. `?orb_token=` is answered with a `302` that sets an
    `HttpOnly; SameSite=Lax` cookie scoped to that orb (and to the path prefix in path mode).
    `Authorization: Bearer <token>` also works.
  - Comparison is constant-time. One orb's token never opens another.
  - The token cookie and bearer header are **stripped** before the request reaches the service.
- **Waking.** A request to a Suspended or Stopped orb wakes it first, then forwards.
- **Proxying.** Every non-upgrade request gets its own upstream connection
  (`Connection: close`), so each request is routed and authenticated. WebSocket `Upgrade`
  requests are piped through.

## Security model and limits (read this)

The current, explicit list, with observed evidence, is in
[security-limitations.md](security-limitations.md): enforced host/cross-Orb/metadata denial,
authenticated egress, reduced capabilities, fail-closed lifecycle and remaining limitations.
The external Claude Code engine is unavailable in this profile. Legacy containers must be
recreated; migration does not silently adopt their weaker configuration.

- **Isolation is a container, not a VM.** Orbs get their own PID, mount and network
  namespaces, cgroup limits, and a non-root user with passwordless sudo inside. Like Amp
  orbs, they should be treated as trusted-code sandboxes. A container escape is a host
  compromise. The Docker group itself is root-equivalent on the host.
- **Secrets on the host.** `host.db` stores portal tokens and `secrets.env` stores secret
  values, both in plaintext with mode 0600 under `ORBD_HOME` (0700). There is no KMS.
- **No TLS on the portal.** Bind it to loopback, or put it behind a TLS-terminating proxy.
- **Single host only.** Moving to a server you control means running `orbd host` there.
  Multi-host scheduling, a remote snapshot registry, and idle auto-suspend do not exist yet.
- **Committed `HEAD` only.** `create` clones the repo's committed `HEAD`; uncommitted host
  changes are not copied. A dirty tree is not cacheable.
- **Snapshot size.** Each snapshot is a full image layer on top of the template, about
  500 MB with the Bun Debian base.

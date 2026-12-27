# Security limitations and first-party isolation gate

**This is not a production-readiness claim.** The hardened profile supports only
managed Orbs (`orbd host create`) and the first-party `orbd` engine on Linux Docker.
The low-level `orbd --orb …` runtime commands are trusted control-plane tools, not
an entrypoint for running an untrusted project directly on the host.
Existing containers must be recreated;
the host refuses to adopt/start a legacy or weakened profile. Do not migrate a demo
or shared installation without a separate, reviewed operator plan.

## What changed

- Every Orb starts on the internal `orbd-isolated` bridge, including setup, idle
  periods and agent runs. `--network full` is refused. Completion does not remove
  the boundary. Old IP-authorized grants are revoked by migration, not deleted.
- An atomic nftables transaction manages **only** `inet orbd_isolation`. Input from
  the bridge is dropped except TCP to the gateway's egress proxy on port 7720 and
  established replies to host-initiated connections (including Portals). Forwarded
  traffic to/from the bridge is dropped. Docker inter-container communication is
  also disabled. No global ruleset flush or Docker firewall disablement is used.
- Linux bridge netfilter (`bridge-nf-call-iptables=1`) is mandatory, so same-bridge
  IPv4 traffic traverses the forward hook. The runtime checks this prerequisite;
  it does not change host sysctls. Native IPv6 is disabled in container sysctls and
  the Docker network. IPv4-mapped traffic still meets the IPv4 boundary. The egress
  proxy does not connect to IPv6 destinations.
- The container capability bounding set drops ALL, then permits only `CHOWN`,
  `DAC_OVERRIDE`, `FOWNER`, `FSETID`, `KILL`, `SETGID`, `SETUID`, `SYS_CHROOT` for
  development/package installation. `NET_RAW`, `NET_ADMIN`, `SETPCAP`, `SETFCAP`,
  `MKNOD`, and privileged/host-network configurations are not permitted. Sudo remains
  available **inside** the container; it cannot regain capabilities outside this set.
- Before setup/start/wake, CLI/service execution, agent dispatch and loop recovery, the host
  installs and reads back its ordered rules and checks the Docker profile. An
  unavailable prerequisite is an error, never unrestricted networking. An already
  running Orb is frozen on reconciliation failure; an operator `host start` can
  reconcile and wake it after the cause is fixed. Docker restart policy must be `no`.
  Even a graceful stop must reconcile before thawing a suspended container.
  In-container supervisor recovery preserves the existing kernel/network boundary.

## Egress is authenticated, destination-scoped and time-bounded

The CONNECT proxy requires both a random 256-bit runtime credential and the matching
current Docker endpoint. It does not authorize by source IP alone, does not cache
endpoint identities, and rejects another Orb presenting the credential. Credentials
are withdrawn/invalidated on suspend/stop and renewed on wake; destroying an Orb
revokes its grants so name reuse cannot inherit them.

Only TCP port 443 and explicitly granted host suffixes are supported. The proxy
resolves a destination once, rejects non-public IPv4 addresses and addresses assigned
to the host **before connecting**, and connects to the checked numeric address.
Loopback, private, link-local/metadata, shared-address, documentation, benchmarking,
multicast and reserved ranges are denied even if named in a grant. DNS answers with
no usable IPv4 address are denied. IPv6 answers are not used. Matching grants must be
Active and unexpired; lifetimes are 1–86400 seconds. Open tunnels are rechecked every
200 ms and shut down on revocation/expiry. This is a bounded revocation delay, not
instantaneous revocation of bytes already in flight. CONNECT authorization is logged
against the matching grant; proxy credentials are not forwarded upstream.

Host-managed credentials live in the private host database and the existing per-Orb
runtime bind mount, never image environment or durable tool payloads. Commands read
the runtime file at execution time. A fresh verifier has a different endpoint and
credential, limited to its parent's run grants and a 960-second lifetime; its
credential is supplied through `docker exec`, not a new filesystem mount. Verifier
cleanup removes both the credential and the disposable container. Each CONNECT checks
current network membership with Docker because a verifier can start and leave
between requests. A failed inspection or unknown endpoint denies the request.

For an authorized setup download, start `orbd host egress serve`, then use:

```sh
orbd host create work --repo /path/to/repo --allow-egress registry.npmjs.org
```

The setup grant is revoked and its credential withdrawn before snapshot publication,
including recovery from a host-process crash immediately after provisioning.
`host create --project` uses the registered project's `restrictions.allow_egress`
for setup; it refuses `network = "full"` and a simultaneous `--allow-egress` override.
For agent commands and independent verification, use the existing `agent start
--allow-egress ...`; ordinary CLI commands can use `host egress grant/revoke`.
No grant means no external network. Use HTTPS package registries; arbitrary TCP,
SSH and plain HTTP downloads are unsupported. If a client ignores proxy settings,
it fails rather than gaining direct access. Host-side image pulls and source clones
remain trusted control-plane operations.

The snapshot key schema changed to `orbd-env-key/v2-isolated`, preventing reuse of
environments provisioned under the old unrestricted profile. Runtime mounts are
excluded from snapshots. Untrusted setup can deliberately copy or encode anything
it can read; the file-name credential audit is not a general secret detector.
Invalidation before publication ensures a copied setup token has no future authority.

## Observed before and after, using disposable infrastructure

On 2026-10-14, a host service bound to `0.0.0.0` was observed reachable from both
`orbd-net` and restricted `orbd-internal`. On 2026-10-16 this was reproduced with the
unchanged binary inside a disposable nested Docker host: both networks returned
`host-fixture-live`. An authorized host-loopback client returned the same marker.
The repaired Orb's identical gateway request timed out (curl exit 28), while the
authorized client continued returning the marker.

`tests/platform.rs::isolation_gate_real_requests_and_lifecycle` uses live host and
peer services, controlled public-address and metadata-address fixtures, and real HTTP CONNECT requests.
It checks host/cross-Orb/metadata denial, raw-socket denial as root, IPv6 disablement,
credential binding/revocation/expiry, revocation of an open stream, and authorized
versus unauthorized Portal access. The boundary is exercised after create/snapshot
restore, supervisor recovery, warm wake, cold start and isolation-failure recovery.
The suite also checks profile adoption and setup-grant/snapshot behavior. The
existing malleable-Orb test installs `ms` from npm through the proxy and performs
network-authorized fresh-sandbox verification. These tests use scripted local model
fixtures, not paid providers.

Run the complete suite **only on a disposable Linux Docker host**, with nftables,
iproute2, bridge netfilter, jq, Rust, Bun and passwordless `sudo -n nft` available.
The non-root test user must be allowed to bind host port 443 for the live forbidden-
destination fixture. CI grants that permission only for the platform-test stage and
restores it afterward; it is not a runtime requirement. Keep the tests non-root so
their unavailable-sudo checks remain effective. See `.github/workflows/ci.yml`.

```sh
ORBD_ISOLATION_DISPOSABLE=1 scripts/check.sh --full
```

The initial isolation-only run on 2026-10-16 passed 68 Rust tests and 7 Bun tests.
After integration with current main and the receipt fix, the complete disposable-
host suite passed 81 Rust tests (including Docker acceptance) and 8 Bun tests.
Seven external-engine/live-model/hardware tests were explicitly ignored. Earlier
failed attempts remain in the validation record; residual limitations are below.

The flag acknowledges the fixture's disposable-host requirement; it does not weaken
the runtime profile. Never run network experiments on the Amp control host or a
machine containing `orbd-demo`. Tests clean up their explicit container/network names.

## Source freshness and skill provenance

The host journals a skill-admission manifest with run creation. `load_skill` checks admitted
metadata and raw resource hashes, refusing changed or unadmitted content without returning
replacement bytes. The index is escaped JSON data; discovery does not execute skill scripts,
hooks or MCP configuration. Ordinary workspace tools retain their existing file access.
Hashes establish consistency with admission, not that a skill is benign; neither the index
format nor admission prevents prompt injection. Legacy runs need a new run to load skills.

A settled pause can record a bounded source observation. Resume compares HEAD/branch,
index/status, source bytes, file modes, deletions and symlink targets. Unknown/changed
observations queue reinspection guidance, not a new permission or replay authorization.
Ignored files are excluded; concurrent external changes are not frozen. This is neither an
atomic filesystem snapshot nor a security attestation against a malicious container/host.

Test-integrity warnings and the repeated-failure guard are also bounded signals. Lexical
warnings miss unrecognized weakening; changing outputs and successful-but-useless actions
can evade failure-cycle detection. A warning-free scan or unchanged checkpoint does not
establish test adequacy, progress or correctness. Independent verification, protected paths,
approval gates and cumulative budgets remain the authoritative controls. See
[agent details](agent.md) and [skill/integrity limits](contractor-skills.md).

## Standing limitations and release gates

- **Container, not VM.** Kernel/container escapes and a malicious Docker/root
  operator remain host compromises. Docker access is root-equivalent. Host root
  can remove firewall rules or reconfigure a running container between checks;
  continuous resistance to a hostile host administrator is not claimed.
- The existing per-Orb writable state mount and read-only binary mount remain.
  This repair adds no project host-filesystem or Docker-socket access. It does not
  audit all control-plane trust in files written by a root-capable Orb.
- **External Claude Code remains unsandboxed and unavailable in this profile.**
  New runs are rejected; legacy incompatible active runs are paused on recovery.
  Historical engine tests are retained but explicitly ignored. Their earlier tool
  gating observations do not establish containment.
- Secrets remain plaintext under private `ORBD_HOME`; there is no KMS. Portals are
  HTTP-only and must remain loopback-only or behind a separately configured TLS proxy.
- No protection against abuse of an authorized public destination is claimed.
  HTTP semantics/TLS contents inside CONNECT tunnels are not inspected. Proxy
  resource-exhaustion hardening and kernel exploit resistance are outside this gate.
- Docker-daemon/whole-host restart under load, hostile host reconfiguration,
  alternative kernels/firewall backends, disk exhaustion and production traffic
  are unverified. Live-model and real-hardware tests remain ignored/unverified.
- One local full-suite attempt observed duplicate calls to the scripted provider and
  a `Completed` run whose receipt was not yet available. The receipt ordering bug
  was reproduced with a forced crash: completion committed before publication.
  Completion now commits with its receipt pointer/hash only after the file is durable;
  receipt repair is serialized and idempotent. Crash tests cover both sides of the
  file write. Verification itself may repeat after a crash; it is not exactly-once.
  The historical duplicate-provider cause remains unproven. This branch preserves
  current main's immediate SQLite transactions and explicit, identity-bound model
  retry approvals; no paid provider was involved. Passing network checks alone does
  not establish agent accounting correctness or production readiness.
- Publication requires explicit human approval. **After publication, independent CI
  must pass for the exact published head**, including Rust, Bun and Docker suites.
  Any head change invalidates that CI gate. Local network tests alone do not authorize
  deployment, demo recovery, paid dispatches or a production-ready label.

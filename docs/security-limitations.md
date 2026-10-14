# Security limitations (explicit)

These are known gaps in ImOrb's isolation. Each one records what was **observed** (with how)
separately from what is **assumed** or untested. Do not expose ImOrb to untrusted users or
untrusted code until the items marked *blocking* are addressed.

## 1. The Claude Code engine is not sandboxed (blocking for untrusted prompts or repos)

**What is in place.** `--engine claude-code` runs the official `claude` binary as a trusted
host process, with the same Unix user as agentd. Containment comes from configuration and
policy layers:

- a cleared environment and its own `HOME` / `CLAUDE_CONFIG_DIR`;
- built-in tools disabled (`--tools ""`, `--disallowedTools`) and `--strict-mcp-config`;
- the gateway refusing any request that offers a non-broker tool;
- the broker executing only attested calls;
- fail-closed checks on tool results.

**Observed** (Test 5): a model-requested `Bash` call was refused by Claude Code and no file
was created on the host.

**What is not in place:**

- The process is not in a container, VM, seccomp or bubblewrap profile, or under a separate
  Unix user. A bug in Claude Code's tool gating, or a future flag change, could give model
  output access to everything this user can read and write on the host, including
  `ORBD_HOME`: `host.db`, `credentials.env`, portal tokens.
- Claude Code makes its own outbound connections. They are limited by
  `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC`, but nothing on the network enforces it.

**Mitigation plan, not done:** run the engine under a dedicated unprivileged user with no
read access to `ORBD_HOME`, inside bubblewrap or a container. Allow network access only to
the loopback gateway, and its working directory only.

## 2. Orbs can reach host services (blocking if anything sensitive listens on 0.0.0.0)

**Observed** (scratch orb, 2026-10-14):

- A host HTTP server bound to `0.0.0.0` was reachable from an orb on `orbd-net`, through
  gateway `172.18.0.1`.
- The same server was reachable from an orb on the **restricted** `orbd-internal` network,
  through `172.19.0.1`. The scoped egress proxy depends on this path, so a restricted run
  blocks the internet but **not** the host.
- From the restricted network, `https://example.com` was unreachable, as intended.

ImOrb's own daemons bind loopback (portal `127.0.0.1:7600`, engine gateway `127.0.0.1:*`) or
the internal gateway on purpose (egress proxy `:7720`). **Any other host service listening
on `0.0.0.0` is exposed to every orb**, including databases, dev servers and runnerd if it is
bound that way.

**Mitigation plan, not done:** host firewall rules (nftables) dropping traffic from orb
subnets to the host, except the egress proxy port.

## 3. Root inside an orb has raw-socket capability (egress identity is spoofable in principle)

**Observed:**

- Orb users have passwordless `sudo`.
- Root's effective capabilities are Docker's defaults (`CapEff 00000000a80425fb`), which
  include `CAP_NET_RAW`.

**Assumed, not tested:** the egress proxy identifies an orb by its source IP. With raw
sockets, an orb might forge another orb's source address on the shared bridge and use that
orb's egress grant. Whether Docker's bridge drops spoofed packets in this setup has not been
tested.

**Mitigation plan, not done:**

- drop `NET_RAW` (and `sudo`, where projects allow);
- per-orb networks;
- authenticate proxy clients with a per-orb credential instead of the source IP.

## 4. Other standing limits (from earlier spikes)

- **Container, not VM.** A container escape is a host compromise, and the Docker group is
  root-equivalent ([platform.md](platform.md)).
- **No KMS.** Secrets and tokens are plaintext files with mode 0600 under `ORBD_HOME`.
- **Portal over HTTP only.** It has no TLS; keep it on loopback or behind a TLS proxy.
- **No egress filtering on the normal network.** Orbs on `orbd-net` (`--network full`, or
  outside agent runs) have unrestricted internet access.
- **Cloud metadata endpoint.** `169.254.169.254` was unreachable in this environment. That is
  a property of the environment, not something ImOrb enforces.

## Unverified by design

The live-model and real-hardware tests stay ignored and unverified until they are actually
run (see [roadmap.md](roadmap.md)).

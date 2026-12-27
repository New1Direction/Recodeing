# Getting started: your first orb

**Want a graphical installer?** See [Linux installation](installation.md) for the
native Debian/Ubuntu package, application-menu launcher and explicitly authorized
host preparation. It needs no terminal or Rust toolchain on the user's machine.

**Want the browser-only coding journey?** On a host with Recodeing's workspace runtime and its
prerequisites already installed, open `ImOrb.desktop` (the existing launcher name): connect an
API provider, create a workspace,
describe a task and approve its dollar cap. See [Beginner workbench setup](workbench.md#beginner-journey-configured-linux-host).
You do not need a terminal for that daily workflow. Host installation is still an
administrator step; the launcher is not an OS installer.

This walkthrough creates a tiny project, runs a real test inside Docker, submits a durable
task, and checks suspend/wake and cold restart. **It makes no model calls and needs no API key.**
Run commands in Bash on the Linux host that will own the orbs, not inside an existing project
orb. Initial image downloads and builds use the host's network.

## 1. Prepare the host

Use a dedicated, disposable Linux development machine first. You need:

| Requirement | Why |
|---|---|
| Git, a current stable Rust toolchain supporting edition 2024, a C compiler, a C++20 compiler and `pkg-config` | Build `orbd`, bundled SQLite and Recodeing's native code, which the shared safety rules bring along |
| Bun | Host-side coding loop and TypeScript tests; the orb image also includes Bun |
| Docker Engine running and accessible to your non-root user | Build templates and run managed workspaces |
| `nftables`, `sudo`, Linux bridge netfilter | Enforce the managed-orb network boundary |
| Python 3 | Development/acceptance tooling, not required for the tiny project itself |

Install these through your distribution and the tools' official installers. Docker access
is root-equivalent: do not grant it to untrusted users. On Debian/Ubuntu, the build/network
packages include `build-essential pkg-config python3 nftables iproute2 jq git`.

Check the existing configuration:

```bash
git --version
cargo --version
bun --version
docker info --format '{{.ServerVersion}}'
sudo -n nft list tables
cat /proc/sys/net/bridge/bridge-nf-call-iptables
```

The last command must print `1`, and nftables must be usable noninteractively. If the bridge
sysctl is absent or `0`, have the host administrator configure `br_netfilter` and
`net.bridge.bridge-nf-call-iptables=1` for this dedicated host. The workspace host checks but
does not silently change that sysctl. Do not disable Docker's firewall or flush the host ruleset to
make an error disappear.

**Not a turnkey macOS/Windows host install.** The control host uses Linux-specific process,
network and locking features. A Mac is a separate optional runner, not a substitute for
this host. Read [security limits](security-limitations.md) before continuing.

## 2. Build the workspace runtime

```bash
# From the root of the combined Recodeing checkout:
cargo build --locked
export PATH="$PWD/target/debug:$PATH"
orbd host --help
```

If GitHub asks for authentication, use your normal repository access; never paste tokens
into documentation, issue comments or chat. The PATH export applies to this shell. For a
persistent installation, copy the built binary to a directory you own on PATH.

`.agents/setup` is an optional development bootstrap, **not** a read-only prerequisite
checker: it may install Rust, C tooling or Docker using sudo. Review it before running it.

## 3. Create a tiny committed repository

Use a fresh directory. It contains a working clamp function and one test covering values
below, inside and above its range. There are no package downloads or setup hooks.

```bash
DEMO_REPO=$(mktemp -d /tmp/imorb-example.XXXXXX)
cat > "$DEMO_REPO/math.ts" <<'EOF'
export function clamp(value: number, min: number, max: number) {
  return Math.min(max, Math.max(min, value));
}
EOF
cat > "$DEMO_REPO/math.test.ts" <<'EOF'
import { expect, test } from "bun:test";
import { clamp } from "./math";

test("clamp handles both bounds and interior values", () => {
  expect(clamp(-4, 0, 10)).toBe(0);
  expect(clamp(23, 0, 10)).toBe(10);
  expect(clamp(7, 0, 10)).toBe(7);
});
EOF
git -C "$DEMO_REPO" init -b main
git -C "$DEMO_REPO" add math.ts math.test.ts
git -C "$DEMO_REPO" -c user.name='Recodeing Demo' -c user.email='demo@example.invalid' \
  commit -m 'Create no-key demonstration project'
```

The workspace host copies **committed HEAD**, not uncommitted host edits. This temporary repository
is independent of the Recodeing source checkout.

## 4. Initialize and create

Choose a new home and orb name so this demo cannot overwrite another installation:

```bash
export ORBD_HOME="$HOME/.orbd-tutorial"
orbd host init
orbd host create tutorial --repo "$DEMO_REPO" --size small
orbd host list
orbd host exec tutorial bun test
```

Expected: the orb is `Running`; Bun reports **1 pass, 0 fail, 3 expect() calls**.
The first initialization builds a base image. Creation records the source commit, prepares
the workspace, publishes a cacheable snapshot and starts the supervisor. Missing hooks are
recorded as skipped, not treated as failures. No agent daemon or provider key is involved.

## 5. Submit a durable task

```bash
orbd host submit tutorial \
  '{"steps":[{"op":"write","name":"hello.txt","content":"Hello from Recodeing"}]}'
orbd host status tutorial
```

Submission prints a task ID; it does not wait for completion. In the JSON status, find
`orb.tasks` and rerun status until that task reaches `Completed`. Its artifact entry records
`hello.txt`, its size and SHA-256. The write creates a **task artifact**, not a source file:
look under `$ORBD_HOME/orbs/tutorial/state/artifacts/`, not in your local repository.

## 6. Pause and restart the environment

```bash
orbd host suspend tutorial
orbd host wake tutorial
orbd host exec tutorial bun test

orbd host stop tutorial
orbd host start tutorial
orbd host exec tutorial bun test
orbd host status tutorial
```

Both test invocations should still report **1 pass, 0 fail**. The task remains `Completed`.
Suspend freezes the container; wake continues it with a new activation. Stop ends its
processes; start brings the same workspace back with new processes. Neither is a backup.

![Real local walkthrough: passing tests across a cold restart and the retained completed task](images/walkthrough.png)

## 7. Clean up only this demo

If you are continuing into the coding guide, **keep the orb for now**. Otherwise, after
inspecting anything you want to keep:

```bash
# Deletes this orb's container, workspace and per-orb task state. Not other orbs.
orbd host destroy tutorial
orbd host snapshots list
```

Destroy keeps snapshots. If you want to reclaim the tutorial's snapshot, inspect the list
and delete **only its exact key** with `orbd host snapshots delete <key>`. Do not bulk-delete
Docker objects by label. The local `$DEMO_REPO` and `$ORBD_HOME` remain for your inspection;
remove only those specific tutorial directories when no longer needed.

## Next

- [Run a coding task](coding-workflow.md): explicit API spend, verification and human review.
- [Set up your project](project-setup.md): hooks, policies, checks and skills.
- [Troubleshoot a prerequisite or lifecycle failure](operations.md#troubleshooting).
- [Understand the architecture](architecture.md).

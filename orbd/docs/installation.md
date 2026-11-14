# Graphical Linux installer

The native `.deb` package targets **Debian 12 / Ubuntu 24.04 or newer**, with
systemd, a desktop browser and a working graphical PolicyKit authorization agent.
Build for the host architecture (amd64 or arm64). Windows, macOS, WSL, headless
servers and non-systemd distributions are not covered by this installer.

## No-terminal journey

1. Open the supplied `imorb_…deb` in your distribution's graphical package
   installer, review its dependencies, and authorize installation.
2. Open **ImOrb** from the applications menu. No source checkout, Rust toolchain,
   shell profile edits or manually copied login token is needed.
3. In the browser, review **Finish host installation**, check the consent box,
   and confirm. Respond to the OS administrator authorization dialog.
4. When setup reports Ready, create a workspace and connect your API provider.
   No model calls are made until you separately authorize a task's dollar cap.

This is a short graphical installation flow, not literally one unauthenticated
click. The graphical package manager must resolve dependencies from your normal
distribution repositories. Do not use an untrusted or unsigned download simply
because it has the right filename. Local builds are **unsigned development
packages**, not a signed release or an automatic-update channel.

## Exact changes and trust

The package installs ImOrb under `/usr/lib/imorb`, launch commands under
`/usr/bin`, application-menu metadata and third-party notices. It has **no
maintainer scripts** that download code, configure the host or run models.
Dependencies include Docker (`docker.io` or an already installed `docker-ce`),
Python 3.11+, nftables, sudo, kmod, Git, xdg-utils and PolicyKit. Review the
package manager's dependency/removal plan; cancel if it proposes removing an
existing installation you need. Existing Docker Desktop/rootless arrangements
are not supported by the host preparation helper.

Only after browser consent, setup downloads Bun **1.3.10** from its official
GitHub release over HTTPS, checks a pinned SHA-256 before extracting one fixed
binary, and places it under `~/.local/share/imorb/runtime/bin`. No remote shell
script runs, no global Bun installation changes, and Bun is never run as root.
The x64 build uses the baseline CPU asset. Downloads need Internet access.

The root-owned helper then requests OS authorization and:

- loads `br_netfilter` and persists it in `/etc/modules-load.d/imorb.conf`;
- enables `net.bridge.bridge-nf-call-iptables=1`, including the persistent
  `/etc/sysctl.d/90-imorb.conf` setting;
- grants the authorizing local user membership in `docker`;
- writes a validated per-user `/etc/sudoers.d/imorb-UID` rule permitting
  passwordless `/usr/sbin/nft` as root and `/usr/bin/docker` as that same user
  with the Docker group (so the current desktop session needs no logout);
- enables and starts `docker.service`, without restarting an already running
  engine, deleting containers or changing the global firewall ruleset.

**Docker access is root-equivalent.** Passwordless nftables also grants broad
host network authority. Use a dedicated trusted development host, not a shared
untrusted account. The helper accepts no browser-supplied paths or commands and
uses the authorizing PolicyKit caller identity. Differing existing ImOrb-named
configuration files or symlinks are refused rather than overwritten. A packaged
Docker wrapper activates the granted group for each command without logout.

Setup records status in SQLite. A restart marks unfinished setup Interrupted;
it never silently replays a privileged action. Denial, interrupted downloads or
system failures preserve partial changes and require explicit retry. Ready
means the last runtime/Docker/nftables/bridge checks passed, not a current
provider, billing, kernel-isolation or model-quality certification.

## Build, removal and qualification

Maintainers build locally with `scripts/build-installer.sh` (Rust, Python and
dpkg-deb required). It emits a package and checksum under `target/installer/`;
it does not install or publish them. The minimum libc version conservatively
matches the builder. Cargo dependency declarations and available upstream
license/notice files are included; this is not a complete legal/CVE audit.
Bun is downloaded directly by the user rather than redistributed in the package.

Remove ImOrb through the graphical package manager. Your host data, credentials,
workspaces, Bun download, Docker group grant and explicitly consented system
configuration are deliberately retained. An administrator can remove the exact
ImOrb configuration files and revoke that user's Docker membership after checking
other software's needs; removal never deletes Docker containers, images or data.

Qualification distinguishes package extraction/CLI and browser/API/permission
contract tests from a clean graphical OS installation. On 2026-10-27 the amd64
development package was tested in a fresh Ubuntu 24.04.5 cloud-image VM with
XFCE, Epiphany and GDebi, under QEMU software emulation. Graphical dependency
resolution, real PolicyKit authorization/cancellation, Docker access without
logout, browser workspace creation and host-setup persistence across reboot
passed. No provider credentials or model calls were used.

Two release blockers remain from that test: the first cold browser launch returned
HTTP 401 (cause unconfirmed; warm menu reopening connected), and after reboot a
stopped workspace container was incorrectly reported as Running. Normal app
reopening did not restart it; recovery by starting a paid task was not tested.
Ready only certifies the host prerequisite checks, not workspace liveness.
This is not stock Ubuntu GNOME qualification or a production release. Upgrade,
removal and native ARM64 remain untested; an amd64 package is not an ARM64 validation.

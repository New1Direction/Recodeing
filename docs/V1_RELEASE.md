# Recodeing v1.0 Guide & Release Notes

**Recodeing `v1.0.0`** brings together local-first coding agents, **Interactive Multi-Agent Swarms**, an OS-sandboxed terminal UI and Mac desktop app, Bots, Pressings, and verified turn receipts into one unified release.

---

## What is in Recodeing v1.0

### 1. Interactive Multi-Agent Swarms (`/swarm`)
Coordinate a Coordinator plus up to 16 specialized workers in parallel:
- **Public `@mention` board & reactive wakeups:** Agents post briefs, status updates, and `[DONE]` markers on a shared board that wakes mentioned teammates automatically.
- **Optional Git worktree isolation:** Run readers in `inherit` mode and parallel builders in `share` or `branch` worktrees (`create_worker_worktree`), then review exact diffs and merge cleanly from the **Inspector** drawer.
- **Live tool streaming & SSE graph:** Watch tool activity update live, scrub through historical graph snapshots on the **Flow & Mentions Graph**, and inspect visual **Captures**.
- **Lean initial footprint:** Swarms assets (`swarms.js` and `swarms.css`) lazy-load on first use via `ensureSwarmsLoaded()` so the core dashboard starts fast.

See [the Swarm guide](SWARM_GUIDE.md) for both `/swarm` UI workflows and isolated `--swarm` CLI proposal runs.

### 2. Safe-by-default Execution & `recode-line@v1` Guarantees
- **OS Sandboxing (`--booth`):** Commands default to Seatbelt confinement on macOS and kernel confinement on Linux (`--booth required`).
- **Explicit Permission Gates (`--gate`):** Interactive runs asked before each change in 1.0, and use `--gate workspace` today; pass `--gate dev` (blocks reading `.ssh`, `.aws`, `.env*`), `--gate ask`, `--no-push`, or `--full-auto`.
- **Verified Turn Receipts & Pre-done Checks:** Syntax, build, and test checks run automatically (`--verify-before-done`), and every turn ends with a receipt reporting observed checks.
- **Strict JSON Streaming (`#95`):** `recode -x --output-format stream-json` now guarantees a bounded terminal `result` line even when an oversized line exceeds `MAX_LINE_BYTES` (1 MiB), emitting `error_code: "output_too_large"`.

### 3. Self-Updater, Live Telemetry & Zero Analytics
- **One-command updates (`recode update` / `recode update --check`):** Updates both `~/.local/bin/recode` and `~/Applications/Recodeing.app` on macOS, verified with SHA-256 checksums.
- **Codex-style cached update notice:** Interactive sessions perform at most one daily bare `HEAD` request to `github.com/New1Direction/Recodeing/releases/latest` (skipped in CI, pipes, `--mock`, `--demo`, or when `RECODE_NO_UPDATE_CHECK=1` / `ui.check_updates = false` is set). No analytics or crash telemetry are ever sent.
- **Live cost & cache metrics (`recode top`):** Track live session spend, cache hit rates, and per-channel cost breakdown.

### 4. Everyday App & Editor Polish
- **One-click chat copy controls:** Inline `⧉` copy buttons on backtick values, hex/base58 addresses, and links (without breaking URLs/paths or selection `textContent`), plus `Copy` buttons on fenced code blocks.
- **Multiple surfaces:** Native macOS desktop window (`Recodeing.app` / `recode open`), terminal UI (`recode`), loopback Browser dashboard (`recode dashboard`), zero-install PWA Browser OS, ACP editor integration (`recode acp` for Zed / T3 Code), VS Code / Neovim launchers, Bots, Pressings gallery, Trace Vault exports, 12 Looks, 24 live wallpapers, and **Uphill / Climb** project scoring.

---

## Install & Upgrade to v1.0.0

```sh
# Fresh install (macOS & Linux): installs `recode` in ~/.local/bin and Recodeing.app on macOS
curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh

# Upgrade an existing install (CLI + Mac app)
recode update

# Check without installing
recode update --check
```

The Homebrew formula in this repository ([`packaging/homebrew/recode.rb`](../packaging/homebrew/recode.rb)) is not published yet. You can also build from source with Rust 1.92+:

```sh
git clone https://github.com/New1Direction/Recodeing.git
cd Recodeing
cargo build --release -p recode --bin recode
./target/release/recode --doctor
```

---

## Known Boundaries & Limits

- **Supported platforms:** macOS (Apple Silicon & Intel) and Linux (`x86_64` & `aarch64` musl). Windows is not supported.
- **macOS signing:** Release `Recodeing.app` bundles are signed ad hoc unless Apple Developer ID signing secrets are set; copies installed by `install.sh` or `recode update` open normally, while browser downloads from Releases require **Open Anyway** once in **System Settings → Privacy & Security**.
- **Human review still matters:** Redaction, sandboxing, automated checks, and model reviews reduce risk but do not guarantee security or correctness. Always inspect proposed diffs and worktree branches before merging.

See the [full changelog](../CHANGELOG.md), [safety guide](SAFETY.md), and [CLI reference](REFERENCE.md).

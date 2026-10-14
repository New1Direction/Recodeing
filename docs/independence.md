# Independence from Amp

ImOrb is independent when it can be recovered, built, tested and run without Amp. This file
records what still depends on Amp, and how to recover without it.

## Dependency inventory

| Dependency | Kind | Status |
|---|---|---|
| Canonical Git remote (`origin`, Amp-hosted) | Hosting | **Open.** A private GitHub mirror (`New1Direction/ImOrb`) is planned. The repo must be created by the owner, because this environment's GitHub token cannot create repositories. Until then a verified `git bundle` is the off-Amp backup |
| Development compute (Amp orb) | Environment | Development so far ran in an Amp orb. The suite is set up to run on GitHub Actions (`.github/workflows/ci.yml`) and on any Linux host with Docker, Rust and Bun |
| `.agents/resume` used `amp orb service` to start Docker | **Hidden build/test dependency** | **Fixed.** It now uses an already-running daemon, systemd, `amp` only if present, or a plain background `dockerd` |
| `.agents/setup` | Environment | No Amp dependency. It uses rustup and Docker's Debian repository |
| Engineering conversation history (Amp threads) | Knowledge | The reasoning behind each spike lives in Amp threads, linked by `Amp-Thread-ID` commit trailers. Reviewed outcomes are in Git (`docs/`, `AGENTS.md`); the conversations themselves are not exported. Treat the trailers as optional references |
| `refs/amp/thread-base` | Local ref | Amp bookkeeping. It points at an ancestor of `main`, is included in the bundle, and is not needed |
| Links to ampcode.com docs | Documentation | References only |
| Runtime (`orbd`, agentd, portal, egress, engines) | Code | No Amp dependency. Model access is OpenRouter or Anthropic API keys held by the host. Nothing calls Amp services |
| `.gitignore` entries `/.amp/in/`, `/.amp/portals/` | Scratch paths | Harmless outside Amp |

## Recovery without Amp

From GitHub, once the mirror exists:

```bash
git clone git@github.com:New1Direction/ImOrb.git && cd ImOrb
```

From the bundle backup (`imorb-<sha>.bundle`, with its sha256 recorded next to it):

```bash
sha256sum -c imorb-<sha>.bundle.sha256
git bundle verify imorb-<sha>.bundle
git clone imorb-<sha>.bundle ImOrb && cd ImOrb && git remote remove origin
```

Then, on Linux with Docker, Rust (edition 2024 toolchain) and Bun:

```bash
.agents/resume            # makes sure dockerd is running
scripts/check.sh --full   # build, all Rust tests, both Bun suites
```

## Verification log

| Date | Check | Result |
|---|---|---|
| 2026-10-14 | `git bundle --all` of `e194ab0` (14 commits, all refs) verified. A fresh clone from the bundle was built and tested under `env -i` with 9 variables (HOME, CARGO_HOME, RUSTUP_HOME, PATH, USER, LANG, ORBD_CLAUDE_BIN), so no Amp, GitHub or model credentials. A fresh `CARGO_HOME` meant all crates came from crates.io | **69 passed, 0 failed, 5 ignored**; both Bun suites passed; no test skipped (the engine tests used the real `claude` binary). This still ran on Amp-provided compute |
| 2026-10-14 | GitHub mirror `github.com/New1Direction/ImOrb` (private) created by the owner. All refs pushed (`main` at `b2ad946`, no tags exist). A fresh clone from GitHub matches local: 16 commits, same root commit `a6a990c`, same tree `c20ea4f9…`, and `git fsck` is clean | **Pass** |
| 2026-10-14 | GitHub Actions `ci` run [38608342590](https://github.com/New1Direction/ImOrb/actions/runs/38608342590) on `b2ad946`, `ubuntu-24.04` runner | **Failed, no test results.** Checkout, Rust, Bun, Node, the official Claude Code client (npm) and Docker all set up, and `cargo build --locked --tests` succeeded in 68 s, so the **build is proven outside Amp**. `cargo test` started at 17:39:49 and never completed. At 18:25:23 GitHub ended the job with "The hosted runner lost communication with the server" (killed runner process, CPU/memory starvation, or blocked network). GitHub kept no job log (404), so no per-test result exists. The suite takes about 12 min locally, so the runner was in trouble long before it died. Cause not yet identified. `ci.yml` now runs one step per test binary with its own timeout, and prints memory/disk/Docker usage between steps. The next run will name the failing binary even if the runner dies again |

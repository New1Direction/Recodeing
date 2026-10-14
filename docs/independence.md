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
| pending | GitHub Actions run of `ci.yml` on GitHub-hosted runners | Waiting for the GitHub repository |

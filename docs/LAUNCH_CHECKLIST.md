# Public launch checklist

Recodeing is an early build. Use this checklist to prepare a public launch without treating a
scripted demo or a successful build as proof of production readiness. Record the tested versions,
results, and unresolved problems alongside the release you plan to publish.

## Repository and distribution

- [x] Decide when the repository should be public and review the files **and history** for material
      that should not be shared before changing visibility (`New1Direction/Recodeing` is public).
- [x] Inspect the bundled evidence archives (`orbd/docs/evidence/*.tar.gz`) and generated assets
      (`docs/assets/`, `docs/`, `examples/`, `README.md`) for private project data, credentials,
      and usage rights (`2026-12-07` scan: zero secrets/PII hits; conceptual artwork limits documented
      in `docs/assets/README.md`).
- [x] Confirm the rights and attribution for all Recodeing sources, including the workspace
      runtime's [imported history](MERGE_NOTES.md), and review third-party notices. Root license
      texts (`LICENSE-MIT`, `LICENSE-APACHE`) match `MIT OR Apache-2.0`; `orbd/Cargo.toml` and
      `orbd/runner/Cargo.toml` now declare `license.workspace = true`, and root
      [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md) documents imported/bundled notices.
- [x] Choose a private security-reporting channel and make sure the instructions in
      [SECURITY.md](../SECURITY.md) work for people outside the project (GitHub Private
      Vulnerability Reporting enabled on `New1Direction/Recodeing` and linked directly).
- [x] Decide what will be distributed. Releases publish macOS (`aarch64`/`x86_64` CLI + ad-hoc/self-signed
      `Recodeing.app`) and static Linux musl (`aarch64`/`x86_64`) archives with SHA-256 checksums,
      `install.sh`, npm wrapper (`packages/recodeing`), Homebrew formula (`packaging/homebrew/recode.rb`),
      and `recode update` (Apple Developer ID notarization remains optional).
- [x] Publish the documentation site: `Deploy Pages` publishes the landing site and browser app on
      GitHub Pages from `main`.

## Experience and evidence

- [x] Run the documented build and offline dashboard demo in a clean supported environment,
      covering CLI `--version`, `--doctor`, `dashboard --demo`, and the live demo Swarm.
- [x] With an authorized test account and spending limit, exercise representative real-provider
      tasks (`2026-12-07` on `v1.4.0` macOS `arm64`: verified live `claude-agent` `claude-sonnet-5-5`
      with `--gate workspace --booth required` across `read_file` + back-to-back single-phase
      `patch` edits; `gemini-agent` & `chatgpt` remain unit/server-tested where CLIs/OAuth tokens
      are absent on the local host).
- [ ] Exercise the VS Code extension in an installed host, including selection review and failure
      paths. Test Neovim in supported versions and document any platform-specific gaps.
- [x] Run the repository checks (`scripts/check.sh`) and confirm GitHub Actions (`combined-checks`,
      `Deploy`, and `Release`) pass on `main` and release tags. The full Docker suite requires a
      disposable host; model-backed testing needs separate authorization and setup.
- [ ] Test a beginner's new-project path and a developer's existing-project path with real people.
      Record where they get stuck and whether they can review the work.
- [x] Review the README, screenshots, diagrams, and announcements against the actual build (`2026-12-07`):
      mock demos are labeled as scripted, benchmarks preserve exact Dec 2 `RESULTS_V2.md` suite
      provenance/caveats, and all 10 `docs/assets/*.svg` diagrams match `v1.4.0`.

## Limits

This checklist does not authorize making the repository public, publishing a release, contacting
users, or spending money. Passing it is not a guarantee of security or correctness. The
[safety guide](SAFETY.md), [dashboard guide](DASHBOARD.md), and [product direction](PRODUCT_DIRECTION.md)
explain current boundaries and open work.

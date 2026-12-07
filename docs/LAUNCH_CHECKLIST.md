# Public launch checklist

Recodeing is an early build. Use this checklist to prepare a public launch without treating a
scripted demo or a successful build as proof of production readiness. Record the tested versions,
results, and unresolved problems alongside the release you plan to publish.

## Repository and distribution

- [x] Decide when the repository should be public and review the files **and history** for material
      that should not be shared before changing visibility (`New1Direction/Recodeing` is public).
- [ ] Inspect the bundled evidence archives and generated assets for private project data,
      credentials, and usage rights. Automated secret scans do not establish that they are safe.
- [ ] Confirm the rights and attribution for all Recodeing sources, including the workspace
      runtime's [imported history](MERGE_NOTES.md), and review third-party notices. Root license
      texts (`LICENSE-MIT`, `LICENSE-APACHE`) match the declared `MIT OR Apache-2.0`; the
      workspace runtime's own metadata, its attribution, and a third-party notice file still
      need review.
- [ ] Choose a private security-reporting channel and make sure the instructions in
      [SECURITY.md](../SECURITY.md) work for people outside the project.
- [x] Decide what will be distributed. Releases publish macOS (`aarch64`/`x86_64` CLI + ad-hoc/self-signed
      `Recodeing.app`) and static Linux musl (`aarch64`/`x86_64`) archives with SHA-256 checksums,
      `install.sh`, npm wrapper (`packages/recodeing`), Homebrew formula (`packaging/homebrew/recode.rb`),
      and `recode update` (Apple Developer ID notarization remains optional).
- [x] Publish the documentation site: `Deploy Pages` publishes the landing site and browser app on
      GitHub Pages from `main`.

## Experience and evidence

- [x] Run the documented build and offline dashboard demo in a clean supported environment,
      covering CLI `--version`, `--doctor`, `dashboard --demo`, and the live demo Swarm.
- [ ] With an authorized test account and spending limit, exercise representative real-provider
      tasks. Record the provider, model, environment, cost when known, failures, and outcomes.
- [ ] Exercise the VS Code extension in an installed host, including selection review and failure
      paths. Test Neovim in supported versions and document any platform-specific gaps.
- [x] Run the repository checks (`scripts/check.sh`) and confirm GitHub Actions (`combined-checks`,
      `Deploy`, and `Release`) pass on `main` and release tags. The full Docker suite requires a
      disposable host; model-backed testing needs separate authorization and setup.
- [ ] Test a beginner's new-project path and a developer's existing-project path with real people.
      Record where they get stuck and whether they can review the work.
- [ ] Review the README, screenshots, and announcements against the actual build. Identify mock
      demonstrations as scripted and avoid claims of parity, security guarantees, or benchmark
      superiority that have not been established.

## Limits

This checklist does not authorize making the repository public, publishing a release, contacting
users, or spending money. Passing it is not a guarantee of security or correctness. The
[safety guide](SAFETY.md), [dashboard guide](DASHBOARD.md), and [product direction](PRODUCT_DIRECTION.md)
explain current boundaries and open work.

# Public launch checklist

Recodeing is an early build. Use this checklist to prepare a public launch without treating a
scripted demo or a successful build as proof of production readiness. Record the tested versions,
results, and unresolved problems alongside the release you plan to publish.

## Repository and distribution

- [ ] Decide when the repository should be public and review the files **and history** for material
      that should not be shared before changing visibility.
- [ ] Inspect the bundled evidence archives and generated assets for private project data,
      credentials, and usage rights. Automated secret scans do not establish that they are safe.
- [ ] Confirm the rights and attribution for all Recodeing sources, including the workspace
      runtime's [imported history](MERGE_NOTES.md), and review third-party notices. Choose and
      include appropriate root license texts. Workspace package metadata currently declares
      `MIT OR Apache-2.0`; the checkout does not include root license texts and the workspace
      runtime has its own metadata and attribution.
- [ ] Choose a private security-reporting channel and make sure the instructions in
      [SECURITY.md](../SECURITY.md) work for people outside the project.
- [ ] Decide what will be distributed. The documented first run currently builds from source;
      there is no published installer, release package, or hosted extension established here.
- [ ] Publish the documentation site only after choosing hosting, a public address, and a
      maintenance plan. The Fumadocs build alone does not deploy it.

## Experience and evidence

- [ ] Run the documented build and offline dashboard demo in a clean supported environment.
      Check both the first-run instructions and the behavior when setup fails.
- [ ] With an authorized test account and spending limit, exercise representative real-provider
      tasks. Record the provider, model, environment, cost when known, failures, and outcomes.
- [ ] Exercise the VS Code extension in an installed host, including selection review and failure
      paths. Test Neovim in supported versions and document any platform-specific gaps.
- [ ] Run the repository checks and make sure the GitHub Actions jobs actually start and pass on
      the release commit. The full Docker suite requires a disposable host; model-backed testing
      needs separate authorization and setup.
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

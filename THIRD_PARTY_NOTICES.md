# Third-Party Notices and Attribution

Recodeing is dual-licensed under the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT License](LICENSE-MIT), at your option (`MIT OR Apache-2.0` across workspace crates, including `orbd` and `orbd-runner`).

## Imported Workspace Runtime (`orbd/` and `orbd/runner/`)

- The durable workspace runtime under `orbd/` and `orbd/runner/` derives from the **ImOrb** runtime imported at commit `16ae04a9d743d60033880789bc9bc11fc4ddb4fd` (see [docs/MERGE_NOTES.md](docs/MERGE_NOTES.md)).
- Adopted workspace skill licenses under `orbd/agent/skills/` retain their MIT notice in [orbd/agent/skills/LICENSE](orbd/agent/skills/LICENSE).
- Portable repository skills under `.agents/skills/` follow the open `SKILL.md` format distributed with this repository under `MIT OR Apache-2.0`.

## Embedded and Bundled Front-End Components

- **Documentation site (`docs-site/`):** Powered by Next.js, Fumadocs (`fumadocs-core`, `fumadocs-ui`, `fumadocs-mdx`), and Lucide icons under their respective MIT licenses (`docs-site/package-lock.json`).
- **Rust & Node dependencies:** All transitive Rust crate licenses are resolved via `Cargo.lock`, and npm wrapper/docs dependencies are tracked in `packages/recodeing/package.json` and `docs-site/package-lock.json`.

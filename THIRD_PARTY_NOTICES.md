# Third-Party Notices and Attribution

Recodeing is dual-licensed under the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT License](LICENSE-MIT), at your option (`MIT OR Apache-2.0` across workspace crates, including `orbd` and `orbd-runner`).

## Imported Workspace Runtime (`orbd/` and `orbd/runner/`)

- The durable workspace runtime under `orbd/` and `orbd/runner/` derives from the **ImOrb** runtime imported at commit `16ae04a9d743d60033880789bc9bc11fc4ddb4fd` (see [docs/MERGE_NOTES.md](docs/MERGE_NOTES.md)).
- Adopted workspace skill licenses under `orbd/agent/skills/` retain their MIT notice in [orbd/agent/skills/LICENSE](orbd/agent/skills/LICENSE).
- Portable repository skills under `.agents/skills/` follow the open `SKILL.md` format distributed with this repository under `MIT OR Apache-2.0`.

## Built-in riffs (`crates/recode-ext/riffs/` and `crates/recode-studio/`)

The built-in riffs and the code behind them follow ideas, rules and procedures from
[google-gemini/demolab](https://github.com/google-gemini/demolab), studied at commit
`5fea8df7114d443f147665f2c9917889361c1444`. Copyright 2026 Google LLC, licensed under the Apache License,
Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE)). DemoLab has no NOTICE file. No file of it is
included here. The texts and the code were written for Recodeing and changed from what they
follow; the parts closest to the original are these, and the riff texts are offered under
Apache-2.0 for that reason:

| DemoLab skill | What Recodeing follows | Where it is here | What changed |
| --- | --- | --- | --- |
| `deep-research` | Primary sources first, exact quotes for numbers, conflicts said out loud, an unresolved section | `riffs/research`, `recode-studio/src/evidence.rs` | A program checks quotes, sums and conflicts instead of the model checking itself |
| `gemini-frontend-design` | Direction from the subject, rules on type, color and layout, the list of stock looks | `riffs/design`, `recode-studio/src/audit.rs` | Rules that can be measured are measured on the rendered page |
| `research-visuals` | One message per figure, marks checked against data, picture prompts | `riffs/visualize`, `recode-studio/src/chart.rs`, `recode-studio/src/diagram.rs` | Drawn by a renderer from a spec, with no image model |
| `nano-banana-parallax` | Depth planes, reversible scroll progress, screenshot hooks, texture limit | `riffs/cinematic`, `recode-studio/src/scene.rs` | A compiler to one HTML file with CSS transforms, no WebGL or Node packages |
| `research-visuals`, `nb3.py` | The Gemini image request shape and default model | `recode-studio/src/image.rs` | A request is sent once and never repeated after a timeout |

`riffs/autoresearch` and `recode-studio/src/trial.rs` have no counterpart in DemoLab.

## Embedded and Bundled Front-End Components

- **Documentation site (`docs-site/`):** Powered by Next.js, Fumadocs (`fumadocs-core`, `fumadocs-ui`, `fumadocs-mdx`), and Lucide icons under their respective MIT licenses (`docs-site/package-lock.json`).
- **Rust & Node dependencies:** All transitive Rust crate licenses are resolved via `Cargo.lock`, and npm wrapper/docs dependencies are tracked in `packages/recodeing/package.json` and `docs-site/package-lock.json`.

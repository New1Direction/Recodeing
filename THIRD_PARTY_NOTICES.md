# Third-Party Notices and Attribution

Recodeing is under the [MIT License](LICENSE): every workspace crate, `orbd` and `orbd-runner`
included, `native/`, `engine/`, `solo/`, the npm package, the editor extensions, the built-in riffs
and the skills under `.agents/skills/`. Releases up to `v1.32.0` were offered under MIT or
Apache-2.0, and copies of those keep that choice.

What follows came from others and keeps its own terms.

## In this repository

| What | Where | License |
| --- | --- | --- |
| Space Grotesk font, Copyright 2020 The Space Grotesk Project Authors | `crates/recode-server/ui/space-grotesk.woff2`, built into `recode` | [SIL Open Font License 1.1](crates/recode-server/ui/LICENSE-space-grotesk) |
| Redaction rules adapted from `korg-ledger`, Copyright 2026 Ares | `crates/recode-tape/src/redact.rs` | [MIT](crates/recode-tape/LICENSE-korg-redaction) |
| Workspace skills adapted from [pstack](https://github.com/backnotprop/pstack), Copyright 2026 Lauren Tan | `orbd/agent/skills/` | [MIT](orbd/agent/skills/LICENSE) |

The workspace runtime under `orbd/` and `orbd/runner/` comes from Recodeing's own **ImOrb** runtime,
imported at commit `16ae04a9d743d60033880789bc9bc11fc4ddb4fd` (see
[docs/MERGE_NOTES.md](docs/MERGE_NOTES.md)).

## Built-in riffs (`crates/recode-ext/riffs/` and `crates/recode-studio/`)

The built-in riffs and the code behind them follow ideas, rules and procedures from
[google-gemini/demolab](https://github.com/google-gemini/demolab), studied at commit
`5fea8df7114d443f147665f2c9917889361c1444`. DemoLab is Copyright 2026 Google LLC, under the Apache
License, Version 2.0, and has no NOTICE file. No file of it is included here. The texts and the code
were written for Recodeing and are under MIT like the rest. This table is credit for the ideas:

| DemoLab skill | What Recodeing follows | Where it is here | What changed |
| --- | --- | --- | --- |
| `deep-research` | Primary sources first, exact quotes for numbers, conflicts said out loud, an unresolved section | `riffs/research`, `recode-studio/src/evidence.rs` | A program checks quotes, sums and conflicts instead of the model checking itself |
| `gemini-frontend-design` | Direction from the subject, rules on type, color and layout, the list of stock looks | `riffs/design`, `recode-studio/src/audit.rs` | Rules that can be measured are measured on the rendered page |
| `research-visuals` | One message per figure, marks checked against data, picture prompts | `riffs/visualize`, `recode-studio/src/chart.rs`, `recode-studio/src/diagram.rs` | Drawn by a renderer from a spec, with no image model |
| `nano-banana-parallax` | Depth planes, reversible scroll progress, screenshot hooks, texture limit | `riffs/cinematic`, `recode-studio/src/scene.rs` | A compiler to one HTML file with CSS transforms, no WebGL or Node packages |
| `research-visuals`, `nb3.py` | The Gemini image request shape and default model | `recode-studio/src/image.rs` | A request is sent once and never repeated after a timeout |

`riffs/autoresearch`, `riffs/investigate-mistakes` and `recode-studio/src/trial.rs` have no
counterpart in DemoLab.

## Dependencies

Dependencies are not in this repository and keep their own licenses.

- **Rust crates:** most offer MIT. Some in the `recode` program do not: `agent-client-protocol`,
  `rmcp` and `sync_wrapper` are Apache-2.0, and others are under ISC, BSD-3-Clause, Zlib or
  Unicode-3.0. `cargo tree -p recode -e normal --format '{p} {l}'` lists them all.
- **Documentation site (`docs-site/`):** Next.js and Fumadocs (`fumadocs-core`, `fumadocs-ui`,
  `fumadocs-mdx`) are MIT and Lucide icons are ISC. `docs-site/package-lock.json` names the license of
  each package.

## Limits

- The release downloads hold the program alone. They do not carry this file, the font's license or
  the license texts of the Rust crates built into it.

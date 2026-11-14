# Documentation visuals

| File | Purpose |
| --- | --- |
| `recodeing-hero.png` | Original AI-generated editorial artwork made for the documentation. It is conceptual, not an architecture diagram. |
| `swarm-flow.svg` | Editable diagram of the swarm's investigation, build, optional check, review, and handoff. |
| `copy-boundaries.svg` | Editable diagram of the original project, base, work, and optional check copies. |

The SVGs use text, paths, and local system fonts only. Their descriptions are included inside the
files, and the accompanying guides explain the same flows in text. When behavior changes, update
the diagrams and their adjacent explanations together.

## Limits

The visuals simplify the implementation. In particular, a project copy is not an operating-system
sandbox, remote workers are not implemented, and a model review does not guarantee correctness.
See [safety and boundaries](../SAFETY.md) and the [CLI reference](../REFERENCE.md).

---
name: creating-verification-skill
description: Generates a project verify skill and feature map. Use for create-verification-skill or projects without declared checks.
license: MIT
---
# Create verification skill

Adapted from backnotprop/pstack, Lauren Tan (2026), MIT; see ../LICENSE.

Interview the repository, not the user: identify user surfaces, exact startup/build commands, existing driving harnesses, observable evidence, isolation and cleanup. Read real source and docs; never invent selectors, checks, or successful runs.

When asked to create this artifact, write `.agents/skills/verifying-<project>/SKILL.md` with matching Agent Skills name/description frontmatter and:

```yaml
metadata:
  imorb:
    verify-command: bash .agents/skills/verifying-<project>/scripts/check.sh
```

This is executable project configuration, not a command extracted from prose. ImOrb snapshots these declared checks at task creation, combines them with the operator's --verify command, and executes both in the orb and fresh sandbox. A newly generated declaration takes effect on the next run; run it manually now. User/global skills cannot declare project verification commands.

Write real Launch, Doctor (read-only health check), Drive, Evidence, Cleanup, and Helpers sections. Prefer existing repo scripts and harnesses. Launch must reach a usable state from empty owned state, including migrations and seed data. Drive the real user path; verify side effects as well as output. Dry-run names alone do not establish safety. Clean only resources this run created; evidence must survive cleanup. Document executable helpers with exact invocation.

Seed `features/README.md` and one file per identified top-level feature (start with 3–5). Index every file. Each feature has: Sub-features; How to get to it (user POV); Driving it with the chosen harness; Gotchas. State prerequisites, entry points, actions, expected observable results, and failure evidence. Do not weaken journeys when seed data is missing.

Execute the generated instructions: launch, doctor, drive at least one feature, capture output, cleanup, and confirm evidence survives. Failed iterations also clean up. Mark unsupported target environments unverified, not passed. A never-executed skill is a draft. Report exact checks and feature coverage, then offer maintaining-verification-skill. Shared rule changes still go through propose_improvement; generation explicitly requested by the operator may edit the new skill artifact.

# Coding contractor

## Sub-features

Task procedures, project/user Agent Skills, feature-map resources, declared checks,
undefined-returning imported-function audits, different-model review and repair.

## How to get to it (user POV)

Create an orb, then start a natural-language task with `orbd host agent start`.
Configure `ORBD_REVIEW_MODEL` on the start command to enable cross-model review.
Follow events with `agent watch` and inspect the completed receipt.

## Driving it with the Rust integration harness

Run `cargo test --test agent contractor_skills_declared_checks_vacuity_and_cross_model_review -- --nocapture`.
The harness drives real CLI starts, skill loading and resource reads, writer edits,
a blocking different-model review, repair, and a fresh-sandbox rerun. Expected end
state: first task Completed only after the second review; same-model start refused;
recovery task Paused on unknown reviewer usage until one explicit negative-turn
retry grant, then Completed with the original request hash and lost reservation
retained; weak-test task Failed despite green ordinary tests because a tautology
survives mutation. Ordinary resume must not replace the interrupted reviewer.

## Gotchas

Requires Docker and Bun. Reviewers are scripted API fixtures, not actual provider
models. Runtime mutation covers Bun static JS/TS project-function imports; other
languages/runners are explicitly unsupported and remain a reviewer coverage concern.

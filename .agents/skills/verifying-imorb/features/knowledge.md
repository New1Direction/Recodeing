# Shared knowledge

## Sub-features

Shared contract digests, per-orb branches, skill inheritance, proposed learning and
human-reviewed instruction updates.

## How to get to it (user POV)

Inspect `orbd host contract --orb-name <orb>`. Agents use history tools and
`propose_improvement`; operators inspect and approve proposals through `orbd thread`.

## Driving it with the Rust integration harness

Run `cargo test --test agent shared_knowledge_is_inherited_isolated_and_updated_only_by_reviewed_merge -- --nocapture`.
Expected: same-commit orbs inherit the same contract but own separate branches; a
second concurrent writer is refused; proposals cannot silently edit shared rules;
the reviewed merge reaches subsequently created orbs.

## Gotchas

Requires Docker. The fixture's tests must assert concrete add results, not compare
two calls which would both become undefined under mutation. A human approval in
the fixture is simulated with the actual proposal approval CLI, not a production write.

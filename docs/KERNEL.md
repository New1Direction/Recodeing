# The decision kernel

`crates/recode-kernel` holds the rules that decide what a run may do, as plain functions over
plain values. The runtime does everything else: it keeps the kernel's state behind its own lock,
sends the requests, saves them and turns the kernel's refusals into its own coded errors.

The kernel has no `std`, no heap, no `unsafe` and no dependencies. It reads no clock and makes no
random choice. Each step takes a state and returns the next one, or a refusal and nothing else.
That is what lets it build for chips with no operating system and lets a model checker cover
every input.

The design and the audit behind it: [design/2026-12-05-kernel-audit.md](design/2026-12-05-kernel-audit.md).

## What is in it

| Slice | Module | Decides | Used by |
| --- | --- | --- | --- |
| 1 | `budget` | whether a model request may be sent, and what a run has used | `recode-agent`'s `RunBudget`, shared by the agent, its helpers, search, swarms and evaluations |

The budget refuses a request that would pass any of its limits, checked in this order: the number
of requests, the sum of the output tokens requested, the spend ceiling
(`limits.max_cost_micro_usd`, checked against the measured cost of earlier requests, which must
be known, and the worst cases of the requests in flight, its own included) and the user-declared cost reservation. Reservations are never refunded. A missing or
overflowing count or cost makes its total unknown, never zero.

The kernel's refusals (`Refusal`, `NothingInFlight`, `InvalidLimits`) are plain types, not
`thiserror` enums, because the kernel has no dependencies. `recode-agent` maps each one to its
coded `BudgetError`, so errors still carry a code where they leave the runtime (AGENTS.md rule 11).

One rule changed when the budget moved into the kernel: finishing a request when none is in
flight is now refused (`nothing_in_flight`) and counts nothing. Before, it was counted, and could
make the totals look complete. No caller did this.

## Claims and their evidence

| Claim | Evidence | How to check |
| --- | --- | --- |
| No step can take a budget past any limit: requests, requested output, reservation, no more finished than admitted, and no estimate held once nothing is in flight | Model-checked: Kani's `every_step_keeps_the_limits` covers every budget within its limits and every step, for all values of every field | the `kernel-proofs` CI job (`cargo kani -p recode-kernel`) |
| A request is admitted only while the measured spend is known and below the spend ceiling | Model-checked, same proof | same |
| A request is admitted only while the measured spend plus the estimates held for requests in flight is below the spend ceiling and its own estimate still fits, so the spend and what is held never pass the ceiling at admission; under a ceiling a request with no estimate is refused; a finish never gives back more estimate than is held | Model-checked, same proof: `every_step_keeps_the_limits` asserts both for every estimated admission and finish, and passed the `kernel-proofs` job (1 harness, 0 failures). Also tested: `estimated_requests_are_admitted_only_while_the_estimates_in_flight_fit` (Hegel) | the `kernel-proofs` CI job (`cargo kani -p recode-kernel`); `cargo test -p recode-kernel` |
| No step can panic or overflow | Model-checked: Kani checks every arithmetic operation in the steps it runs | same |
| Spend is never forgotten: its sum only grows, and once unknown it stays unknown | Model-checked, same proof | same |
| A refused step changes nothing | By construction in the kernel (a refusal returns no state); tested for the runtime's lock in `recode-agent`'s `a_refused_step_changes_nothing` (Hegel) | `cargo test -p recode-agent --lib budget` |
| The kernel decides exactly as the budget it replaced, except for the one change above | Tested: `decides_exactly_as_the_budget_it_replaced` (Hegel) runs random limits and events through the kernel and through a copy of the old code, kept in `crates/recode-kernel/tests/oracle` only as a test | `cargo test -p recode-kernel` |
| A request is admitted or refused as in Solo's budget, except where the cases say why not | Tested: `the_budget_answers_as_the_shared_cases_say`, on the cases that Solo's own test reads too (`recode-run-budget@v1`) | `cargo test -p recode-kernel` |
| The same events give the same results | Tested: `the_same_events_give_the_same_results` (Hegel) | same |
| No run goes over a limit, read through the public API | Tested: `no_run_goes_over_a_limit` (Hegel) | same |
| The kernel needs no operating system, allocator or C library | Built for `thumbv7em-none-eabi`, `riscv32imac-unknown-none-elf` and `wasm32-unknown-unknown`; a static library of every step has no undefined symbols | `scripts/kernel-freestanding.sh`, the `kernel-freestanding` CI job |

Evidence classes, weakest first: **tested** (examples and random cases pass), **model-checked**
(Kani explored every input within the harness, with no bound on values), **built** (the
compiler and linker accepted it). Nothing here is proved in a theorem prover, and nothing is
checked against the compiled machine code.

## Numbers

Measured on an Apple M4 Mac with Rust 1.95.0 and the release profile, on 2026-12-05.

| Measure | Before (v0.8.1) | After slice 1 |
| --- | --- | --- |
| Budget code, in lines (no comments, blank lines, tests or proof) | 250 in `recode-agent/src/budget.rs`: types, errors and rules together | 328 in `recode-kernel`, and a 205-line adapter in `recode-agent` |
| Budget state | 168 bytes; 248 with its lock and limits | 192 bytes, limits included; 208 with its lock |
| One admit and one finish through the lock, median of three runs of 10 million | 9.3 ns (108 million a second) | 12.6 ns (79 million a second) |
| Release `recode` binary | 57,201,360 bytes | 57,200,688 bytes (672 smaller) |

Each kernel step returns a whole new budget, so a step copies its 192 bytes where the old code
changed a field in place. That is the 3 ns difference per pair. A model request takes about a
second, so it does not show in a run.

The throughput test is `budget::tests::step_throughput` in `recode-agent`, ignored by default:
`cargo test --release -p recode-agent --lib budget::tests::step_throughput -- --ignored --nocapture`.
The before numbers came from the same test on the v0.8.1 code (commit "test: measure the run
budget's step throughput", made before the kernel).

## Limits

- The proof covers the kernel's source as Kani compiles it, not the binary Recodeing ships, and
  not the runtime around it: the lock, the store, or whether the runtime calls `finish` once for
  each request it admitted.
- `finish` carries no request identity. A second `finish` for one request is refused only when
  nothing is in flight; while another request is in flight, it is counted against that one.
- The proof starts from any budget within its limits, a larger set than the budgets a run can
  reach. A property that holds only for reachable budgets would need a stronger invariant.
- Kani runs in CI only, on Linux, and its proof covers one harness. A failing proof fails the run,
  but `main` has no branch protection, so nothing stops a merge while it is red.
- The spend ceiling compares list prices, not a provider's bill. A request in flight counts at the
  worst case the runtime gives when it admits the request, and its measured cost replaces it when
  it finishes. The kernel trusts that worst case: if a request could cost more than the runtime
  said, the total can pass the ceiling. The runtime's worst case and its limits are in
  [the spend ceiling](REFERENCE.md#spend-ceiling).
- `finish_estimated` carries no request identity either: the runtime must give back the estimate
  its own request was admitted with. The kernel refuses one larger than what is held, and refuses
  to finish the last request in flight while any estimate would be left held; it cannot tell two
  requests' estimates apart. `recode-agent`'s `InFlight` permit gives back its own, once.
- The kernel holds only the budget so far. The gate, resume rule, bots task states and retry
  predicate are still in their crates; the audit proposes them as later slices.

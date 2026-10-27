# Infrastructure audit: qualify ImOrb before adding another runtime

2026-10-27 · Baseline: `005ed230e9d24a18285a5dc13c6300e37f929165`

**Keep the Rust/SQLite control plane. Finish qualification first.** None of the
13 inspected projects justifies replacing it today. Nanoeval supplies useful
evaluation patterns; Centaur supplies useful adapter and workflow references.
Neither is a demonstrated reliability or performance improvement over ImOrb.

This audit read pinned source, manifests, license files and representative tests.
It did not execute upstream applications, compare hosted products, or prove an
upstream's security. No upstream implementation was copied and no dependency was
added. KEEP means retain ImOrb; REUSE means borrow a bounded pattern or evaluate
a component; IMPROVE means extend the existing owner; REJECT means do not adopt
that proposed use, not that the project is bad.

## Existing owners and limits

| Capability | Source of truth | Decision and qualification boundary |
|---|---|---|
| Durable state and journals | `src/host.rs`, `src/orb.rs`, `src/coder.rs`, `migrations/host/` | KEEP. Append-only migrations; no new database or coordinator |
| Persistent goals and lineage | `src/goals.rs`, migration `0015_goals.sql` | KEEP. Immutable operator-supplied DAG, at most eight distinct orbs, one active step; not autonomous planning or concurrent children |
| Checked dependency messages | `goals::admit`, `verified_result`, `advance` | KEEP. Host checks receipt/diff/proof hashes before `VerifiedResult`; same transaction binds child and step |
| Leases, fencing, recovery | `src/supervisor.rs`, `src/spool.rs`, `src/tasks.rs`, `src/coder.rs` | KEEP. Recover original work; an uncertain paid request needs explicit retry authorization |
| Isolation and egress | `src/isolation.rs`, `src/egress.rs`, `tests/platform.rs::isolation_gate_real_requests_and_lifecycle` | KEEP. Kernel rules plus scoped CONNECT access; checked IPs pinned at dial; no claim of VM isolation |
| Remote workers | `src/runners.rs`, `runner/src/proto.rs` | KEEP. Signed identities, leases, fenced results and content-addressed blobs; no new scheduler. Second physical host and real Mac remain unqualified |
| First-party contractor | `src/coder.rs`, `agent/loop.ts` | KEEP. Budgets, tool journal and permissions remain host-owned |
| Independent verification | `src/proof.rs`, `src/inspection.rs`, contractor verification | KEEP. Fresh verification, protected files, negative controls and retained proof, not model confidence |
| CLI, workbench, read-only inspector | `src/main.rs`, `src/workbench.rs`, `src/inspection.rs` | IMPROVE later through this boundary, not direct mutable SQLite access from clients |
| Spend, approvals, credentials | `coder` model reservations/approvals; host credential store | KEEP. Known cost plus unknown upper reservations; no financial retry delegated to an external engine |
| External engines | `src/engine.rs`, `docs/engines.md` | KEEP DISABLED. Existing adapter/tool flags do not prove OS containment |

## Pinned upstream adoption matrix

Links identify the exact inspected revision. License statements below come from
source files/manifests, not GitHub's sometimes incomplete license classifier.

| Project / revision | Source and test evidence | Decision, gain and added cost |
|---|---|---|
| [Centaur · d31a09d](https://github.com/paradigmxyz/centaur/tree/d31a09dda508aae363aac928ced6973d939a7d53) | `crates/absurd-sdk/src/lib.rs`: Postgres-backed workflow claims, checkpoints, retry strategies. `crates/harness-server/src/traits.rs`; process lifecycle and normalized events. `harness-server-conformance/tests/codex_protocol.rs`; session SQL migrations. Root license Apache-2.0 OR MIT; workspace declares MIT | **REUSE patterns, REJECT replacement.** Adapter conformance is useful for phase 5. Adding Absurd/Postgres, its worker and automatic retries would duplicate SQLite scheduling and conflict with uncertain paid effects. Extend `goals` only after physical-worker/recovery tests |
| [Nanocode · a494d80](https://github.com/gakonst/nanocode/tree/a494d805f50b2145d4c5332d757d4ed69d9c3070) | `crates/core/agent/src/lib.rs`, `crates/runtime/agent/src/{lib,runtime,session_log}.rs`: agent/runtime, stored turns and retries. Workspace splits core, runtime, tools and backends. Apache-2.0/MIT files; Rust 1.97 | **REUSE candidate engine later.** An embedded engine could add model/tool support, but its durability layer must not become a second authority. No engine enabled, no adapter performance claim |
| [Nanocodex RLM · 36be57b](https://github.com/gakonst/nanocodex-rlm/tree/36be57b5eeacbb57ef5c8b226043abf50f3df3a9) | `src/config.rs`: stock/recursive strategies, bounded chunks and auth choices. `tests/stock_runner.rs`: deterministic turns, recursive worker cancellation, provenance. Sibling `../nanocodex` dependency; no root license found | **REJECT runtime/code adoption now.** Long-context evaluation ideas are relevant; recursive spawn, consumer-auth paths and unresolved licensing are not acceptable additions. No credentials read and no code copied |
| [Iron Proxy · 60ed356](https://github.com/paradigmxyz/iron-proxy/tree/60ed3566e5b39b1ef74d4854c62eb2d9fc4b8f42) | Go `internal/proxy/proxy.go`: MITM/SNI modes, readiness and optional response replay. `internal/dnsguard/{dnsguard,dnsguard_test}.go`; auth/management integration tests. Apache-2.0 | **REUSE test ideas; KEEP current proxy.** Credential transforms/MCP-aware policy could add capability. A Go daemon, CA lifecycle and second policy store add cost. Defaults deliberately allow RFC1918 and the zero guard is a no-op: not ImOrb-equivalent containment. Never inherit optional financial/request replay blindly |
| [libkrun · 07fd40d](https://github.com/gakonst/libkrun/tree/07fd40dcf6da8e14dd47e16a535531f0383fe52c) | `include/libkrun.h`: context, root disk, network, exec, vsock, VM entry/freeze APIs. VMM and virtio device crates; Linux KVM/macOS HVF paths. Apache-2.0; fork of libkrun/libkrun | **REUSE candidate backend, deferred.** Potential stronger guest boundary/portability, not a measured win. Adds VMM/guest-kernel/FFI/device maintenance. No `/dev/kvm` here; no VM, Apple Silicon or isolation benchmark was run |
| [Nanoeval · 10aed6b](https://github.com/gakonst/nanoeval/tree/10aed6b4f67a76c23295c7d418742560def25416) | `nanoeval/src/{task,result,event,evaluator}.rs`: immutable task/attempt metadata, typed failures, verifier timeout, bounded admission and lag errors. `nanoeval-harbor/src/checksum.rs` hash fixtures; `nanovm/src/{config,krun}.rs` VM config/FFI tests. MIT OR Apache-2.0 manifest; sibling Nanocodex paths and native libkrun dependency | **REUSE evaluation pattern now; defer library.** Fresh attempts, retained failures and fingerprints improve qualification. A direct dependency would bring engine/VM assumptions and another verifier. This slice calls ImOrb's existing proof authority instead |
| [incur-rs · 60cd8aa](https://github.com/gakonst/incur-rs/tree/60cd8aae638e4bf54fecedd2353cc29c063fe7c2) | `incur/src/{mcp,error}.rs`: tool envelopes, opt-in command exposure and structured field/retry errors; `incur/tests/e2e.rs` protocol-edge tests. Clap plus optional schema/HTTP/skill/format dependencies; Apache-2.0 | **REUSE candidate for an independent inspector improvement.** Structured read-only tools could improve agent access. Do not migrate the entire CLI or enable default transports/formats without a need; compare a minimal inspector adapter first |
| [clap-mcp · cfe6b53](https://github.com/gakonst/clap-mcp/tree/cfe6b5358edc28d588f10dec1ac512fe8beec8ff) | `clap-mcp/src/lib.rs`: enumerate subcommands, construct schemas and dispatch handlers; derive crate and calculator/client examples. RMCP, Tokio, Axum/SSE; MIT | **REJECT automatic whole-CLI exposure; evaluate narrow reuse.** Less CLI boilerplate, but schema inference defaults many values to strings and enumerating existing commands is not permission enforcement. No destructive command may become a tool just because Clap knows it |
| [Cloudflare durable · a684bc6](https://github.com/gakonst/nanocode-cloudflare-durable/tree/a684bc69836b0bb8514d3831fb2a447064784e3c) | `worker/index.ts`: Cloudflare DurableObject routing; `python/index.ts`: `nanocode-ts/cloudflare/python` export. Wrangler/package manifests; `scripts/measure-{faults,migration,limits}.mjs`. No root license found | **REJECT control-plane migration.** Fault drill methodology is useful; Cloudflare/Pyodide and a platform-specific durable store do not simplify sovereign SQLite execution. License unresolved; no source reuse |
| [nanocode-machines · ba5264c](https://github.com/gakonst/nanocode-machines/tree/ba5264c52f9d34ed2f45c1919f2543732dcd4a62) | `Cargo.toml` describes “CLI paid over Machine Payments Protocol sessions”; `src/bin/` imports MPP wallets, challenges, prepaid sessions and retry policy. Pinned Nanocode/MPP git dependencies; MIT OR Apache-2.0 | **REJECT as a remote-worker dependency.** This is payments integration, not machine scheduling. No missing runner capability is unlocked; adding wallet authority and payment retries would increase financial risk |
| [Solar · ba03c1c](https://github.com/paradigmxyz/solar/tree/ba03c1ca56fa9048174d9765561b62552df759f9) | `crates/solar/src/lib.rs` exports AST/parse/sema/config, optional codegen; `examples/`, `tests/ui`, `tests/foundry`, tester crate. Rust 1.98; MIT/Apache license files | **REUSE only for a requested Solidity project.** A compiler check can be a declared project command. Do not compile a language frontend into the generic orchestrator. Compiler performance was not measured |
| [EVMbench · fe75a2d](https://github.com/paradigmxyz/evmbench/tree/fe75a2d68df89a30f12218e419fc33dc7b5a92e5) | Backend job model, `instancer/core/job_status.py`, Docker/Kubernetes backends; `tests/test_shared_keys.py` refuses legacy shared-key shortcuts. FastAPI/Postgres/RabbitMQ/Next stack; Apache-2.0 | **REUSE future domain tasks, REJECT service stack.** Relevant Solidity acceptance workloads, but no present task requires a second queue/database/UI. Preserve dataset-specific licenses before importing cases; no scores claimed |
| [solidity-lean · fc3fad4](https://github.com/paradigmxyz/solidity-lean/tree/fc3fad40fe88c87ea2d36fd59e4e9296962d1822) | `SolidCore.lean`, `SolidCore/Solidity/`, witness corpus; `tests/README.md` and Forge/solc/Lean differential replay scripts. Lean toolchain and pinned Solidity tools; MIT/Apache files | **REUSE as an optional project check later.** Formal semantics can strengthen a specific Solidity contract, not prove arbitrary agent behavior. Adds specialized toolchains and explicit semantic assumptions; no general-purpose verification replacement |

Local Rust is 1.99.1, so the cited 1.97/1.98 requirements are not the current
blocker. Upstream source availability is not an installability or security proof.
In particular, Nanoeval's `nanovm/src/config.rs` test explicitly defaults to
`Network::Internet`; ImOrb must supply its own deny-by-default policy. Nanoeval
also names `containers/libkrun` in its manifest, not this audit's gakonst fork:
compatibility must be tested, not inferred from the name. libkrun's
`tests/test_cases/src/test_virtiofs_root_ro.rs` calls itself a non-exhaustive smoke
test and notes that raw virtiofs requests would be a stronger security test.

## Dependency-ordered implementation plan

| Order | Work and owner | Gate before moving on | Risk / added complexity |
|---|---|---|---|
| **0 — current** | Qualify install, upgrade, crash recovery and a bounded real-model goal | Same source: fresh install, predecessor schema 13→15 upgrade, full suite, successful GitHub CI, approved live researcher→builder acceptance | CI currently cannot start. Live budget is proposed, not granted. No release tag or runtime expansion |
| **1 — first after release qualification** | Real Mac→Linux persistent goal through the existing CLI and Linux supervisor; qualify existing runners separately if native Mac work is needed | Private connection, disconnection/reconnect, original goal/run identity, fencing/recovery, spending reconciliation and independent proof; retain the evidence listed below | Mac hardware and access are prerequisites, not new infrastructure. Do not enable goal runner delegation just to demonstrate remote control |
| **2** | Reproducible eval records using existing proof/contracts, informed by Nanoeval | Immutable task hashes, fresh workspace per attempt, retained failures, typed events, model/engine/source/environment fingerprints; repeated latency/cost/verified-success comparisons | One manifest/export format, no competing reward authority. Proposed comparison: five repetitions per task, never discard failures |
| **3** | Compare Iron Proxy on an isolated test network | Existing positive controls and default-deny/host/metadata/cross-orb/DNS-rebinding probes pass; dummy credential injection/revocation, SSE/WebSocket and restart audit integrity; report p50/p95 latency and resource use | Keep nftables. Adopt only for a missing capability or measured reduction in maintenance; proxy defaults are not equivalent |
| **4** | Optional libkrun backend prototype via Nanoeval VM reference | KVM and Apple Silicon hardware; fresh immutable roots/COW disks, cancellation, host-held credentials, filesystem/network/cross-worker denial, cleanup and host-loss behavior; compare startup/RSS/throughput with Docker | VMM privilege, virtiofs and forwarded sockets require an explicit threat model. No hardware proof available here |
| **Independent, small** | Read-only MCP over `Inspector`; compare incur-rs with a narrow Clap/RMCP adapter | List/status/events/evidence work with stable schemas/errors/cursors; unknown tools, shell, approval and mutating SQL denied; CLI unchanged | Not a prerequisite or substitute for phase 1. Choose the smallest solution after a real comparison, not from feature lists |
| **5** | Engine-neutral adapter; evaluate Nanocode without replacing first-party loop | Host mediates model/tool calls, permissions, cancellation, events, checkpoints, spending and proof. Host/cross-orb/key probes denied; loss/crash retains unknown spending and effects | A library's checkpoint is not host authorization. External engines stay disabled until this suite passes |

Concurrency and scheduling remain deferred, not part of the preview or the first
Mac milestone. Later additions must retain occurrence identities and fixed
authority; no recursive spawn, new scheduler or unbounded polling agent.

### Mac milestone: what must actually run

There are two different journeys. Do not claim one from evidence of the other.

1. **Mac controls a Linux-owned goal.** Use a private connection from a real Mac
   to the existing Linux CLI. Start one approved plan, then sever that connection
   while the Linux supervisor continues. Reconnect and inspect the same goal and
   children. Losing a terminal must not recreate a plan, grant another budget or
   repeat a request. Test Linux supervisor interruption separately; retaining a
   client connection is not crash recovery. This journey does not need runner
   delegation or a change to the goal schema.
2. **A goal delegates native work to the Mac, if required.** Existing ordinary
   runs have runner delegation, but `goals::advance` currently sets
   `max_runner_jobs: 0` and `verify_runner: None`. The ignored
   `tests/runners.rs::remote_runner_acceptance` exercises an ordinary run with a
   scripted model, not a managed goal. First qualify that existing protocol on
   hardware. Only then extend the existing immutable goal contract with bounded
   runner authority if the workload needs it. Do not remove the restriction or
   add a second scheduler merely to demonstrate cross-device control.

For either journey, capture the complete source commit and binary hashes, OS and
toolchain versions, private transport, approved plan and spending limits. Keep
timestamped host/client logs, goal and child IDs, journals, state transitions,
receipts and content-addressed proof. Keep failed attempts too. A registered Amp
runner is access to hardware, not evidence of ImOrb enrollment or execution.

The native-runner journey additionally disconnects during offer, acceptance,
execution and result delivery, including a partition longer than the lease.
An accepted job becomes Stalled rather than being leased to a second worker.
Reconnect must settle the original job; runner restart may retry only after
reconciling interruption, with a new fence. Submit an old-fence result and
artifact as negative controls and require rejection without changing the valid
result. Repeated delivery must not create another completion or execution.

Spending evidence must reconcile each original model call and its reservation
against recorded usage. Known cost and unresolved upper bounds stay visible;
lost responses are not zero-cost successes or permission to retry. The same
goal allocations and deadline apply after reconnect and restart. Provider usage
that cannot be independently reconciled remains explicitly unknown, not a
claimed vendor bill.

Finally, run declared checks independently on the exact returned tree and test
a deliberately broken result to show the check rejects it. Verify receipt,
source, diff and artifact hashes, lineage and unchanged protected files. A model
saying it succeeded, a Linux subprocess fixture or a Mac runner appearing online
does not satisfy this gate. No real Mac or live-provider result is claimed yet.

## Working improvement in this slice

Before: the preview had a written live-goal protocol and a scripted goal test,
but no standalone driver for the release gate. After: `scripts/acceptance/goal-gate.py`
drives the real CLI, two existing fresh orbs, observed admission and handoff
interruptions, and existing proof checks. It records fingerprints, journals,
receipts, proof and accounting. No new runtime or verification authority exists.

The driver refuses missing live approval, dirty source, missing exact-head green
CI, a mismatched built binary, uncertain/replacement calls and reuse of a home
with any admitted work. Scripted mode requires numeric loopback and no provider
credential. Live mode is pinned to Haiku 4.5, $0.10 research + $0.40 build,
900 seconds, and the existing goal limits: 20 turns, 80 tools, 50,000 tokens and
three verifications per child. It does **not** claim the older single-run gate's
15-turn/30-tool limits.

`tests/agent.rs::goal_acceptance_driver_checks_recovery_and_refuses_budget_reuse`
exercises this actual driver, not a mock of its subprocess calls. Before the new
driver, no such standalone gate was runnable. Existing runtime behavior is unchanged.
See [the executable protocol](../developer-preview.md#running-the-goal-gate).

## Evidence and unresolved release gates

- Baseline install/upgrade and full suite: previously retained on the exact
  published baseline, **90 Rust + 15 TypeScript passed; seven explicit ignores**.
  This is baseline evidence, not qualification of new uncommitted changes.
- Baseline [GitHub CI run 40429173111](https://github.com/New1Direction/ImOrb/actions/runs/40429173111)
  has zero test steps. The check annotation says failed account payments **or** a
  spending-limit restriction. Billing API access is denied. No settings changed,
  no paid workflow dispatched and no CI result represented as passing.
- New driver targeted Docker journey initially passed in 33.70 seconds; its
  acceptance section took 21.969 seconds, 12 scripted requests, simulated ledger
  $0.060410. Those numbers describe one fixture run, not vendor cost, latency or
  a comparative benchmark. The final validation report records the full rerun.
- Real-model acceptance remains **not run**. It requires explicit approval and
  green exact-head CI. Local success cannot waive either condition.
- None of the 13 audited runtime applications was executed or benchmarked.
  Hardware, distributed host-loss and external-engine containment remain open.
  The separate testing-tool trial below does not qualify those applications.
  No new release or push is authorized by the audit directive.

Keep failed attempts beside successful evidence. Source changes require a new
candidate and exact-head qualification; prior green runs do not transfer.

### Final local validation

The final full run passed **91 Rust tests and 15 TypeScript tests, with seven
explicit ignores**. The baseline had 90 Rust tests; the extra test exercises the
new standalone driver. Existing runtime code, dependencies and migrations are
unchanged. Installation/upgrade results above remain baseline results, not a
fresh-install claim for an unpublished candidate.

Commands, from the current checkout:

```bash
CARGO_TARGET_DIR="$PWD/target" cargo build --locked --tests
cargo test --test agent goal_acceptance_driver -- --nocapture
ORBD_ISOLATION_DISPOSABLE=1 scripts/check.sh --full
git diff --check
```

The Docker tests ran as UID 1000 with Docker GID 994 and ambient bind capability
for the fixture's port 443, as required by the existing CI setup. The full run
used a new `TMPDIR` and `ORBD_KEEP_E2E=1`. Its controller added only
`ip rule add pref 4999 to 169.254.170.2/32 lookup main` and removed it in an EXIT
trap. No cloud metadata was probed or production policy weakened. Post-run
inspection found no containers, no processes carrying that test root's
`ORBD_HOME`, and no remaining preference-4999 route.

The final driver attempt took **19.896 seconds**, with two research and ten
builder fixture requests, all attempt 1. It completed both children with one
checked dependency message, valid proofs/digests and an unchanged research call
journal across recovery. Its simulated ledger was **$0.060411**, not an API bill.
The host's clamp check exited **1 on the unchanged base and 0 with the patch**.
An earlier mechanics run also passed in 21.969 seconds; two fixture timings are
not a performance comparison or a production success-rate estimate.

Four additional CLI probes refused missing live approval, a custom live endpoint,
a public scripted endpoint, and a provider credential in scripted mode, all
before accessing a home or dispatching work. The Docker test separately refused
reuse of the admitted home without any additional provider request. Real-model
approval/CI/credential paths remain explicitly unexecuted.

The driver slice changed six files: `scripts/acceptance/goal-gate.py`, `tests/agent.rs`,
`docs/developer-preview.md`, `docs/failure-matrix.md`, `docs/README.md`, and this
audit. The delivery bundle retains the full suite/targeted logs, probe results,
upstream revision manifest, proof/journal archive and a patch including new files.
No commit, push, release, billing change or paid provider call was made for this
slice. Phase 0 still blocks runtime integrations in phases 1–5.

## Testing tools, not a runtime replacement

Assessment on 2026-10-27. Neither tool was added to ImOrb's dependency graph,
runtime, scheduler or release checks. Existing full-suite results above predate
these documentation changes; they are not results from either tool.

### MadSim: defer integration

Inspected [madsim-rs/madsim at 519950e](https://github.com/madsim-rs/madsim/tree/519950efb4711464f300ed7edf2967ed62d5f502),
Apache-2.0, package version 0.2.34. The source provides seeded runtimes,
determinism checks and seed replay (`madsim/src/sim/runtime/{mod,builder}.rs`),
node kill/restart, and directional link/node disruption
(`madsim/src/sim/net/mod.rs`). These are useful testing mechanisms.

It is not a fault injector for arbitrary existing processes. Its README requires
simulated I/O and replacing applicable Tokio/network dependencies; the `madsim`
configuration selects its simulated implementation. ImOrb currently uses blocking
`std::net`/`std::thread`, real subprocesses, SQLite and system time. Adding the
crate would not make those operations deterministic or prove disk recovery,
Docker isolation, provider accounting or actual Mac behavior.

**Decision:** no production-runtime rewrite and no miniature replacement
scheduler to make a simulation pass. Reconsider a test-only pilot only if an
existing transition can run unchanged through a narrow I/O/time boundary and a
replayed seed catches a planted ordering/fencing error. Measure the code and
maintenance added before adopting it. This assessment is source inspection;
MadSim was not built or executed and no ImOrb simulation result is claimed.

### cargo-crap: useful advisory; coverage still missing

Built [minikin/cargo-crap at 4b57930](https://github.com/minikin/cargo-crap/tree/4b57930e302443ef454057fd2fcdb36667e1f516),
MIT, version 0.9.0, with Rust 1.99.1 and default features. No model triage was
enabled and no source was sent to a model. The source archive has no Cargo.lock,
so the initial `--locked` build correctly refused to proceed. Generated a lock
in the disposable tool checkout, then built with `--locked`; retain that lock
with the report to identify the exact resolved dependencies.

Ran the actual binary on the ImOrb workspace:

```bash
"$TOOL_BINARY" --path . --workspace --no-cache --format json > complexity.json
```

It exited 0 and reported **640 functions**: 578 in `orbd`, 62 in `orbd-runner`.
Repeating the command produced identical JSON. All 640 have `coverage: null`.
Complexity examples: `coder::model_call` 74,
`coder::reconcile_once` 52, `goals::advance` 32 and `runners::maintain` 20.
These are the tool's cyclomatic counts, not measured failure probabilities or
proof that these functions lack tests. Its no-LCOV scores pessimistically assume
zero coverage; do not publish them as measured CRAP scores or a quality verdict.

**Decision:** keep it advisory. A later coverage-backed trial must collect real
LCOV from declared test commands on the exact source, identify excluded/ignored
Docker, provider and hardware paths, and reconcile report/source paths. Compare
against a same-scope baseline before considering a regression gate. Do not adopt
a global threshold or split working code solely to lower the number. Line
coverage also cannot replace mutation controls, fencing tests or independent
verification of the actual result.

The assessment bundle retains tool revisions, source-archive and resolved-lock
hashes, build log, raw complexity JSON and the CI blocker annotation. This turn
changed only this audit, `docs/autonomous-work.md` and `docs/roadmap.md`; runtime,
dependencies, migrations and the previously tested driver were left unchanged.
Nothing was committed, pushed or released. Live-provider and real Mac acceptance
remain unrun; neither tool assessment closes those release gates.

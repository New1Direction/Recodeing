# Independence from Amp

> **Current reader note (2026-10-26):** this page retains dated recovery and campaign
> evidence. Default-deny managed-orb isolation is now implemented and locally tested;
> the external Claude Code engine is disabled. Historical statements below saying
> isolation is not fixed describe their observation date, not current runtime behavior.
> See [security limitations](security-limitations.md) and [contractor integration](contractor-evals.md#github-integration).
> For new operators, use [getting started](getting-started.md) and [coding workflow](coding-workflow.md).
> Paid campaign dispatches/retries remain suspended without separate authorization.

ImOrb is independent when it can be recovered, built, tested and run without Amp. This file
records what still depends on Amp, and how to recover without it.

## Dependency inventory

| Dependency | Kind | Status |
|---|---|---|
| Git remotes | Hosting | **Independent source available:** private `New1Direction/ImOrb` on GitHub contains the acceptance baseline. The Amp-hosted `origin` stays unchanged; no remote was silently repointed |
| Development compute | Environment | Full source CI and real-model fixture/self-development passed on GitHub-hosted runners. Amp remains available for platform maintenance, but cannot execute or repair tasks counted toward cutover |
| `.agents/resume` used `amp orb service` to start Docker | **Hidden build/test dependency** | **Fixed.** It now uses an already-running daemon, systemd, `amp` only if present, or a plain background `dockerd` |
| `.agents/setup` | Environment | No Amp dependency. It uses rustup and Docker's Debian repository |
| Engineering conversation history (Amp threads) | Knowledge | The reasoning behind each spike lives in Amp threads, linked by `Amp-Thread-ID` commit trailers. Reviewed outcomes are in Git (`docs/`, `AGENTS.md`); the conversations themselves are not exported. Treat the trailers as optional references |
| `refs/amp/thread-base` | Local ref | Amp bookkeeping. It points at an ancestor of `main`, is included in the bundle, and is not needed |
| Links to ampcode.com docs | Documentation | References only |
| Runtime (`orbd`, agentd, portal, egress, engines) | Code | No Amp dependency. Model access is OpenRouter or Anthropic API keys held by the host. Nothing calls Amp services |
| `.gitignore` entries `/.amp/in/`, `/.amp/portals/` | Scratch paths | Harmless outside Amp |

## Recovery without Amp

From the existing private GitHub repository (with your own GitHub access):

```bash
git clone git@github.com:New1Direction/ImOrb.git && cd ImOrb
```

From the bundle backup (`imorb-<sha>.bundle`, with its sha256 recorded next to it):

```bash
sha256sum -c imorb-<sha>.bundle.sha256
git bundle verify imorb-<sha>.bundle
git clone imorb-<sha>.bundle ImOrb && cd ImOrb && git remote remove origin
```

Then, on Linux with Docker, Rust (edition 2024 toolchain) and Bun:

```bash
.agents/resume            # makes sure dockerd is running
scripts/check.sh --full   # build, all Rust tests, both Bun suites
```

## Verification log

| Date | Check | Result |
|---|---|---|
| 2026-10-14 | `git bundle --all` of `e194ab0` (14 commits, all refs) verified. A fresh clone from the bundle was built and tested under `env -i` with 9 variables (HOME, CARGO_HOME, RUSTUP_HOME, PATH, USER, LANG, ORBD_CLAUDE_BIN), so no Amp, GitHub or model credentials. A fresh `CARGO_HOME` meant all crates came from crates.io | **69 passed, 0 failed, 5 ignored**; both Bun suites passed; no test skipped (the engine tests used the real `claude` binary). This still ran on Amp-provided compute |
| 2026-10-14 | GitHub mirror `github.com/New1Direction/ImOrb` (private) created by the owner. All refs pushed (`main` at `b2ad946`, no tags exist). A fresh clone from GitHub matches local: 16 commits, same root commit `a6a990c`, same tree `c20ea4f9…`, and `git fsck` is clean | **Pass** |
| 2026-10-14 | GitHub Actions `ci` run [38608342590](https://github.com/New1Direction/ImOrb/actions/runs/38608342590) on `b2ad946`, `ubuntu-24.04` runner | **Failed, no test results.** Checkout, Rust, Bun, Node, the official Claude Code client (npm) and Docker all set up, and `cargo build --locked --tests` succeeded in 68 s, so the **build is proven outside Amp**. `cargo test` started at 17:39:49 and never completed. At 18:25:23 GitHub ended the job with "The hosted runner lost communication with the server" (killed runner process, CPU/memory starvation, or blocked network). GitHub kept no job log (404), so no per-test result exists. The suite takes about 12 min locally, so the runner was in trouble long before it died. Cause not yet identified. `ci.yml` now runs one step per test binary with its own timeout, and prints memory/disk/Docker usage between steps. The next run will name the failing binary even if the runner dies again |
| 2026-10-14 | Source CI [38644115725](https://github.com/New1Direction/ImOrb/actions/runs/38644115725), baseline [2c326e4](https://github.com/New1Direction/ImOrb/commit/2c326e45dd9c7af5b05bcfce8b2622e8f748d551) | **75 Rust + 7 Bun passed; 5 ignored.** End sample: 6918 MiB available, 29 GiB free disk, no swap used. These samples do not diagnose the earlier lost runner |
| 2026-10-14 | Free Anthropic preflight [38640846744](https://github.com/New1Direction/ImOrb/actions/runs/38640846744) | Pinned `claude-haiku-4-5-20251001` and tool schema accepted; no generation |
| 2026-10-14 | Fixture [38640926651](https://github.com/New1Direction/ImOrb/actions/runs/38640926651) | **Completed:** 5 Bun tests, fresh-sandbox verification, expected base failure. 5 model calls, 6 tools, $0.024013 |
| 2026-10-14 | Self setup [38641478805](https://github.com/New1Direction/ImOrb/actions/runs/38641478805) | Four-CPU container rejected on two-CPU runner before inference; changed the gate to `medium` |
| 2026-10-14 | First paid self attempt [38643147688](https://github.com/New1Direction/ImOrb/actions/runs/38643147688) | **Failed:** 15-turn cap after diagnosing missing non-login Rust PATH; $0.187825. No independent completion receipt. Preserved, not hidden by retry |
| 2026-10-14 | Self retry [38645205767](https://github.com/New1Direction/ImOrb/actions/runs/38645205767) | **Completed:** 35 ImOrb + 5 runner unit tests, real CLI SSH checks, fresh-sandbox negative control, unknown-project refusal. 10 calls, 10 tools; $0.141432 |

The gate is complete for those bounded tasks, not general autonomy. The self patch is
evidence-only, not merged. Amp fixed the preparation harness and dispatched GitHub jobs;
ImOrb executed, recovered and verified each task. Historical self spend is **$0.329257**
including the failed attempt, under its $0.50 ceiling. The temporary retry limit was $0.31.
Future normal runs use a fresh explicit $0.50 ceiling; history is not rewritten. All costs
are calculated from raw reported tokens at $1/M input and $5/M output, not billing receipts.

### Preserved evidence and offline audit

`docs/evidence/real-model-acceptance-2026-10-14.tar.gz` preserves source CI logs/resource
samples, free preflight, failures, traces, raw model usage, proposed diffs and proof bundles.
SHA-256: `d5b95d1236314d548d93568d4f4eeebc048341be9a616b99b275cbbaa3b6885b`.
Keep this archive with the repository rather than relying on expiring Actions artifacts.

After extracting into a temporary directory, run:

```bash
python3 scripts/acceptance/audit-evidence.py <extracted-job>/artifacts/acceptance-evidence-<mode>/run
```

The offline audit rehashes the receipt against `run_completed`, the manifest against the
receipt's pinned hash, and all ten files in each successful proof bundle. Raw response
token counts and recorded costs agree. Fixture events 6→7→8 and self-retry events 9→10→11
show dispatch→new supervisor→result for the same orb task, with one recorded dispatch/result
per call. This establishes journal continuity, not an independently exported worker ledger.
The inspected negative-control logs fail for the intended reasons: incorrect clamp output
and an unrecognized registered SSH URL, not a build or environment failure. Changed-code
checks pass and unknown repositories remain refused. Provider dollar billing is unverified.

## Trusted coding workflow

Use a dedicated disposable Linux host with Docker, Rust, Python and Bun, without production
credentials or sensitive services listening on host interfaces. Until isolation is fixed,
do not use a shared production machine, untrusted repository, or the external Claude Code
engine. Install the API key in the host credential store via stdin, never chat or command
arguments. With the Anthropic provider and prices configured as in `scripts/acceptance-gate.sh`:

```bash
orbd host project add --file projects/imorb.toml
orbd host create work --project imorb --size medium
# Run `orbd host agentd` under the host's service manager, not under Amp.
orbd host agent start work --project imorb --engine orbd \
  --model claude-haiku-4-5-20251001 --goal '<bounded task>' --proof '<contract.json>' \
  --max-usd 0.50 --max-turns 15 --max-tool-calls 30 --deadline-secs 900
orbd host agent watch <run> --follow
orbd host agent steer <run> 'Keep the public API unchanged'
orbd host agent pause <run>     # resume/cancel are explicit operator decisions
orbd host agent resume <run>
orbd host agent diff <run>
orbd host agent proof <run> --json
orbd host agent receipt <run>
orbd host agent review <run> accept --reason 'Reviewed diff, receipt and behavior checks'
# Or: orbd host agent review <run> reject --reason 'Explain what is missing'
```

Steering is queued durably until all outstanding model/tool work is journaled. It does not
interrupt a tool, approve effects, unpause a run, or raise its budget. Completed/failed
sessions use `continue` with the existing spend/turn limits. Review records the human's
decision bound to receipt/diff hashes; acceptance rechecks proof and does not merge, apply,
push or deploy anything. `agent approve/deny` remains a different command for pending effects.

## Ten-task cutover campaign

The cohort and blockers are in [roadmap.md](roadmap.md#cutover-sprint-reliable-trusted-use-before-more-features).
The `mode=campaign` workflow runs one selected task per isolated GitHub job, from the
trusted source commit. Six synthetic fixtures and four actual ImOrb defects are separate
categories. Each has protected behavior checks and a negative control. No prior accepted
patch is silently applied, and no agent can push/deploy. The harness owns crash injection
and restart. Amp may observe/download evidence, never execute or repair a counted task.

The owner authorized a $5-maximum cohort, contingent on full independent CI. That CI passed
on [2aa2241](https://github.com/New1Direction/ImOrb/commit/2aa2241398f607703e9aa9312633db78f0d88ce4),
[run 38652122051](https://github.com/New1Direction/ImOrb/actions/runs/38652122051): 76 Rust
and 7 Bun tests passed, with 5 existing explicit ignores. **The campaign is now suspended**
after fixture #1 exposed an automatic paid retry. Do not repeat it or dispatch task #7.
The next publication requires review; green independent CI must then precede a new
authorization for exactly one bounded paid acceptance. No remaining cohort dispatch is
authorized by that single acceptance.

Paid job reruns are refused. Record each dispatch against the cohort; never redispatch an
attempt or exceed $5 including failures. `ledger.json` records status, failure
reason, model usage/reservations, model/tool retries, elapsed time since task preparation,
tool failures and operator interventions. Download all ten artifacts, audit the proof and
execution provenance, then record human review before counting benchmark success. Do not
turn missing evidence into a pass or exclude failed attempts from costs/denominators.

### Campaign suspended after fixture #1

Historical attempt [38653411648](https://github.com/New1Direction/ImOrb/actions/runs/38653411648),
run `run-cf1d7e5d4e`, remains **one attempted task**, not a clean success or a replaced attempt.

| Measure | Preserved result |
|---|---|
| Synthetic behavior | Independently verified; changed sum returns 9, unchanged-base control returns −9; receipt and 9 proof files verified |
| Crash-recovery acceptance | **Failed**: a historical tool dispatch was mistaken for current tool execution |
| Protocol | **Violation: automatic paid retry** of lost model turn 1 |
| Human review | Pending; 0 accepted, 0 rejected |
| Completed-response cost | $0.024906 (reported tokens at configured prices, not a billing receipt) |
| Lost-call upper reservation | $0.031755; actual provider charge unknown |
| Conservative campaign total | **$0.056661**, retained against the original $5 ceiling |
| Time | 16.627 seconds agent runtime; 98 seconds GitHub job |
| Genuine ImOrb defects | 0 attempted/verified; task #7 not dispatched |
| Candidate delivery | Not applied, merged, pushed, or repaired by Amp |

The original artifacts and stopped ledger are preserved in
`docs/evidence/cutover-fixture-1-2026-10-14.tar.gz` (hash recorded beside the archive).
They are historical evidence; repair validation does not change this attempt's outcome or
reset its budget. The older pre-campaign acceptance archive remains unchanged.

The repair makes first-party coding runs pause on uncertain model execution, preserves
NULL actual costs and all reservations, and requires a separate identity-bound operator
grant for a replacement. Interrupted tool resolution grants no model spending. Its crash
harness waits for a live worker command at a durable barrier, rejects timeout/stale
evidence, restarts only agentd, and checks one execution/result with unchanged container,
worker attempt and fence. Scripted local validation is not independent GitHub CI and is
not a counted paid campaign attempt. Pilot and the external engine remain outside this
first-party acceptance scope and must not be used for paid cutover work.

Local repair validation also exposed a runner-termination bug in the existing external-engine
crash test: procps-ng 4.0.2 interpreted its negative PID argument as `kill(-1, SIGKILL)`.
The no-op signal probe and zero cgroup OOM-kill count distinguish this from an assumed memory
failure. The test now uses the process-group syscall helper after checking driver ownership.
The previous GitHub runner loss cannot be attributed conclusively without its missing logs.

The migration is blocked on campaign execution/review and on host-network/engine isolation
for broader use. No direct `orbd-demo` command or recovery was performed, but the old test's
broad signal may have affected same-user processes; its state was not assessed or repaired.
Its [separate incident](https://github.com/New1Direction/ImOrb/issues/1) does not authorize
recovery. No new platform feature should displace these blockers.

### One bounded combined recovery acceptance

The owner approved `claude-haiku-4-5-20251001` and a **cumulative $0.50** for one new
recovery acceptance, including lost reservations and one explicitly authorized replacement.
This is not campaign task 1 again, nor permission for tasks 2–10. The historical $0.056661
remains unchanged; record the new recovery result separately and add its conservative
accounting to the original $5 total.

`acceptance.yml` mode `recovery` requires both `authorize_injected_retry=true` and an owner
approval reference. The controller injects loss of **only turn 0, attempt 1**, proves Paused
and ordinary-resume refusal, saves the request/hash/reservation, then invokes `retry-model`
once for that exact run/turn/attempt under the dispatch's owner grant. This preauthorized
test intervention is not an automatic retry policy: any additional uncertain call stops.
The same run then crosses the active-worker barrier, survives another supervisor crash,
and must produce one completed tool result and independent fixture proof. No budget,
deadline, reservation or attempt history is reset. The fixture fixes clamp; it is not a
new genuine ImOrb defect or a human-accepted campaign result.

The earlier repair passed independent CI on
[f94af65](https://github.com/New1Direction/ImOrb/commit/f94af65eea3d446198db8401dcf9b1015b15a228):
77 Rust and 8 Bun tests, 5 explicit ignores. The combined harness must pass its own source
CI before its one paid dispatch. Its real-model result remains unverified until evidence
is downloaded, rehashed and audited; a failed job must not be rerun automatically.

### Combined recovery result and evidence-export repair

The combined harness passed independent [CI](https://github.com/New1Direction/ImOrb/actions/runs/38669103776)
(77 Rust + 8 Bun tests; 5 ignored), but its one authorized
[paid run](https://github.com/New1Direction/ImOrb/actions/runs/38670100067) **failed**.
Run `run-c66e4f879c` exhausted 15 model turns without edits after repeatedly looking
for tests under `/orb` rather than the repository root. Independent coding verification
was not reached; human review remains pending. This is not a clean campaign success.

The audited journal shows one Lost call, one explicit replacement authorization, 15
Completed responses, no further uncertain calls or unapproved replacements, and one
completed barrier command with unchanged worker identity across supervisor epochs 2–3.
Completed-response token-priced cost was **$0.083870**, with **$0.031771** retained as
the lost-call upper reservation: **$0.115641** conservatively accounted. The lost call's
actual charge remains unknown. Fixture #1 remains exactly **$0.056661**, including its
automatic-retry violation; combined conservative accounting is **$0.172302**.

Coding failure exposed an evidence-export bug: the model completion check exited before
the final worker verifier, which was also gated on coding success. The paid artifact
therefore lacks the raw final worker receipt and artifact hashes. Its runner is gone;
these historical files cannot be reconstructed or claimed as verified. The original
evidence bundle's SHA256 is `137c07e8d21cbc9277c834c257319d3ae6ae64583a73d24345733949f6958b19`.

The gate now runs independent recovery checks through `scripts/acceptance/finalize.sh`.
A failed coding/model check cannot skip exporting a completed worker receipt; individual
check logs and `finalization.json` retain the failure. Overall acceptance still requires
Completed coding, both recovery checks and valid independent proof. The deterministic
Docker regression exercises both Completed and turn-limit Failed runs with scripted
providers, checking receipt/artifact hashes and no model calls during finalization.
This repair does not qualify the paid coding task or repair its path-selection behavior.
The one-test paid authorization is consumed. No paid rerun, tasks 2–10 or demo recovery
is authorized by this repair; a new paid attempt requires separate owner approval.

### Workspace grounding before another recovery acceptance

The preserved paid transcript establishes a directory-selection error, not a missing
checkout: messages 5–7 list and read the fixture's tests and buggy source, then message 8
runs `cd /orb && bun test test/clamp.test.ts`. Subsequent commands stay under `/orb`;
message 25 shows only `state/` there and message 27 reports no Git repository. The model
then explores control-plane files instead of editing the source. The initial goal embeds
the barrier's `/orb/state/...` path; neither task context nor tool replies names the actual
root `/workspace/project`. That conflicting path cue is a plausible contributor, not
proof of the model's internal reasoning.

The acceptance controller now installs the same bounded probe as the test-only command
`orbd-acceptance-barrier`, outside the source checkout. Its script and hash remain evidence,
but its infrastructure paths are absent from the coding goal. Worker start, active PID,
identity/fencing, supervisor restart, receipt verification and failure finalization remain
the recovery contract. Task context and model-visible workspace-tool replies name the
repository root and distinguish it from a command's optional `cd`.

Before creating an agent run, the gate checks the physical checkout root, registered source
revision, live Git HEAD and readable expected files against the prepared source (including
content hashes and symlink containment). Failure records `workspace-preflight.json` and
stops without inference or checkout repair. No model-supplied filesystem root is added;
existing relative-path tool restrictions remain. This is grounding, not a new shell sandbox.

The scripted regression replays the wrong-directory command, then consumes explicit root
context to fix clamp and pass independent verification. It also rejects wrong revision,
unreadable/changed files, an escaping symlink and a missing checkout before model calls.
It proves the context/tool contract, not that Haiku will necessarily choose correctly.
The paid record remains **$0.172302** conservatively accounted and failed attempts stay
failed. After review, publication and green independent CI, exactly one new paid recovery
acceptance (at most $0.50 including reservations) needs fresh owner authorization. Tasks
2–10, task #7, automatic paid retries and `orbd-demo` recovery remain out of scope.

### Accepted bounded recovery and task #7 preparation failure

The owner accepted recovery run [38765812255](https://github.com/New1Direction/ImOrb/actions/runs/38765812255)
on source [7da5f6f86b1a0898b4ef2c3e5b26673160eae734](https://github.com/New1Direction/ImOrb/commit/7da5f6f86b1a0898b4ef2c3e5b26673160eae734)
as the bounded first-party recovery gate. This is not acceptance of historical failed
attempts, a production security sign-off, or permission to merge the fixture patch.
The original evidence remains unchanged; the subsequent owner decision is recorded separately.

| Accepted evidence | SHA-256 |
|---|---|
| GitHub evidence ZIP | `6387cb14481a5135ba2d9c90d27a1ad3c33b148ee491677da1bc50c1dc867beb` |
| Audited bundle | `4629282f78162283d164ded075992ed9cef2c39d3f3c9ac66b66800c3fc39488` |
| Audited ledger | `0d9da54482cebc21874e3f47c0a72666bceb673db50dee4d586c3135db3475b7` |
| Worker receipt | `042a95600dab51bad751254d4703e8c999e76534634f249c4e6ed241f1739e04` |
| Proof manifest | `85bbb3b940dd4834b255de5fac618bdf483cf4b3a5c8e7bb9383c64e122c2a9a` |

That run adds $0.038235 completed-response token-priced cost and a $0.031797 lost-call
upper reservation: $0.070032 conservative accounting. Actual lost-call billing remains
unknown. Added to the preserved $0.172302, the historical conservative total is **$0.242334**.
The injected replacement grant was consumed; it authorizes no further model request.

One normal campaign task #7 was subsequently dispatched as
[38784622493](https://github.com/New1Direction/ImOrb/actions/runs/38784622493) on the same
CI-green source. The unchanged-source protected behavior check reproduced the empty-command
defect before dispatch. Provisioning then failed with `Remote branch main not found in
upstream origin`: Actions checked out the exact SHA detached, and its bare copy had no local
`main` for the registered project to clone. The 85-second job stopped before agent creation
or inference; added model cost and reservations are **$0**. No candidate, worker recovery,
proof or campaign success exists. Its evidence ZIP SHA-256 is
`86fa2bdb8795bca2bd4c7d3f82578a426b2c7300dfc7efe4ddb0ecbc7d1b4e21`.

The preparation repair reads the registered branch from the pinned project's spec, requires
the source HEAD to equal the explicit full SHA, and materializes that branch and symbolic
HEAD only in the disposable bare copy. It never follows a remote/default branch tip or changes
the source checkout's refs. `source-preparation.json` records the pin and registered branch;
the existing checkout/file-hash preflight still runs before inference. Regression coverage
reproduces the exact missing-main error, covers a non-main registered branch and a newer
unapproved branch tip, and refuses mismatched or symbolic pins. The Docker grounding test
also provisions from this repaired source and verifies its result in a fresh sandbox.

The owner subsequently raised the total Anthropic campaign-credit ceiling from $5 to
**$40.00**, inclusive of all preserved conservative accounting. With **$0.242334** already
accounted, at most **$39.757666** remains. This repair uses no paid inference and does not
reset history, raise the $0.50 per-task limit, renew a retry grant, or authorize another
dispatch. Task #7 remains stopped pending separate repair review and dispatch authorization;
publication, merges, production actions, secret changes and `orbd-demo` remain unauthorized.

### Task #7 accepted; exact candidate integrated locally

After independent CI passed for the harness repair, the owner authorized one redispatch,
[38791827787](https://github.com/New1Direction/ImOrb/actions/runs/38791827787), pinned to
[1e1af68d3770ec0cbdc1e9c71a9a37328f84aea7](https://github.com/New1Direction/ImOrb/commit/1e1af68d3770ec0cbdc1e9c71a9a37328f84aea7).
The first-party ImOrb engine produced the `src/projects.rs` fix and regression test without
Amp executing or repairing its candidate. Approved test commands now reject empty or
whitespace-only strings; nonblank commands, including surrounding whitespace, stay unchanged.

The protected behavior check failed on the unchanged base for the intended empty-command
defect and passed the candidate. Approved tests passed inside the coding environment and in
a fresh verification sandbox: 36 ImOrb Rust tests, 5 runner Rust tests and both Bun suites
(3 + 5 tests). The live barrier command survived supervisor termination with the same
container, worker, task, attempt and fence, one execution and one completed result.
There were 11 completed model calls, no lost requests, retries or replacement grants, and
no operator intervention beyond the automated recovery controller. Agent runtime was
66.044 seconds; the disposable GitHub job took 274 seconds.

| Task #7 evidence | SHA-256 |
|---|---|
| Candidate diff | `6c9dc1ad0a2fac31234b99176f1cec318ade2cdefcab155547039fc43c0a5911` |
| GitHub evidence ZIP | `10a4093da7520f64442e630e5b8036c4f846269fdefea165eb45da344c655a8d` |
| Audited bundle | `43c108b9e89e59a5ed4c44c66bb1b192438195d5e74bc72e6d718046b8c61ebd` |
| Worker receipt | `a78fcd116821536a53ec4847ee5d8c87449d4ee9c5b20ed44b59149eb54b4f2f` |
| Proof manifest | `f9f3143b7c2affea462f009cbf5806496672ef229c670f04b27a1964f76a698f` |

On 2026-10-15 the owner accepted task #7 as a verified dogfooding result and authorized
applying this exact patch locally, running the full suite and preparing a commit for review.
That subsequent integration is Amp-assisted; it does not rewrite the independent attempt's
provenance or its original pending-review ledger. Publication needs separate authorization.
The earlier preparation failure and all historical failed attempts remain unchanged.

This run adds **$0.109669** in token-priced cost and no lost-call reservation. Combined with
the preserved **$0.242334**, conservative accounting is **$0.352003**, leaving **$39.647997**
under the $40 ceiling. This is not provider invoice confirmation; historical lost-call actual
charges remain unknown. Local integration uses no paid inference and authorizes no further
campaign task. A preliminary agent test command piped to `tail` without `pipefail`; later
unpiped approved tests and independent checks passed. This acceptance is not production
security qualification, broad cutover readiness, or authorization to touch `orbd-demo`.

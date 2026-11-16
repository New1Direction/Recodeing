# Linux developer preview

**Release candidate, not a published release.** The proposed tag is
`v0.1.0-preview.1`. Do not create the tag or describe the release as qualified
until the checks below pass on the same source commit.

This preview is for developers trying Recodeing's workspace runtime on a dedicated Linux/Docker machine
with trusted repositories. It is a source release of the first-party `orbd`
engine. It is not a hosted service, native desktop app, or production platform.

## What is included

- Persistent Docker workspaces, setup snapshots, suspend/wake and cold restart.
- Coding tasks with host-held API keys, fixed limits, approvals and journaled
  recovery. An uncertain result pauses; it does not silently authorize a retry.
- Fresh-sandbox verification, proof criteria, saved diffs and receipts.
- Task playbooks and project/user Agent Skills with run-pinned metadata/resource hashes.
- Journal-derived failure-loop pauses, source freshness checks on resume and heuristic
  test-integrity warnings. These supplement verification; they do not prove progress or safety.
- The loopback-only browser workbench: chat, task controls and evidence. It is
  read-only unless explicitly started with `--control`.
- Operator-written persistent goals with fixed child budgets, separate orbs and
  checked dependency results. These are plans you supply, not autonomous planning.
- The supervisor-lock fix: observing status no longer takes the supervisor's
  exclusive lock. Starting a second real supervisor is still refused.

No new feature work belongs in this candidate. A failed release check gets a
focused fix and another check of the resulting commit.

## Not supported by this preview

External coding engines remain **disabled**, not supported. Pilot is not
qualified for paid use. Multi-host coordination, physical-machine recovery,
whole-host disaster recovery and production multi-tenant isolation are not
qualified. A Docker freeze preserves processes on that host; it is not a RAM
backup across host failure.

Goals default to sequential steps on one host. The repository also implements
opt-in parallel steps and conservative dependency-patch integration; those paths
and the optional dependency-report transfer are not qualified by this preview's
release checks. The workbench is not a public web service. Keep it on loopback
and use the documented SSH-forwarding approach for remote access. See
[security limits](security-limitations.md),
[goals](goals.md) and [workbench access](workbench.md).

## Install and try it

Use the [getting-started guide](getting-started.md) for host prerequisites and a
complete no-key walkthrough. Until the preview tag exists, a maintainer must
supply the candidate's full commit ID; do not substitute an arbitrary latest
branch and call it the tested release.

From a checkout of that exact commit:

```bash
cargo build --locked
export PATH="$PWD/target/debug:$PATH"
orbd --help
orbd host --help
```

For a persistent source installation, `cargo install --path . --locked` installs
`orbd` into Cargo's binary directory. Bun, Docker and the documented Linux
isolation prerequisites remain separate requirements. No signed binary installer
or macOS/Windows control-host package is supplied in this preview.

Try a new `ORBD_HOME` first. The no-key walkthrough must pass before adding a
provider credential or authorizing a paid task. Never use a consumer OAuth login
as a model credential.

## Upgrade an existing installation

1. Record the old source commit, binary and `ORBD_HOME`. Inspect active runs and
   uncertain outcomes before stopping anything; maintenance is not permission to
   replay them.
2. Stop new dispatches and stop the exact host daemons through their service
   manager. Stop the managed orbs before making a consistent backup. Preserve
   the host home, SQLite/WAL state, artifacts and required Docker data together;
   protect credentials in that backup. A source clone or `host.db` alone is not
   a full backup.
3. Build/install the candidate **at the same executable path** used to create
   the orbs: Docker bind-mounts that binary into each container. A different
   install path does not retarget existing containers. With the same home,
   `orbd host list --json` opens the control database and applies append-only host migrations. This
   candidate adds `0014_workbench_commands` and `0015_goals` after the published
   schema version 13. Do not edit migrations or delete lock files.
4. Inspect existing records and retained evidence, then start the stopped orbs
   and intended daemons. Confirm the in-container binary matches the installed
   candidate and check the project's tests before enabling paid dispatch again.

Legacy runs without a skill-admission record cannot load skills after this upgrade; preserve
their work and explicitly authorize a new run to admit current skills. A pause without a
settled source checkpoint resumes with `unknown` freshness and reinspection guidance, not
an assertion that old observations are current. Neither case authorizes an uncertain retry.

There is no in-place database downgrade. Reinstalling the old binary is not a
rollback procedure after migration. If rollback is needed, stop the candidate
and restore the compatible pre-upgrade state and required Docker data. Restore
under load and disaster recovery remain unqualified.

## Release checks

All four checks must identify the **same full candidate commit**. Preserve
failed attempts as well as successful results. Any source change produces a new
candidate; do not carry a green result forward from an older commit.

| Check | Required result |
|---|---|
| Fresh source installation | Clone the candidate into a new directory, install it, and complete the no-key create/test/task/suspend/wake/stop/start journey using the installed binary outside the source directory |
| Upgrade from published GitHub main | Build the published predecessor, create a real orb and completed durable task, then open/start it with the candidate; schema 13 → 15, existing project/orb/task records and artifact digests retained, original tests still passing |
| Exact-head GitHub CI | The `ci` workflow records the candidate commit and passes the full Rust/Docker and TypeScript suites; ignored live-provider/hardware paths stay explicitly reported |
| Bounded live-goal acceptance | The first-party engine completes the two-step researcher → builder plan below, with actual provider usage and checked evidence, within a separately approved spending ceiling |

The latest published-head GitHub job
([run 40429173111](https://github.com/New1Direction/ImOrb/actions/runs/40429173111))
never started a test step. GitHub reports failed account payments **or** a spending
limit. The integration cannot read account billing settings. The account owner
must clear that restriction before dispatching candidate CI; a local pass is not
a substitute. Do not change payment details or increase a spending limit without
the owner's specific approval.

### Bounded live-goal acceptance

Run on a disposable Linux/Docker host, independently of an Amp coding session.
Use the same committed source that passed CI and the existing first-party
contractor. No external engine, push, deployment, recursive delegation or new
budget is allowed.

- **Proposed authorization, not a grant:** one Claude Haiku 4.5 goal, at most
  **$0.50 total**: $0.10 for research and $0.40 for the builder, a 900-second goal
  deadline and no automatic retry or replacement of an uncertain request.
  Historical acceptance budgets do not authorize this run. Confirm model access
  and pricing before spending; keep the API key in the host credential store.
- Create two fresh orbs from the same committed arithmetic fixture. Register
  the existing tests as declared checks and protect the original arithmetic
  test. Research reads the source and reports findings; only the host runs its
  checks. The builder adds `clamp` and tests in its separate workspace.
- Use the [goal plan format](goals.md#create-and-start-a-goal). Require a proof
  command checking interior 3, lower input −9, upper input 14, bounds −2 and 8,
  and an inverted range throwing `RangeError`. The command must fail on the
  unchanged fixture and pass with the builder's patch.
- Interrupt agentd after research completion and before builder admission, then
  restart it. Use recorded evidence to continue; do not replay completed model
  work or authorize a paid replacement. Observe the boundary rather than
  claiming a crash occurred merely because a dispatch was recorded.
- Require exactly one checked research-result message, two completed child
  runs, a completed goal, `evidence_valid_now: true` for both children, passing
  proof digests and an unchanged protected test. Preserve the plan, source SHA,
  supervisor logs, model/tool journals, diff, proof, receipts and token/cost
  accounting, including unknown-cost reservations.
- If a child pauses, fails, exceeds a limit or loses an inference result, retain
  the evidence and stop. No fresh run or budget reset to make acceptance green.

The existing scripted Docker journey covers additional crash boundaries,
pause/cancel, missing/tampered evidence and no replay. It does **not** count as
live-provider qualification. See [the failure matrix](failure-matrix.md).

### Running the goal gate

`scripts/acceptance/goal-gate.py` implements this protocol using the public CLI
and existing host proof checks. It does not create a second verifier. Run it on
a disposable host, not a shared production home. It needs Python 3, Git, Bun,
Rust, Docker, the hardened-host prerequisites, and authenticated read access to
GitHub Actions through `gh`.

Prepare a committed arithmetic fixture and two fresh orbs **without provider
credentials in the preparation environment**:

```bash
set -euo pipefail
cargo build --locked
B="$PWD/target/debug/orbd"
WORK=$(mktemp -d)
export ORBD_HOME="$WORK/home"
cp -a tests/fixtures/mathlib "$WORK/source"
git -C "$WORK/source" init -q -b main
git -C "$WORK/source" add -A
git -C "$WORK/source" -c user.name=acceptance -c user.email=acceptance@imorb commit -qm fixture
git clone -q --bare "$WORK/source" "$WORK/origin.git"
RESEARCH="research-$(basename "$WORK" | tr '[:upper:]' '[:lower:]' | tr -cd 'a-z0-9')"
BUILDER="builder-$(basename "$WORK" | tr '[:upper:]' '[:lower:]' | tr -cd 'a-z0-9')"
"$B" host create "$RESEARCH" --repo "file://$WORK/origin.git"
"$B" host create "$BUILDER" --repo "file://$WORK/origin.git"
```

Stop here until the owner has approved this specific paid attempt. Once approved,
provide `ANTHROPIC_API_KEY` through the host's secret environment, not an argument,
an orb or a conversation. The gate runs the existing free provider preflight,
stores the key through stdin, then removes it from child-process environments.
Do not supply consumer OAuth credentials.

```bash
python3 scripts/acceptance/goal-gate.py \
  --binary "$B" --home "$ORBD_HOME" --source "$WORK/origin.git" \
  --research "$RESEARCH" --builder "$BUILDER" --out "$WORK/evidence" \
  --approval 'OWNER_APPROVAL_REFERENCE_FOR_THIS_ATTEMPT'
```

This command is a procedure, **not a spending grant**. It refuses dirty source,
missing green exact-head `ci.yml`, a binary different from its exact-head build,
existing runs/goals, or a reused evidence directory. Model is pinned to Haiku 4.5;
the immutable goal allocates $0.10/$0.40 and 900 seconds. Goal children retain the
existing 20-turn, 80-tool, 50,000-token and three-verification limits each, not
the older single-run acceptance gate's 15/30 caps.

The driver crashes agentd after admission with zero inference, pauses new
admissions while research finishes, observes that no builder exists, then kills
and restarts agentd at that handoff. It resumes the original plan without
replaying research. Uncertain/failed inference or a child requiring approval
fails acceptance; the driver does not issue replacement requests or budgets.

Evidence includes `result.json`, `fingerprint.json`, immutable `plan.json`,
admission/handoff snapshots, supervisor logs and both children's journals,
proof, diff and receipt files. Retain failures too. Keep the home private: it
contains the host credential store, which is not exported. After saving evidence,
destroy only these two explicitly named disposable orbs; never delete by label.
The driver kills only its own supervisor; caller-owned orbs/home remain available
for diagnosis and explicit cleanup.

For free mechanics verification, run
`cargo test --test agent goal_acceptance_driver -- --nocapture`. That test creates
the fresh fixtures and a numeric-loopback scripted endpoint and invokes this same
driver with `--scripted`. The output says `scripted mechanics`, never live-provider
qualification. See the [infrastructure audit](research/infrastructure-audit.md)
for adoption decisions and the remaining phase gates.

## Publish only after the gates

Confirm that GitHub main still points to the qualified candidate, then publish
the preview tag/release for that exact commit. If integration changes the source
commit, qualify that new commit first. Release notes must list the supported
scope, the four results and the remaining limitations above. Do not bundle
another feature expansion or advertise production readiness.

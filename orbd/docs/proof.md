# Proof-driven runs: investigate, fix, proof contracts and bundles (Missions 1–2)

A task is complete only when its acceptance criteria are verified **by the host**, in fresh
sandboxes, with the evidence kept in a bundle anyone can re-check. The agent's own words
are never the proof.

## Run kinds

| Kind | The agent may | It is complete when (checked by the host) |
|---|---|---|
| `change` (default) | read, edit, run | tests pass in the orb and in a fresh sandbox; the change is non-empty; protected files are unchanged; contract criteria hold |
| `investigate` | read files, search threads, run tests and diagnostics. Edits, destructive commands, effects and pushes are refused | the workspace is unchanged, the host reproduced the failure independently, and the agent's JSON report matches that reproduction (see below) |
| `fix` | like `change`; needs `--parent <investigation>` | the investigation completed and reproduced a failure, plus the `change` criteria, plus the derived criterion `reported-failure-fixed`: the investigation's check **passes with the change and fails without it** |

### What an investigation report must survive

The final message must contain a JSON report:

```json
{"reproduced": true, "failing_tests": ["…"], "likely_cause": "…", "evidence": ["call_0_0"], "proposed_fix": "…"}
```

The host checks it against its own records:

- `reproduced` must equal (independent exit ≠ 0);
- every name in `failing_tests` must appear in the independent run's output;
- every id in `evidence` must be a completed tool call in this run's journal;
- `git status` of the workspace must be empty.

A report that names a failure that never happened is rejected, and the agent gets the
verifier's reasons. This is exercised end to end in the tests.

The *cause* and the *fix* stay the agent's hypotheses. The report marks them "checked only
against the reproduction" until a fix run proves them.

## Proof contracts

`--proof contract.json` adds acceptance criteria to any run:

```json
{"criteria": [
  {"id": "clamp-range", "description": "values inside the range are unchanged",
   "command": "bun test test/clamp.test.ts", "expect": "pass", "negative_control": true,
   "output_contains": "3 pass"}
]}
```

Each criterion runs in a fresh sandbox from the orb's snapshot:

- **with the change:** on base + the final diff, it must meet `expect` and contain
  `output_contains`;
- **negative control:** on the unchanged base, it must **fail**. This proves the check can
  detect the original problem, so its passing on the change means something.

Protected paths (`--protect`, or the project's `verification.protect`) are restored before
each sandbox run. That is how "fix the test by deleting it" is caught.

## Proof bundles

Every verification attempt writes `agent/<run>/proof-<n>/`:

| File | Content |
|---|---|
| `manifest.json` | run, kind, project, base commit, verifier image, pass/fail, sha256 and size of every file, limits statement |
| `README.md` | the checks table and reproduction steps (`git checkout <base>; git apply final.diff; <command>`) |
| `criteria.json`, `checks.json`, `checks/<id>-<phase>.log` | every criterion and check with command, expectation, exit code and full log |
| `verification-in-orb.log`, `verification-independent.log` | the verification command in the orb and in a fresh sandbox |
| `final.diff` | the change under review |
| `test-integrity.json` | bounded heuristic findings on the final diff, policy and scan/truncation limits; not a completion verdict |
| `skills-admission.json` | the run's original skill metadata/resource hashes and admission policy; present when the run has an admission record |
| `report.json` | the investigation report (investigations only) |

`orbd host agent proof <run> [--json]` prints the bundle and re-hashes every file; a modified
file is reported as `MISMATCH`. The manifest's sha256 is in `proof_bundles` and in the run's
receipt.

Final integrity findings also reach a configured different-model reviewer. Warnings do not
automatically fail completion or replace independent checks, protected paths and negative
controls. Skill admission binds what `load_skill` may return, not whether those instructions
are safe or correct. See [integrity and admission limits](contractor-skills.md).

**Limits, stated in every bundle:** the evidence covers the stated criteria on these inputs
only. Finite checks do not establish general correctness.

Not yet supported:

- **Browser evidence:** Playwright traces, screenshots and recordings. A Playwright test can
  already be a criterion command if the project installs Playwright, but artifacts produced
  inside the sandbox are not yet copied into the bundle.
- **Runner-side bundles:** proof bundles for checks that run on remote runners.

## Project registry

`projects/<id>.toml`, reviewed in Git and loaded with `orbd host project add --file …`, sets:

- URL, canonical identity and default branch;
- `setup`: runs as the provisioning hook when the repository has none, and is part of the
  snapshot key;
- approved test commands, and the one verification uses;
- protected paths;
- restrictions: network floor, egress allowlist, forbidden command patterns, allowed effects
  (none by default), and pushes (off by default).

A run on a project gets these as a floor it cannot loosen. The run records a snapshot of the
restrictions (with the spec's sha256) at creation.

`orbd host create <orb> --project <id>` provisions an orb for a project. Each orb has its own
branch.

For a current, self-contained registry example, see [project setup](project-setup.md).
Historical repo.ing provisioning observed 1943 tests, 1912 pass, **1 fail**
(`tests/stock-readiness.test.mjs:466`); that project's private spec is not distributed in
this checkout, and those numbers are not an ImOrb verification result.

## Tests

| Test | Proves |
|---|---|
| `investigation_reports_verified_findings_and_fix_is_proven_with_a_negative_control` | Registry setup provisions the orb and the verifier. In the investigation, an edit and a forbidden command (`curl`) are refused, the invented failure "clamp handles NaN" is rejected, the corrected report verifies, and the workspace is untouched. In the fix, a push is refused; deleting the failing test is caught by four criteria; the real fix passes with the change, its negative control fails on the base, bundle digests verify, and a tampered `final.diff` is detected |
| `proof::tests`, `projects::tests` (unit) | Contract validation; report parsing; each false claim (reproduction, test name, evidence) rejected; spec validation; project resolution never guesses; forbidden patterns |

# Contractor task procedures and verification

## Adoption and provenance

Adapted from [backnotprop/pstack](https://github.com/backnotprop/pstack), revision
[`fad8d01`](https://github.com/backnotprop/pstack/commit/fad8d01588a1b1ae803f87c8a1e0de79e28cffec) (MIT, copyright 2026 Lauren Tan).
The full upstream license is retained in `agent/skills/LICENSE`. Reviewed sources:
`skills/poteto-mode/playbooks/{bug-fix,feature,refactoring,perf-issue,investigation,session-pickup,pause-safely}.md`,
`skills/{create-verification-skill,maintain-verification-skill,interrogate}/SKILL.md`,
and interrogate's reviewer prompt/rubric. No upstream scripts or MCP servers execute.

| Task alias | Bundled Agent Skill directory under `agent/skills/` |
|---|---|
| bug-fix | bug-fixing |
| feature | feature-building |
| refactoring | refactoring |
| perf | optimizing-performance |
| investigation | investigating |
| session-pickup | resuming-session |
| pause-safely | pausing-safely |
| create-verification-skill | creating-verification-skill |
| maintain-verification-skill | maintaining-verification-skill |
| interrogate | interrogating |

Only names and descriptions enter the task's index. The agent calls
`load_skill(name, resource?)` to load the matching procedure, then re-routes if the
task changes. The first-party loop and retained engine adapter share the tool schema
and supervisor implementation; the hardened GitHub profile still refuses external
engines. The system prompt contains only a routing sentence,
not all playbooks or principles. This is model-directed routing, not a keyword
classifier that can misinterpret quoted text as a pause request.

Adaptations preserve reproduction-first bug fixes, behavior pins for refactors,
measured performance work, read-only investigation, evidence-aware handoffs, and
durable checkpoints. They replace upstream mandatory delegation/model slugs and
automatic commits/PRs with ImOrb's single-writer ownership, journal, reviewed
knowledge proposals, and explicit human authorization for external effects.

## Project and user Agent Skills

Discovery reads `.agents/skills/<name>/SKILL.md` under `/workspace/project`, then
`~/.config/agents/skills/` and `~/.agents/skills/` in the **operator's host home**,
then the same user-skill roots in the orb home for sandbox-provisioned skills.
Only these named host instruction directories are read, never general host settings,
credentials or executable server configuration. Project definitions win name
collisions, then the first user root wins. Built-ins have separate unscoped aliases; use
`project:<name>` or `user:<name>` for discovered skills.

YAML frontmatter supports quoted strings, folded descriptions, CRLF, and optional
Agent Skills fields. Name must match the directory and description must be
nonempty; malformed skills refuse run creation with a diagnostic. Optional fields
remain metadata, not permission grants or executable hooks. Skill resources
are relative to the owning directory, bounded to 256 KiB, with absolute paths,
traversal and symlinks refused. Discovery never starts scripts, hooks,
plugins, or `mcp.json`. Run publication atomically journals `skills_admitted`:
source scope/location/path, parsed metadata, SKILL.md, resource byte hashes and
sizes, built-in content hashes, and a versioned policy, bound by a manifest digest.
The same admission is exported as hashed `skills-admission.json` in proof bundles.
The index renders descriptions as escaped JSON data, not Markdown instructions.
This reduces delimiter injection; it does not make model instructions immune to
prompt injection.

`load_skill` consults that run's admission, not new discovery. Changed SKILL.md
(including metadata), changed resources, newly added resources, unknown names,
symlinks and stale policy/built-in versions are refused without returning their
content. A new run is required to admit updates; legacy runs without admission
cannot silently adopt today's skills. Loaded content remains a durable tool
result. Discovery is bounded to 128 skills, 256 entries per skill, 16 directory
levels, 256 KiB per resource and 4 MiB total resource bytes. These are provenance
checks, not new execution permissions; ordinary sandbox file tools still access
workspace files under their existing policy. Binary assets are inventoried by raw
byte hash; the text-only loading tool rejects non-UTF-8 resources without returning
their content.

## Generated project verification

The create procedure instructs the agent to interview source and existing tooling,
write a real launch/doctor/drive/evidence/cleanup skill plus indexed feature map,
and execute at least one mapped journey. Maintenance reads each feature against
source and drives every feature, separating doc drift from product regressions.
Authoring explicitly requested by the operator may edit the new/maintained skill;
other shared knowledge changes still use reviewed proposals. These are agent
procedures, not a deterministic generator that invents checks from a project name.

A generated skill declares its executable checks with:

```yaml
metadata:
  imorb:
    verify-command: scripts/check.sh
```

At run creation ImOrb combines project declarations with `--verify`, deduplicates
identical commands, enables pipefail, and snapshots the resulting command in the
authoritative run row. Both the in-orb and independent fresh-sandbox verifier run
it. User skills cannot add project checks. New declarations affect the next run;
run newly generated checks manually during generation. Script bodies still follow
the existing protected-path policy; use `--protect` for checks the writer must not
alter. `.agents/skills/verifying-imorb/` is this repository's generated example,
with contractor, shared-knowledge and durable-execution journeys.

## Undefined-returning mutation check

The verifier enumerates tracked and nonignored test files, runs each supported Bun
JS/TS test file normally, then in a separate process with every function export of
its directly, statically imported **project** modules replaced by a function that
returns undefined. Runtime/framework and node_modules imports remain real so tests
still register and execute. Original files are never rewritten. Individual JUnit
test outcomes are compared: a surviving test is flagged even if a neighbor rejects
the mutation. Baseline failures/timeouts or unfinished mutations are inconclusive
and block the audit; surviving tests also block change/fix completion. Investigations
record the audit but retain their read-only, independently reproduced finding contract:
a deliberately failing baseline must not prevent an investigation from reporting it.
Logs and survivors
appear in `test_vacuity_audit` and verification criteria returned to the writer.

Unsupported languages/runners, dynamic/require imports, and modules without direct
function exports are explicitly recorded, not described as proven non-vacuous.
The runtime check is not a full mutation-testing tool or proof of test quality;
the cross-model rubric additionally asks the language-independent vacuity question.
Audit tests can have side effects like ordinary test runs; use isolated test state.

## Early test-integrity warnings

The host classifies edit diffs and tracked changes after shell commands, then
rechecks the complete exported final diff (including untracked files). Signals
include deleted test files/modules, added Rust/JS/Python skips, disabled collection,
check commands gaining `|| true`, and discarded panic results. Findings include
paths, line numbers and bounded evidence; supported moves/refactors are suppressed.
Incremental findings enter the tool message before more inference; final findings
reach configured review and `test-integrity.json` in the hashed proof bundle.

Policy `imorb.integrity.v1` is lexical, not semantic: aliases, macros, multiline
constructs and coverage loss without a recognized signal may escape it. Input is
bounded to 1 MiB/20,000 lines/512 files, with at most 64 warnings; malformed,
binary, unsupported or limited scans explicitly report truncation. Warnings do
not fail completion automatically or replace protected paths, independent tests,
negative controls or the runtime mutation audit. A warning-free scan is not proof
that tests remain adequate.

## Cross-model interrogate review

Set `ORBD_REVIEW_MODEL` to a concrete model ID on `orbd host agent start`. That
choice is snapshotted in `run_started`; changing daemon environment later does not
change an existing run. Review is opt-in to avoid silently selecting a provider or
spending on an unconfigured model. Unconfigured runs record `review_skipped`, never
a fabricated approval. Configured review is a completion gate with no same-model
fallback. Equal IDs, provider-prefix/transport-suffix variants of the same ID,
`auto` and `inherit-parent` are refused. Arbitrary provider aliases cannot be
resolved locally; operators must configure genuinely distinct models.

The reviewer receives intent, full diff (128 KiB maximum), bounded changed-file
context (64 KiB, omissions marked), and runtime audit evidence, with no execution
tools. It challenges correctness, security, idempotency/concurrency, root causes,
complexity, and verification. Verdicts contain evidenced `act_on`, `consider`,
`noted`, `dismissed` buckets and an agreement rationale. Any act_on finding or
malformed verdict blocks completion and returns evidence to the writer. A single
different reviewer is the minimum interrogate diversity; this is not a multi-vote
ensemble or a guarantee of finding defects outside the supplied context.

Review calls use the ordinary `model_calls` journal, host-held API credentials,
spend/token accounting, replay and lost-call handling. Negative turns are reserved
for supervisor review and never enter writer assistant history. An uncertain review
pauses the run; ordinary resume/continue cannot authorize new spending. Use
`agent retry-model <run> --turn=-1 --attempt 1 --reason '…'` for the first review's
lost first attempt (use the actual turn/attempt from its event). A grant authorizes
one replacement of the journaled request, retains the lost reservation, and returns
to Verifying rather than restarting the writer. Completed runs retain GitHub's
atomic completion/receipt publication. Review cannot override a pause, cancellation,
deadline, or exhausted budget. Provider availability
and real-model review quality must be tested separately from scripted API fixtures.

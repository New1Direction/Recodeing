---
name: pr-brief
description: Produce an evidence-backed one-screen PR or diff review matching Recodeing's Second Ear contract (Verdict, Risk, Confidence, Findings with file:line, and Merge conditions).
---

# PR Brief & Adversarial Diff Review

Follow this contract for `/brief`, Second Ear diff audits, or branch reviews.

## Output Contract

```text
Verdict: READY | CHANGES REQUIRED | INSUFFICIENT EVIDENCE
Scope: <base -> head or modified files>
Confidence: <high | medium | low — reason>
Risk: <low | medium | high — reason>

Findings:
- <file:line> <blocking bug, auth/security gap, contract break, or unhandled failure>

Verification:
- <exact command + observed result>
```

## Rules

- Flag **real defects only** (bugs, security/gate bypasses, data-loss paths, concurrency races, broken contracts); skip formatting nits.
- Treat tests that mock everything or skipped cases honestly under `Confidence` — never certify untested guarantees.

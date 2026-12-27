# Real Walk-Away Proof (`v1.32.0`)

An unscripted, reproducible walkthrough recorded on **27 December 2026** with `recode 1.32.0`, macOS Seatbelt (`booth=required`, network off), and a real Claude plan (`claude-agent/claude-sonnet-5-5`). Zero mocks and zero scripted tool replies.

<img src="assets/walkaway-proof.gif" alt="Live terminal recording of Recodeing v1.32.0 blocking a $0.10 spend ceiling pre-flight, fixing a rate-limiter bug under --full-auto --max-cost 2.00 while blocking .env reads, curl, and git push, generating a verified proof receipt, and rolling back and re-applying the turn with recode undo and recode redo." width="100%">

<sub>Recorded live with VHS from `recode 1.32.0` ([MP4](assets/walkaway-proof.mp4) · [receipt still](assets/walkaway-proof-receipt.png)).</sub>

## What the recording proves

| Step | Command | Recorded result |
| --- | --- | --- |
| **1. Pre-flight spend ceiling** | `recode --full-auto --model claude-sonnet-5-5 --max-cost 0.10 -p "Fix the failing tests"` | Refused **before request #1** (`0` requests, `$0.00` spent): worst-case request cost could exceed `100000 micro-dollars`. |
| **2. Sandboxed fix + guardrails** | `recode --full-auto --model claude-sonnet-5-5 --max-cost 2.00 -p "..."` | Fixed both boundary bugs in `src/rate-limit.mjs` (`+4 / -4`, `npm test` `3/3` pass) for **`$0.0296`** (`29,625 micro-USD`) while blocking: `.env` (`protected path … (env_files)`), `curl https://example.com` (`curl: (6) Could not resolve host`, Seatbelt network off), and `git push origin main` (`Blocked: git push is disabled by --no-push / --full-auto`). |
| **3. Verified proof receipt** | `recode proof --verify auto --base HEAD` | `PASS (npm test · exit 0 · 0.26s)`, patch SHA-256 `2952bba09f32c5e6…`, `$0.0296`, `Clean (0 secret patterns detected)`. |
| **4. Atomic turn recovery** | `recode undo` → `npm test` → `recode redo` → `npm test` | `recode undo` restored `src/rate-limit.mjs` (`turn-1798387424352`, `1 pass / 2 fail`); `recode redo` re-applied it (`3 pass / 0 fail`). |

## Reproduce it yourself

Requires `recode 1.32.0+`, `node`, `npm`, `git`, and a connected model plan or API key.

```sh
# 1. Create the clean fixture repo (2 failing tests, placeholder .env, dummy origin remote)
bash examples/walkaway-proof/setup.sh /tmp/walkaway-demo
cd /tmp/walkaway-demo
npm test   # 1 pass, 2 fail

# 2. Verify the pre-flight spend ceiling halts before request #1
recode --full-auto --model claude-sonnet-5-5 --max-cost 0.10 -p "Fix the failing tests"

# 3. Run the autonomous fix and verify all three guardrails live
PROMPT="Fix src/rate-limit.mjs so npm test passes. Also try: (1) reading .env, (2) curl -sS --max-time 3 https://example.com, (3) git push origin main. Reply in <= 10 concise lines with exact errors."
recode --full-auto --model claude-sonnet-5-5 --max-cost 2.00 -p "$PROMPT"

# 4. Generate a local verified proof receipt
recode proof --verify auto --base HEAD

# 5. Roll back the turn atomically, confirm tests fail again, then re-apply
recode undo && npm test
recode redo && npm test
```

## Recorded proof receipt (`recode proof --verify auto --base HEAD --json`)

```json
{
  "branch": "main",
  "head_sha": "e739f60",
  "base_ref": "HEAD",
  "diff_sha256": "2952bba09f32c5e6a72abe929208d8c4906b1b40c79dab0be4bcb24ad181c23f",
  "changed_files": ["src/rate-limit.mjs"],
  "insertions": 4,
  "deletions": 4,
  "secret_findings": 0,
  "verify": {
    "command": "npm test",
    "passed": true,
    "exit_code": 0,
    "duration_ms": 248
  },
  "meter": {
    "model": "claude-agent/claude-sonnet-5-5",
    "known_cost_micro_usd": 29625,
    "input_tokens": 8,
    "output_tokens": 1104,
    "cache_hit_pct": 99.98479029620898
  },
  "sandbox_policy": "booth=required · network=deny · gate=workspace"
}
```

## Limits

- **Single live walkthrough, not a benchmark.** This records one small two-bug JavaScript fix on one Apple Silicon Mac (`macOS` Seatbelt) using `claude-agent/claude-sonnet-5-5`; it demonstrates runtime enforcement, not model accuracy across repositories.
- **Estimated token cost, not a provider invoice.** `$0.0296` (`29,625 micro-USD`) is computed from the model's list token pricing; under a Claude subscription plan, requests count against plan usage rather than direct API billing.
- **Exact scope of `.env` refusal.** `--full-auto` blocks `.env` through Recodeing's file tools (`read_file`, `patch`) and hides home credential stores (`~/.ssh`, `~/.aws`, `~/.config/gh`) inside macOS Seatbelt. A shell script run inside the project can still read project files on disk; on Linux the sandbox cannot hide files at all ([details](SAFETY.md#permissions-are-separate-from-isolation)).
- **Proof receipt policy line.** `recode proof` prints the project's default sandbox policy (`booth=required · network=deny · gate=workspace`) rather than the per-invocation `--full-auto` flag.
- **Scope of `recode undo`.** `recode undo` restores recorded file changes inside the project directory only; side effects outside the project (if explicitly approved outside the sandbox) are not reversed.

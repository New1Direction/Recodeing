# Git-Native Team Governance & Proof-First PRs

Recodeing is built so an individual developer or a 500-engineer organization owns the entire coding harness—with **zero tool-credit markup**, **zero paywalled governance**, and **verifiable proof on every PR**.

---

## 1. Zero Tool-Credit Tax & Open Governance

- **No platform credits or utility markup:** Bring your own Claude plan, Gemini plan, ChatGPT plan, API keys, local Ollama/LM Studio models, search endpoints, browser, and MCP servers directly.
- **Security you can read in the source:** Commands run in the OS sandbox (Seatbelt on macOS, Landlock and seccomp on Linux). The rule that decides whether a request fits the spend ceiling is model-checked with Kani (`recode-kernel`; see [the claims and their evidence](KERNEL.md)). Stored messages, bounce points and walk-away events are append-only: the database refuses to change or delete them (`recode-store`). All of it is in this repository, under the MIT or Apache-2.0 license. **Limits:** run records and token and cost totals are ordinary rows that are updated, and the history is not tamper-evident, because the database file can still be edited from outside Recodeing. Not all of the code is safe Rust: the Rust crates deny `unsafe` code by a workspace lint except `recode-ffi`, where new `unsafe` lives, and the imported `orbd` runtime and runner, and `native/` and `engine/` are C and C++.

---

## 2. Git-Native Team Setup (`git pull` = Instant Guardrails)

Instead of locking team workflows inside a vendor's proprietary cloud workspace, one staff engineer commits team guardrails and skills directly into the repository:

```sh
# 1. Initialize committed team policy + starter skill in your repo
recode team init --max-usd 5 --gate dev --network deny

# 2. Commit `.recode/settings.json`, `.recode/.gitignore`, and `.agents/skills/`
git add .recode/settings.json .recode/.gitignore .agents/skills/
git commit -m "chore: add Git-native Recodeing team policy and skills"
```

When the other 499 engineers run `git pull`:

- **Stricter guardrails apply immediately** (hard spend ceiling, OS sandbox `required`, `network: deny`, secret-read blocks, and `block_git_push: true`).
- **Any hooks, looser permissions, or higher limits stay held back** until an engineer explicitly inspects and approves the file's SHA-256 digest:

```sh
recode team status          # inspect active limits, held-back keys, skills, and SHA-256 ID
recode team trust           # record SHA-256 approval for this exact `.recode/settings.json`
recode team trust --revoke  # revoke approval anytime
```

---

## 3. Proof-First PR Receipts (`recode proof`)

Generating code is cheap; **reviewing and trusting it** is the bottleneck. Before opening a PR (or inside CI), run `recode proof` to stamp verifiable execution evidence directly onto the pull request:

```sh
# Run auto-detected tests (Cargo / npm / Go / pytest), scan the diff for secrets,
# compute the SHA-256 patch digest, pull real spend/cache telemetry from recode.db,
# and print a Markdown Proof Receipt:
recode proof --verify auto

# Run a custom check command and stamp the Verified Proof Receipt onto your GitHub PR:
recode proof --verify "cargo test" --pr

# Emit structured JSON for CI merge gates:
recode proof --verify auto --json
```

`recode proof --pr` **fails closed** if verification exits non-zero or if `recode-tape` detects secret patterns in the diff—nothing ships with a faked green checkmark. A diff that Git cannot make, for example because the base branch is not in a shallow clone, is an error. Without any change the receipt says that the secret scan was not run (`secret_findings` is `null` in the JSON), and `--pr` refuses. Files that Git calls binary are looked at too. The scan is of the diff: a key that one commit added and a later one removed is found by [the check before a push](SAFETY.md#before-anything-is-pushed), not here.

---

## 4. Turnkey `@recode` GitHub Action (`uses: New1Direction/Recodeing@main`)

Scaffold `.github/workflows/recode.yml` in one command so every pull request gets an automatic SHA-256 Proof Receipt (zero LLM API key needed) and maintainers can comment `@recode <task>` on Issues or PRs to trigger a spend-capped fix:

```sh
recode github init --max-usd 5.0 --verify auto --provider anthropic
recode github init --max-usd 5.0 --verify auto --provider anthropic --autofix-ci --force
recode github status

# Pull failing GitHub Actions logs locally, repair inside the OS sandbox with --lock-tests,
# and verify via `recode proof`:
recode ci status
recode ci fix --verify auto --lock-tests true
```

- **PR Proof Receipts (`mode: proof`):** Verifies the release binary's SHA-256 checksum, runs `recode proof --verify <cmd>`, fails closed on leaked secrets or failing tests, and updates an idempotent PR comment (`<!-- recode-proof-receipt -->`).
- **Spend-Capped `@recode` Agent (`mode: respond`):** Reads event payloads strictly from `GITHUB_EVENT_PATH` JSON (never YAML shell interpolation), restricts execution to `OWNER,MEMBER,COLLABORATOR` (`allowed_associations`), enforces `limits.max_cost_micro_usd`, verifies edits with `recode proof`, and pushes a commit or opens a PR.
- **Self-Healing CI (`recode ci fix` & `mode: autofix-ci`):** Extracts high-signal compiler/test failure blocks (`<= 10 KiB`), repairs with `--lock-tests`, and enforces a 3-layer loop-breaker in CI (same-repo check, protected-branch block, and 1-attempt-per-SHA `[recode-autofix` circuit breaker). With `--push` it commits everything in the project, by [the rules of Ship](STUDIO_AND_CLOUD.md#what-ship-does-not-commit); what they refuse is said before the model is paid.

---

## 5. Optional Self-Hosted Cloud & Phone Control

Need 24/7 unattended runs while your laptop is closed? Recodeing stays local-first and Git-native by default, and lets you bring your own Linux box + Tailscale whenever you want:

```sh
bash scripts/cloud-setup.sh --project /path/to/repo
```

Every feature—**Home**, **Add a project**, **Alerts on your phone** (`ntfy` / Discord / Slack), **Walk Away** parallel worktrees, **preview links**, **always-on apps**, and **Mac Satellites**—runs on your own compute with zero vendor lock-in.

---

## Limits

- **Trust covers exact file bytes:** Editing `.recode/settings.json` changes its SHA-256 review ID and returns held-back keys (hooks, looser permissions, extra writable dirs) to untrusted until a teammate runs `recode team trust` again. Stricter limits (`max_cost_micro_usd`, `booth.mode = required`, `booth.network = deny`, `block_git_push = true`) apply automatically without trust.
- **Verification commands run in your current shell:** `recode proof --verify` executes the verification command in the repository directory and records its real exit code and elapsed time; it does not isolate arbitrary test commands inside a container unless you run it inside `orbd` or CI.
- **Secret scanning is pattern-based:** `recode proof` runs `recode-tape` redaction rules over the patch before stamping a PR; novel credential formats not matched by the rule set can still slip through, so always inspect diffs before pushing.
- **Metered spend reflects local `recode.db` records:** If changes were written outside Recodeing (or with a flat-rate subscription plan without per-token pricing), the Proof Receipt explicitly prints `not recorded` or `plan / unpriced` rather than estimating costs.
- **GitHub Action permissions & untrusted PRs:** `pull_request` events from external forks receive read-only `GITHUB_TOKEN` permissions on GitHub, so PR comment posting gracefully skips when `pull-requests: write` is unavailable; `@recode` comment execution requires `author_association` in `allowed_associations` (`OWNER,MEMBER,COLLABORATOR` by default) plus a configured provider API secret.


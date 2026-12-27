# Reproducible Cost & Token-Efficiency Benchmarks (`recode bench`)

Recodeing ships a 1-command reproducible benchmark (`recode bench`) that runs a self-contained 3-task multi-file coding suite through the real `Agent`, real `recode-tools`, real `RunBudget`, and real on-disk shell verifiers in two paired arms:

- **`naive` (pre-optimization baseline):** per-step `effort` toggling that invalidates upstream KV prompt caches, unchanged `read_file` deduplication off, and uncapped command output.
- **`recode` (current efficiency stack):** invariant session `effort` prefix (zero mid-turn KV cache busts and zero `claude-agent` subprocess respawns), cache-safe insertion-time SHA-256 `read_file` deduplication, and 12 KiB head+tail command output capping with redacted overflow logs.

## Reproduce Offline (Zero API Spend)

```sh
# Determine wire-prefix LCP cache simulation priced via Recodeing's built-in rate cards:
recode bench --offline --price-as claude-sonnet-5-5 --markdown
recode bench --offline --suite polyglot --unplugged --price-as claude-sonnet-5-5 --markdown
recode bench --offline --suite all --unplugged --json
```

### Captured Offline Wire-Prefix Receipts

| Metric | Naive Loop (Baseline) | Recodeing Stack | Delta |
| --- | ---: | ---: | ---: |
| **Tasks Passed (On-Disk Grader)** | 3/3 | 3/3 | 0 regressions |
| **Total Input Tokens** | 489,868 | 323,045 | **-34.1%** |
| **Prompt Cache Hit Rate** | 60.4% | 83.0% | **+22.6 pp** |
| **Mid-Turn Cache Busts** | 7 | 0 | **-7** |
| **Tool Output Context Bytes** | 370,473 B | 272,522 B | **-26.4%** |
| **Spend (`claude-sonnet-5-5`)** | $0.5186 | $0.1685 | **-67.5%** |
| **Spend (`claude-opus-5-5`)** | $1.0372 | $0.3370 | **-67.5%** |
| **Spend (`deepseek-flash`)** | $0.0604 | $0.0186 | **-69.2%** |

Receipt digests:
- `claude-sonnet-5-5`: `4af8aacb9f0e8ee8…`
- `claude-opus-5-5`: `fb0afed2820722ca…`
- `deepseek-flash`: `e9b3909f27ae93ac…`

## Run Against a Live Model

Run the exact same graded multi-file suite against any configured provider with a hard kernel spend cap:

```sh
recode bench --provider deepseek --model deepseek-flash --max-usd 1.0 --markdown
recode bench --provider anthropic --model claude-sonnet-5-5 --max-usd 2.0 --markdown
recode bench --provider chatgpt --model gpt-6.3-astra --max-usd 1.0 --markdown
```

Live runs record `accounting: "live_provider_metered"` using exact provider-reported `Usage` and `recode-llm` rate cards. Pass `--suite polyglot` (or `--suite all`) to grade real **Python** (`python3 -m unittest`), **TypeScript/Node** (`node`), and **Rust** (`rustc --test`) multi-file tasks, and pass `--unplugged` to compare the full structured-tool stack against Recodeing's minimal single-tool (`execute_command` + meter + editable `comp`) harness side by side.

## Efficiency Mechanisms Verified

1. **Invariant session `effort` (`crates/recode-agent/src/agent/request.rs`):** Stops flipping top-level `request.effort` mid-turn, preventing repeated KV prefix invalidation on Anthropic/OpenAI/Gemini and preventing `claude-agent` subprocess kill/respawn cycles.
2. **Provider cache breakpoints & key hygiene (`crates/recode-llm/src/prefix_meter.rs`, `openai_chat_impl.rs`, `openai_responses_impl.rs`):** Places OpenRouter Anthropic `cache_control` breakpoints on the trailing tool schema and trailing user/tool message, strips historical DeepSeek `reasoning_content` strictly prior to the active user turn, and scopes OpenAI Responses `prompt_cache_key` by `(model, instructions, tools, take_id)`.
3. **Cache-safe insertion-time `read_file` deduplication (`crates/recode-agent/src/read_dedup.rs`):** Tracks `(path, offset, limit, sha256)` in the current uncompacted window and replaces identical unchanged large re-reads (`>= 1 KiB`) with a compact pointer without mutating earlier messages; invalidated on writes/deletes and cleared on compaction.
4. **Default command output capping (`crates/recode/src/bench_cli.rs`):** Caps inline command stdout/stderr at 12 KiB (4 KiB head + 8 KiB tail) with full redacted overflow logs written to cache.

## Limits

- A number that a provider did not report is shown as unknown, never as 0, and no saving is computed from it.
- `--offline` mode (`accounting: "offline_prefix_simulated"`) replays deterministic scripted tool trajectories through the real `Agent`, `recode-tools`, `RunBudget`, and on-disk shell graders, estimating tokens at `bytes / 4` and simulating prefix cache hits via longest-common-prefix (LCP) matching on 64-token blocks. It proves harness-level prefix stability, read deduplication, and output capping—not live model reasoning quality or exact vendor tokenizer counts.
- Live runs (`--provider ...`) measure real model behavior and provider billing, but subscription-plan connections (`chatgpt`, `claude-agent`, `gemini-agent`) may report `unpriced` when the plan endpoint does not expose per-token API spend.
- Real-world savings depend on repo file sizes, how often a model re-reads unchanged files, command log verbosity, and provider cache TTL/pricing spreads.

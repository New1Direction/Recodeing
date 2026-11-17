# Optional local decision adapter

This crate asks a running Strands Decider server to choose from named options. It does not start a
server, download a model, change the main model, run tools, or make permission decisions. The
agent loop is not wired to it. Construction and calls are opt-in. See the upstream
[server and model documentation](https://github.com/strands-labs/strands-decider) and its
[wire schema](https://github.com/strands-labs/strands-decider/blob/main/src/strands_decider/schema.py).

`recode_core::Decider` is the separate closed-choice contract. `StrandsDecider::new` accepts only
an HTTP loopback URL ending in `/v1/systemone` and a nonzero timeout. It disables proxies and
redirects. Each call sends once, validates the response, and reports errors; it does not silently
fall back. It orders criteria keys consistently. It accepts string state, string instructions and
2–255 unique named options. Returned confidence is the server's confidence, not the selected
option's probability. Missing usage is unknown, not zero.

## Evaluate a local model

Install and start Strands Decider separately, following upstream instructions. For example, after
installing the package and model:

```sh
strands-decider serve StrandsAgents/strands-decider-2B-qwen3.5-v1-2610 --port 8000
cargo run -p recode-decider --bin recode-decider-eval -- run \
  crates/recode-decider/eval/cases.json http://127.0.0.1:8000/v1/systemone 0.8 > report.json
```

This sends the case text to the local server. Use only data you are allowed to send there. The
example corpus contains eight synthetic, manually labelled cases for four request categories; it
checks plumbing, not quality. The evaluator fails on the first request error rather than presenting
a partial run as complete. Its JSON report contains each case ID, expected and chosen labels,
confidence, client elapsed time, model name and observed token counts; it does not include the
case text. Keep reports appropriately private. Review disagreements, then evaluate a much larger,
representative, independently labelled set before using results to make decisions. The threshold
is an experiment parameter, not a validated safety guarantee.

The report gives overall accuracy, coverage at the threshold, accuracy among accepted cases, and
mean client elapsed time. It does not calculate money cost; compare real hosting costs and usage
with a separately measured baseline. Save the `observations` array from a report as JSON to
recalculate at another threshold without a server. This command runs entirely offline with the
synthetic sample observations, which are illustrative and not model measurements:

```sh
cargo run -p recode-decider --bin recode-decider-eval -- report \
  crates/recode-decider/eval/example-observations.json 0.8
```

## Limits

Only the choice API is implemented; scores, yes/no, images, authentication, remote servers,
automatic comparison with an LLM, live shadow mode and agent integration are not implemented.
The request can contain sensitive text; the caller must decide what can be sent. No automatic
redaction or storage is provided. No confidence threshold has been calibrated for Recodeing.
The model may be wrong even when confident. This is not an authorization or sandbox mechanism.
The included tests use a scripted loopback server, not a live model. Model quality and hardware
performance have not been measured by this repository.

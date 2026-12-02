# Failure Analysis: p3_2_stale_edits

- **Pass rate**: 29/30 (96.7%)
- **Failed tasks**: 1

## Top Causes of Failure (by count)

| Rank | Cause | Count | Examples |
| --- | --- | --- | --- |
| 1 | `harness_or_provider_error` | 1 | large_symbol_nav (large_repo): runner_exception: Command '['node', '-e', "\nconst fs = require('fs');\nconst assert = require('assert');\nconst text = fs.readFileSync('tools/lint-pr-url.mjs', |

## Failed Tasks Detail

- **large_symbol_nav** (`large_repo`): `harness_or_provider_error` — calls=6, failed_edits=0, truncated=0 | runner_exception: Command '['node', '-e', "\nconst fs = require('fs');\nconst assert = require('assert');\nconst text = fs.readFileSync('tools/lint-pr-url.mjs',

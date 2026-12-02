# Failure Analysis: p3_1_one_edit_path

- **Pass rate**: 29/30 (96.7%)
- **Failed tasks**: 1

## Top Causes of Failure (by count)

| Rank | Cause | Count | Examples |
| --- | --- | --- | --- |
| 1 | `exhausted_steps_after_failed_edits` | 1 | stale_multi_conflict_click (mid_task_change): AssertionError: Hyphenated option was split: 'use --very-long-cli-\noption-flag for\ndebugging' |

## Failed Tasks Detail

- **stale_multi_conflict_click** (`mid_task_change`): `exhausted_steps_after_failed_edits` — calls=11, failed_edits=2, truncated=4 | AssertionError: Hyphenated option was split: 'use --very-long-cli-\noption-flag for\ndebugging'

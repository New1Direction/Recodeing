#!/usr/bin/env python3
"""Analyze traces from a Recodeing eval run directory and summarize failure causes."""

from __future__ import annotations

import json
import sys
from collections import Counter
from pathlib import Path


def classify_failure(task_result: dict, events: list[dict]) -> tuple[str, str]:
    """Return (category_label, detail) for a failed task."""
    detail = str(task_result.get("verify_detail", ""))
    runner_err = task_result.get("runner_error") or ""
    tool_calls = [e for e in events if e.get("kind") == "tool_call"]
    failed_edits = [
        e
        for e in tool_calls
        if e.get("is_error") and e.get("name") in {
            "edit_file",
            "patch_files",
            "preview_patch",
            "patch",
            "write_file",
            "delete_file",
            "move_file",
        }
    ]
    truncated_calls = [e for e in tool_calls if e.get("truncated")]
    step_limit = task_result.get("num_turns", 0) >= task_result.get("max_requests", 12)

    if runner_err == "timeout":
        return "wall_timeout", f"Hit wall timeout ({task_result.get('wall_time_s', 0):.1f}s)"
    if "request limit" in runner_err or "exceeded its limit" in runner_err:
        if failed_edits:
            return "exhausted_steps_after_failed_edits", detail[:160]
        if truncated_calls and len(truncated_calls) >= 2:
            return "exhausted_steps_after_truncated_search", detail[:160]
        return "exhausted_max_requests", detail[:160]
    if runner_err:
        return "harness_or_provider_error", runner_err[:160]

    if any("mid-task" in d or "external" in d or "clobber" in d for d in [detail.lower()]):
        if failed_edits:
            return "stale_edit_clobber_or_conflict", detail[:160]
        return "mid_task_change_clobbered", detail[:160]

    if step_limit:
        if truncated_calls and len(truncated_calls) >= 2:
            return "exhausted_steps_after_truncated_search", detail[:160]
        if failed_edits:
            return "exhausted_steps_after_failed_edits", detail[:160]
        return "exhausted_max_requests", detail[:160]

    if failed_edits:
        err_msgs = " | ".join(e.get("error_excerpt", "") for e in failed_edits[-2:])
        if "did not match" in err_msgs or "patch_review_changed" in err_msgs:
            return "stale_or_nonmatching_edit", err_msgs[:160]
        return "failed_edit_stopped_progress", err_msgs[:160]

    if truncated_calls and task_result.get("category") == "large_repo":
        return "search_truncation_missed_target", detail[:160]

    return "incorrect_fix_or_missed_requirement", detail[:160]


def analyze_run(run_dir: Path) -> dict:
    summary_path = run_dir / "summary.json"
    summary = json.loads(summary_path.read_text(encoding="utf-8"))
    traces_dir = run_dir / "traces"

    causes: Counter[str] = Counter()
    examples: dict[str, list[str]] = {}
    failed_tasks = []

    for task in summary["tasks"]:
        if task["passed"]:
            continue
        trace_path = traces_dir / f"{task['id']}.jsonl"
        events = []
        if trace_path.exists():
            for line in trace_path.read_text(encoding="utf-8").splitlines():
                if line.strip():
                    events.append(json.loads(line))
        label, detail = classify_failure(task, events)
        causes[label] += 1
        examples.setdefault(label, []).append(f"{task['id']} ({task['category']}): {detail}")
        failed_tasks.append(
            {
                "id": task["id"],
                "category": task["category"],
                "cause": label,
                "detail": detail,
                "tool_calls": task["tool_calls"],
                "failed_edits": task["failed_edits"],
                "truncated_outputs": task["truncated_outputs"],
            }
        )

    lines = [
        f"# Failure Analysis: {run_dir.name}",
        "",
        f"- **Pass rate**: {summary['passed']}/{summary['total']} ({summary['pass_rate_pct']:.1f}%)",
        f"- **Failed tasks**: {len(failed_tasks)}",
        "",
        "## Top Causes of Failure (by count)",
        "",
        "| Rank | Cause | Count | Examples |",
        "| --- | --- | --- | --- |",
    ]
    for rank, (cause, count) in enumerate(causes.most_common(), 1):
        ex = "; ".join(examples[cause][:3]).replace("|", "\\|")
        lines.append(f"| {rank} | `{cause}` | {count} | {ex} |")

    lines.extend(["", "## Failed Tasks Detail", ""])
    for item in failed_tasks:
        lines.append(
            f"- **{item['id']}** (`{item['category']}`): `{item['cause']}` — "
            f"calls={item['tool_calls']}, failed_edits={item['failed_edits']}, "
            f"truncated={item['truncated_outputs']} | {item['detail']}"
        )

    report = "\n".join(lines) + "\n"
    out_path = run_dir / "failure_analysis.md"
    out_path.write_text(report, encoding="utf-8")
    return {
        "causes": dict(causes.most_common()),
        "failed_count": len(failed_tasks),
        "report_path": str(out_path),
    }


def main() -> None:
    if len(sys.argv) != 2:
        print("Usage: analyze_traces.py <run_dir>", file=sys.stderr)
        sys.exit(2)
    res = analyze_run(Path(sys.argv[1]))
    print(json.dumps(res, indent=2))


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Analyze traces from a Recodeing eval run directory and summarize failure causes."""

from __future__ import annotations

import json
import sys
from collections import Counter
from pathlib import Path


DEDICATED_WORKSPACE_TOOLS = {
    "read_file",
    "write_file",
    "patch",
    "edit_file",
    "patch_files",
    "preview_patch",
    "list_files",
    "search_code",
    "find_files",
    "code_graph",
    "list_symbols",
    "delete_file",
    "move_file",
}


def bucket_tool_error(text: str) -> str:
    low = text.lower()
    if "did not match" in low or "no match" in low:
        return "text_mismatch"
    if "read `" in low or "before editing" in low or "with read_file" in low:
        return "read_before_edit"
    if "review_id" in low or "changed" in low or "stale" in low:
        return "stale_or_bad_review_id"
    if "ambiguous" in low or "multiple" in low or "more than once" in low:
        return "ambiguous_match"
    if "too large" in low or "limit" in low or "exceeds" in low or "max" in low:
        return "size_or_count_limit"
    if "symlink" in low or "hard" in low or "link" in low:
        return "symlink_or_hardlink"
    if "protected" in low or "guarded" in low or "credential" in low:
        return "protected_or_secret"
    if "unexpected patch" in low or "each replacement" in low or "invalid" in low:
        return "schema_or_arg_error"
    if "not found" in low or "no such file" in low or "missing" in low:
        return "path_not_found"
    return (text.strip().splitlines()[0][:60]) if text.strip() else "unknown"


def summarize_shell_and_search(events: list[dict]) -> dict:
    shell_calls = 0
    shell_writes = 0
    fallbacks: list[tuple[str, str]] = []
    search_calls = 0
    search_truncated = 0
    search_redactions = 0
    pending_dedicated_err: tuple[str, str] | None = None

    for ev in events:
        if ev.get("kind") != "tool_call":
            continue
        name = ev.get("name", "")
        is_err = bool(ev.get("is_error"))
        data = ev.get("data") if isinstance(ev.get("data"), dict) else {}

        if name == "search_code":
            search_calls += 1
            if ev.get("truncated"):
                search_truncated += 1
            if "[redacted" in str(ev.get("output_excerpt", "")).lower():
                search_redactions += 1

        if name in DEDICATED_WORKSPACE_TOOLS:
            if is_err:
                exc = ev.get("error_excerpt") or ev.get("output_excerpt") or ""
                pending_dedicated_err = (name, bucket_tool_error(str(exc)))
            else:
                pending_dedicated_err = None
        elif name == "execute_command":
            shell_calls += 1
            if data.get("shell_writes_detected") is True:
                shell_writes += 1
            native_fb = data.get("shell_fallback_after")
            if isinstance(native_fb, dict) and native_fb.get("tool"):
                fallbacks.append(
                    (
                        str(native_fb["tool"]),
                        bucket_tool_error(str(native_fb.get("reason", ""))),
                    )
                )
                pending_dedicated_err = None
            elif pending_dedicated_err is not None:
                fallbacks.append(pending_dedicated_err)
                pending_dedicated_err = None

    return {
        "shell_calls": shell_calls,
        "shell_writes": shell_writes,
        "fallbacks": fallbacks,
        "search_calls": search_calls,
        "search_truncated": search_truncated,
        "search_redactions": search_redactions,
    }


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
    shell_calls_total = 0
    shell_writes_total = 0
    fallback_causes: Counter[tuple[str, str]] = Counter()
    tasks_with_fallback = 0
    search_calls_total = 0
    search_truncated_total = 0
    search_redactions_total = 0

    for task in summary["tasks"]:
        trace_path = traces_dir / f"{task['id']}.jsonl"
        events = []
        if trace_path.exists():
            for line in trace_path.read_text(encoding="utf-8").splitlines():
                if line.strip():
                    events.append(json.loads(line))
        telemetry = summarize_shell_and_search(events)
        shell_calls_total += telemetry["shell_calls"]
        shell_writes_total += telemetry["shell_writes"]
        search_calls_total += telemetry["search_calls"]
        search_truncated_total += telemetry["search_truncated"]
        search_redactions_total += telemetry["search_redactions"]
        if telemetry["fallbacks"]:
            tasks_with_fallback += 1
            for item in telemetry["fallbacks"]:
                fallback_causes[item] += 1

        if task["passed"]:
            continue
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

    fallback_total = sum(fallback_causes.values())
    total_tasks = max(1, summary["total"])
    lines = [
        f"# Failure Analysis: {run_dir.name}",
        "",
        f"- **Pass rate**: {summary['passed']}/{summary['total']} ({summary['pass_rate_pct']:.1f}%)",
        f"- **Failed tasks**: {len(failed_tasks)}",
        "",
        "## Shell Fallback & Search Visibility (Eval Item 8)",
        "",
        f"- **execute_command calls**: {shell_calls_total} (`{shell_writes_total}` with detected shell writes)",
        f"- **Shell fallbacks after refused/failed dedicated tool**: {fallback_total} across {tasks_with_fallback}/{summary['total']} tasks ({100.0 * tasks_with_fallback / total_tasks:.1f}% task rate)",
        f"- **search_code truncation / redactions**: {search_truncated_total}/{search_calls_total} truncated, {search_redactions_total} redaction markers",
        "",
        "| Dedicated Tool | Cause | Fallback Count |",
        "| --- | --- | --- |",
    ]
    for (tool, bucket), count in fallback_causes.most_common():
        lines.append(f"| `{tool}` | `{bucket}` | {count} |")

    lines.extend([
        "",
        "## Top Causes of Failure (by count)",
        "",
        "| Rank | Cause | Count | Examples |",
        "| --- | --- | --- | --- |",
    ])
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
        "shell_calls": shell_calls_total,
        "shell_writes_detected": shell_writes_total,
        "shell_fallbacks": fallback_total,
        "fallback_causes": {f"{t}:{b}": c for (t, b), c in fallback_causes.most_common()},
        "search_truncated": search_truncated_total,
        "search_redactions": search_redactions_total,
        "report_path": str(out_path),
    }


def analyze_trials_matrix(run_dir: Path) -> dict:
    trials_path = run_dir / "trials.jsonl"
    rows = [
        json.loads(line)
        for line in trials_path.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]
    total = len(rows)
    passed = sum(1 for r in rows if r.get("passed") or r.get("ok"))
    failed_counter: Counter[str] = Counter()
    shell_calls_total = 0
    shell_writes_total = 0
    fallback_causes: Counter[tuple[str, str]] = Counter()
    tasks_with_fallback = 0
    search_calls_total = 0
    search_truncated_total = 0
    search_redactions_total = 0

    for row in rows:
        is_passed = bool(row.get("passed") or row.get("ok"))
        if not is_passed:
            tid = str(row.get("task_id") or row.get("task") or "unknown")
            failed_counter[tid] += 1
        trace_rel = row.get("trace_path")
        if trace_rel:
            tp = Path(trace_rel) if Path(trace_rel).is_absolute() else (run_dir / trace_rel)
            if tp.exists():
                events = [
                    json.loads(line)
                    for line in tp.read_text(encoding="utf-8").splitlines()
                    if line.strip()
                ]
                telemetry = summarize_shell_and_search(events)
                shell_calls_total += telemetry["shell_calls"]
                shell_writes_total += telemetry["shell_writes"]
                search_calls_total += telemetry["search_calls"]
                search_truncated_total += telemetry["search_truncated"]
                search_redactions_total += telemetry["search_redactions"]
                if telemetry["fallbacks"]:
                    tasks_with_fallback += 1
                    for item in telemetry["fallbacks"]:
                        fallback_causes[item] += 1

    pass_pct = (100.0 * passed / total) if total else 0.0
    # A null tool_calls was not observed (run_matrix records Codex's as null): leave it out.
    known_calls = [r["tool_calls"] for r in rows if r.get("tool_calls") is not None]
    unknown_calls = total - len(known_calls)
    avg_calls = (sum(known_calls) / len(known_calls)) if known_calls else None
    avg_calls_text = "unknown" if avg_calls is None else f"{avg_calls:.1f}"
    if unknown_calls and known_calls:
        avg_calls_text += f" ({unknown_calls} trial(s) unknown)"
    lines = [
        f"# Matrix Failure Analysis: {run_dir.name}",
        "",
        f"- **Pass rate**: {passed}/{total} ({pass_pct:.1f}%)",
        f"- **Avg tool calls/trial**: {avg_calls_text}",
        f"- **execute_command calls**: {shell_calls_total} (`{shell_writes_total}` with detected shell writes)",
        f"- **search_code truncation / redactions**: {search_truncated_total}/{search_calls_total} truncated, {search_redactions_total} redaction markers",
        "",
        "## Top Failing Tasks",
        "",
        "| Task | Failures |",
        "| --- | --- |",
    ]
    for tid, count in failed_counter.most_common(15):
        lines.append(f"| `{tid}` | {count} |")

    out_path = run_dir / "failure_analysis.md"
    out_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return {
        "format": "trials_matrix",
        "passed": passed,
        "total": total,
        "pass_rate_pct": round(pass_pct, 1),
        "avg_tool_calls": None if avg_calls is None else round(avg_calls, 1),
        "unknown_tool_calls": unknown_calls,
        "top_failing_tasks": dict(failed_counter.most_common(10)),
        "shell_calls": shell_calls_total,
        "shell_writes_detected": shell_writes_total,
        "shell_fallbacks": sum(fallback_causes.values()),
        "search_truncated": search_truncated_total,
        "search_redactions": search_redactions_total,
        "report_path": str(out_path),
    }


def main() -> None:
    if len(sys.argv) != 2:
        print("Usage: analyze_traces.py <run_dir>", file=sys.stderr)
        sys.exit(2)
    target = Path(sys.argv[1])
    if (target / "summary.json").exists():
        res = analyze_run(target)
    elif (target / "trials.jsonl").exists():
        res = analyze_trials_matrix(target)
    else:
        print(f"Error: neither summary.json nor trials.jsonl found in {target}", file=sys.stderr)
        sys.exit(1)
    print(json.dumps(res, indent=2))


if __name__ == "__main__":
    main()

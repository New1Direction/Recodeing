#!/usr/bin/env python3
"""Replay any task from a saved eval run trace and compare before vs after."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from run_eval import DEFAULT_BIN, REPOS_JSON, RUNS_DIR, run_single_task
from tasks import TASKS_BY_ID


def main() -> None:
    parser = argparse.ArgumentParser(description="Replay a saved eval task from its run/trace")
    parser.add_argument("target", help="Path to trace .jsonl file or task_id")
    parser.add_argument("--baseline-run", default="baseline", help="Run name to compare against when passing task_id")
    parser.add_argument("--binary", default=str(DEFAULT_BIN))
    parser.add_argument("--provider", default="claude-agent")
    parser.add_argument("--model", default="haiku")
    parser.add_argument("--max-requests", type=int, default=15)
    parser.add_argument("--timeout", type=int, default=120)
    args = parser.parse_args()

    target_path = Path(args.target)
    if target_path.suffix == ".jsonl" and target_path.exists():
        task_id = target_path.stem
        run_dir = target_path.parent.parent
    else:
        task_id = args.target
        run_dir = RUNS_DIR / args.baseline_run

    task = TASKS_BY_ID.get(task_id)
    if task is None:
        print(f"Unknown task_id: {task_id}", file=sys.stderr)
        sys.exit(2)

    prior = None
    summary_path = run_dir / "summary.json"
    if summary_path.exists():
        summary = json.loads(summary_path.read_text(encoding="utf-8"))
        prior = next((t for t in summary["tasks"] if t["id"] == task_id), None)

    repos = json.loads(REPOS_JSON.read_text(encoding="utf-8"))
    replay_dir = RUNS_DIR / f"replay-{task_id}"
    replay_dir.mkdir(parents=True, exist_ok=True)
    after = run_single_task(
        task,
        repos,
        Path(args.binary).resolve(),
        replay_dir,
        args.provider,
        args.model,
        args.max_requests,
        args.timeout,
        [],
    )

    print(f"=== TRACE REPLAY: {task_id} ({task.category}) ===")
    if prior:
        print(
            f"Before ({run_dir.name}): passed={prior['passed']} calls={prior['tool_calls']} "
            f"fail_edits={prior['failed_edits']}/{prior['edit_calls']} "
            f"trunc={prior['truncated_outputs']} tok={prior['total_tokens']} wall={prior['wall_time_s']}s"
        )
        print(f"  before detail: {prior.get('verify_detail', '')}")
    print(
        f"After  (replay): passed={after['passed']} calls={after['tool_calls']} "
        f"fail_edits={after['failed_edits']}/{after['edit_calls']} "
        f"trunc={after['truncated_outputs']} tok={after['total_tokens']} wall={after['wall_time_s']}s"
    )
    print(f"  after detail:  {after.get('verify_detail', '')}")
    print(f"Trace written to {replay_dir / 'traces' / f'{task_id}.jsonl'}")


if __name__ == "__main__":
    main()

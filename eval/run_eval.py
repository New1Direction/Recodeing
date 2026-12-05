#!/usr/bin/env python3
"""Automated 26-task eval runner for Recodeing with stream-json telemetry and mid-task mutations."""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from datetime import datetime, timezone
from pathlib import Path

from analyze_traces import analyze_run
from tasks import TASKS, TaskSpec

REPO_ROOT = Path(__file__).resolve().parent.parent
REPOS_JSON = Path(__file__).resolve().parent / "repos.json"
DEFAULT_BIN = REPO_ROOT / "target" / "release" / "recode"
RUNS_DIR = Path(__file__).resolve().parent / "runs"

TRUNCATION_MARKERS = (
    "[search stopped",
    "[listing stopped",
    "[truncated",
    "[diff truncated",
    "Continue with offset=",
    "[line shortened",
    "more edges omitted",
    "[output omitted",
    "[output clipped",
    "\"truncated\": true",
    "\"diff_truncated\":true",
    "next_cursor",
)

# Since v0.9.0 `recode` asks before changes and runs commands in the booth unless told otherwise.
# The suite was measured with `--gate free --booth off`, so the runners pass those, unless an
# --extra-arg chooses a mode, to keep results comparable across versions.
MEASURED_GATE = ["--gate", "free"]
MEASURED_BOOTH = ["--booth", "off"]


def permission_args(extra_args: list[str]) -> list[str]:
    """The permission flags to add so a run uses the modes the suite was measured with."""
    flags = {arg.split("=", 1)[0] for arg in extra_args}
    if "--full-auto" in flags:
        return []
    gate = [] if "--gate" in flags else MEASURED_GATE
    booth = [] if "--booth" in flags else MEASURED_BOOTH
    return [*gate, *booth]


EDIT_TOOLS = {
    "edit_file",
    "patch_files",
    "preview_patch",
    "patch",
    "write_file",
    "delete_file",
    "move_file",
}


def copy_repo(src: Path, dst: Path) -> None:
    """Fast copy using APFS clonefile on macOS when possible."""
    if dst.exists():
        shutil.rmtree(dst)
    res = subprocess.run(
        ["cp", "-cR", str(src), str(dst)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    if res.returncode != 0:
        shutil.copytree(src, dst, symlinks=True)


def run_single_task(
    task: TaskSpec,
    repos: dict[str, dict],
    binary: Path,
    run_dir: Path,
    provider: str,
    model: str,
    max_requests: int,
    timeout_s: int,
    extra_args: list[str],
) -> dict:
    repo_src = Path(repos[task.repo]["path"])
    temp_root = Path(tempfile.mkdtemp(prefix=f"recode-eval-{task.id}-"))
    workdir = temp_root / "repo"
    trace_path = run_dir / "traces" / f"{task.id}.jsonl"
    result_record: dict = {
        "id": task.id,
        "category": task.category,
        "repo": task.repo,
        "passed": False,
        "verify_detail": "",
        "runner_error": None,
        "tool_calls": 0,
        "edit_calls": 0,
        "failed_edits": 0,
        "failed_edit_rate_pct": 0.0,
        "truncated_outputs": 0,
        "truncated_output_rate_pct": 0.0,
        "input_tokens": 0,
        "output_tokens": 0,
        "cache_read_tokens": 0,
        "cache_creation_tokens": 0,
        "total_tokens": 0,
        "num_turns": 0,
        "max_requests": max_requests,
        "wall_time_s": 0.0,
        "mutated_mid_task": False,
    }

    t0 = time.monotonic()
    trace_events: list[dict] = []
    pending_calls: dict[str, dict] = {}
    latest_step_usage: dict = {}
    mutated = 0
    timed_out = False

    try:
        copy_repo(repo_src, workdir)
        task.setup(workdir)
        t0 = time.monotonic()

        cmd = [
            str(binary),
            "--provider",
            provider,
            "--model",
            model,
            "--no-save",
            "--stream-json",
            "--max-requests",
            str(max_requests),
            *permission_args(extra_args),
            *extra_args,
            "-x",
            task.prompt,
        ]
        env = os.environ.copy()
        env["CARGO_TARGET_DIR"] = str(Path.home() / ".cache" / "recode-eval-cargo-target")

        proc = subprocess.Popen(
            cmd,
            cwd=str(workdir),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            stdin=subprocess.DEVNULL,
            text=True,
            bufsize=1,
            env=env,
        )

        def watchdog() -> None:
            nonlocal timed_out
            timed_out = True
            try:
                proc.kill()
            except OSError:
                pass

        timer = threading.Timer(timeout_s, watchdog)
        timer.daemon = True
        timer.start()

        step = 0
        try:
            assert proc.stdout is not None
            for raw_line in proc.stdout:
                line = raw_line.strip()
                if not line or not line.startswith("{"):
                    continue
                try:
                    ev = json.loads(line)
                except json.JSONDecodeError:
                    continue

                ev_type = ev.get("type")
                subtype = ev.get("subtype")

                if ev_type == "system" and subtype == "meter":
                    u = ev.get("usage") or {}
                    latest_step_usage = {
                        "input_tokens": int(u.get("input_tokens") or 0),
                        "output_tokens": int(u.get("output_tokens") or 0),
                        "cache_read_input_tokens": int(u.get("cache_read_input_tokens") or 0),
                        "cache_creation_input_tokens": int(u.get("cache_creation_input_tokens") or 0),
                    }
                    tu = ev.get("total_usage") or {}
                    if tu:
                        result_record["input_tokens"] = int(tu.get("input_tokens") or 0)
                        result_record["output_tokens"] = int(tu.get("output_tokens") or 0)
                        result_record["cache_read_tokens"] = int(tu.get("cache_read_input_tokens") or 0)
                        result_record["cache_creation_tokens"] = int(tu.get("cache_creation_input_tokens") or 0)

                elif ev_type == "assistant":
                    step += 1
                    msg = ev.get("message") or {}
                    for blk in msg.get("content") or []:
                        if blk.get("type") == "tool_use":
                            cid = blk.get("id", "")
                            pending_calls[cid] = {
                                "step": step,
                                "id": cid,
                                "name": blk.get("name", ""),
                                "args": blk.get("input", {}),
                                "step_usage": dict(latest_step_usage),
                            }

                elif ev_type == "system" and subtype == "tool_started":
                    cid = ev.get("tool_use_id", "")
                    if cid not in pending_calls:
                        pending_calls[cid] = {
                            "step": step,
                            "id": cid,
                            "name": ev.get("name", ""),
                            "args": ev.get("input", {}),
                            "step_usage": dict(latest_step_usage),
                        }

                elif ev_type == "user":
                    msg = ev.get("message") or {}
                    tool_meta = ev.get("tool") or {}
                    for blk in msg.get("content") or []:
                        if blk.get("type") == "tool_result":
                            cid = blk.get("tool_use_id", "")
                            meta = pending_calls.pop(cid, {
                                "step": step,
                                "id": cid,
                                "name": tool_meta.get("name", ""),
                                "args": {},
                                "step_usage": dict(latest_step_usage),
                            })
                            content = blk.get("content", "")
                            if isinstance(content, list):
                                content = "\n".join(
                                    p.get("text", "") for p in content if isinstance(p, dict)
                                )
                            elif not isinstance(content, str):
                                content = json.dumps(content)
                            is_error = bool(blk.get("is_error"))
                            is_truncated = any(m in content for m in TRUNCATION_MARKERS)
                            duration_ms = tool_meta.get("duration_ms")
                            rec = {
                                "kind": "tool_call",
                                "step": meta["step"],
                                "tool_use_id": cid,
                                "name": meta["name"],
                                "args": meta["args"],
                                "result_bytes": len(content.encode("utf-8", errors="replace")),
                                "is_error": is_error,
                                "error_excerpt": content[:300] if is_error else "",
                                "truncated": is_truncated,
                                "duration_ms": duration_ms,
                                "step_usage": meta["step_usage"],
                            }
                            trace_events.append(rec)
                            result_record["tool_calls"] += 1
                            if is_truncated:
                                result_record["truncated_outputs"] += 1
                            if meta["name"] in EDIT_TOOLS:
                                result_record["edit_calls"] += 1
                                if is_error:
                                    result_record["failed_edits"] += 1

                            # Mid-task mutation trigger immediately after target read or dry-run preview succeeds
                            if (
                                task.mid_task_mutation is not None
                                and not is_error
                                and (
                                    (not mutated and meta["name"] == "read_file")
                                    or (
                                        mutated < 2
                                        and (
                                            meta["name"] == "preview_patch"
                                            or (
                                                meta["name"] == "patch"
                                                and (meta.get("args") or {}).get("dry_run", True) is True
                                            )
                                        )
                                    )
                                )
                            ):
                                args_obj = meta.get("args") or {}
                                target_rel = task.mid_task_mutation_path.lstrip("./")
                                matched_target = False
                                if meta["name"] == "read_file":
                                    rel_arg = str(args_obj.get("path", "")).lstrip("./")
                                    matched_target = rel_arg == target_rel or rel_arg.endswith("/" + target_rel)
                                    if matched_target and task.mid_task_trigger_substring:
                                        matched_target = task.mid_task_trigger_substring in content
                                else:
                                    for ed in args_obj.get("edits") or []:
                                        rel_arg = str((ed or {}).get("path", "")).lstrip("./")
                                        if rel_arg == target_rel or rel_arg.endswith("/" + target_rel):
                                            matched_target = True
                                            break
                                if matched_target:
                                    task.mid_task_mutation(workdir)
                                    mutated += 1
                                    result_record["mutated_mid_task"] = True
                                    trace_events.append({
                                        "kind": "mid_task_mutation",
                                        "seq": mutated,
                                        "trigger_tool": meta["name"],
                                        "target": target_rel,
                                        "after_tool_use_id": cid,
                                    })

                elif ev_type == "result":
                    result_record["num_turns"] = int(ev.get("num_turns") or step)
                    tu = ev.get("usage") or {}
                    if tu:
                        result_record["input_tokens"] = int(tu.get("input_tokens") or 0)
                        result_record["output_tokens"] = int(tu.get("output_tokens") or 0)
                        result_record["cache_read_tokens"] = int(tu.get("cache_read_input_tokens") or 0)
                        result_record["cache_creation_tokens"] = int(tu.get("cache_creation_input_tokens") or 0)
                    if ev.get("is_error"):
                        result_record["runner_error"] = str(ev.get("error") or "execution_error")
        finally:
            timer.cancel()
            stderr_text = proc.stderr.read() if proc.stderr else ""
            proc.wait()

        if timed_out:
            result_record["runner_error"] = "timeout"

        result_record["wall_time_s"] = round(time.monotonic() - t0, 3)
        passed, detail = task.verify(workdir)
        result_record["passed"] = bool(passed)
        result_record["verify_detail"] = detail
        if not passed and stderr_text and not result_record["runner_error"]:
            trace_events.append({"kind": "stderr_tail", "text": stderr_text[-600:]})
    except Exception as exc:
        result_record["wall_time_s"] = round(time.monotonic() - t0, 3)
        result_record["runner_error"] = f"runner_exception: {exc}"
        result_record["verify_detail"] = str(exc)
    finally:
        if result_record["wall_time_s"] == 0.0:
            result_record["wall_time_s"] = round(time.monotonic() - t0, 3)
        tc = result_record["tool_calls"]
        ec = result_record["edit_calls"]
        result_record["failed_edit_rate_pct"] = round((result_record["failed_edits"] / ec * 100.0), 2) if ec else 0.0
        result_record["truncated_output_rate_pct"] = round((result_record["truncated_outputs"] / tc * 100.0), 2) if tc else 0.0
        result_record["total_tokens"] = (
            result_record["input_tokens"]
            + result_record["output_tokens"]
            + result_record["cache_read_tokens"]
            + result_record["cache_creation_tokens"]
        )
        trace_path.parent.mkdir(parents=True, exist_ok=True)
        with trace_path.open("w", encoding="utf-8") as fh:
            for item in trace_events:
                fh.write(json.dumps(item) + "\n")
        shutil.rmtree(temp_root, ignore_errors=True)

    return result_record


def compute_aggregate(
    name: str,
    provider: str,
    model: str,
    binary: Path,
    results: list[dict],
    total_wall_s: float,
) -> dict:
    total = len(results)
    passed = sum(1 for r in results if r["passed"])
    total_calls = sum(r["tool_calls"] for r in results)
    total_edits = sum(r["edit_calls"] for r in results)
    total_failed_edits = sum(r["failed_edits"] for r in results)
    total_trunc = sum(r["truncated_outputs"] for r in results)
    total_in = sum(r["input_tokens"] for r in results)
    total_out = sum(r["output_tokens"] for r in results)
    total_cr = sum(r["cache_read_tokens"] for r in results)
    total_cc = sum(r["cache_creation_tokens"] for r in results)
    total_tok = sum(r["total_tokens"] for r in results)

    by_category: dict[str, dict] = {}
    for cat in sorted({r["category"] for r in results}):
        sub = [r for r in results if r["category"] == cat]
        p = sum(1 for r in sub if r["passed"])
        by_category[cat] = {
            "passed": p,
            "total": len(sub),
            "pass_rate_pct": round(p / len(sub) * 100.0, 1) if sub else 0.0,
        }

    return {
        "name": name,
        "timestamp": datetime.now(timezone.utc).isoformat(),
        "provider": provider,
        "model": model,
        "binary": str(binary),
        "total": total,
        "passed": passed,
        "pass_rate_pct": round(passed / total * 100.0, 2) if total else 0.0,
        "tool_calls_total": total_calls,
        "tool_calls_per_task": round(total_calls / total, 2) if total else 0.0,
        "tool_calls_median": round(statistics.median(r["tool_calls"] for r in results), 2) if results else 0.0,
        "edit_calls_total": total_edits,
        "failed_edits_total": total_failed_edits,
        "failed_edit_rate_pct": round(total_failed_edits / total_edits * 100.0, 2) if total_edits else 0.0,
        "truncated_outputs_total": total_trunc,
        "truncated_output_rate_pct": round(total_trunc / total_calls * 100.0, 2) if total_calls else 0.0,
        "tokens": {
            "input": total_in,
            "output": total_out,
            "cache_read": total_cr,
            "cache_creation": total_cc,
            "total": total_tok,
            "per_task_mean": round(total_tok / total, 1) if total else 0.0,
            "io_only_per_task_mean": round((total_in + total_out) / total, 1) if total else 0.0,
        },
        "wall_time_s": round(total_wall_s, 2),
        "wall_time_per_task_mean_s": round(sum(r["wall_time_s"] for r in results) / total, 2) if total else 0.0,
        "by_category": by_category,
        "tasks": sorted(results, key=lambda r: r["id"]),
    }


def main() -> None:
    parser = argparse.ArgumentParser(description="Run Recodeing 26-task eval")
    parser.add_argument("--name", required=True, help="Run name under eval/runs/")
    parser.add_argument("--binary", default=str(DEFAULT_BIN))
    parser.add_argument("--provider", default="claude-agent")
    parser.add_argument("--model", default="haiku")
    parser.add_argument("--max-requests", type=int, default=8)
    parser.add_argument("--timeout", type=int, default=120)
    parser.add_argument("--concurrency", type=int, default=4)
    parser.add_argument("--filter", default=None, help="Run only tasks matching substring")
    parser.add_argument("--extra-arg", action="append", default=[])
    args = parser.parse_args()

    repos = json.loads(REPOS_JSON.read_text(encoding="utf-8"))
    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"Missing binary: {binary}", file=sys.stderr)
        sys.exit(2)

    run_dir = RUNS_DIR / args.name
    run_dir.mkdir(parents=True, exist_ok=True)
    selected = [t for t in TASKS if not args.filter or args.filter in t.id or args.filter in t.category]
    if not selected:
        print("No tasks matched filter", file=sys.stderr)
        sys.exit(2)

    print(f"Running eval '{args.name}': {len(selected)} tasks (concurrency={args.concurrency}, model={args.provider}/{args.model})")
    t_all = time.monotonic()
    results: list[dict] = []

    with concurrent.futures.ThreadPoolExecutor(max_workers=args.concurrency) as pool:
        futs = {
            pool.submit(
                run_single_task,
                t,
                repos,
                binary,
                run_dir,
                args.provider,
                args.model,
                args.max_requests,
                args.timeout,
                args.extra_arg,
            ): t
            for t in selected
        }
        for fut in concurrent.futures.as_completed(futs):
            rec = fut.result()
            results.append(rec)
            mark = "PASS" if rec["passed"] else "FAIL"
            print(
                f"  [{mark}] {rec['id']} ({rec['category']}): "
                f"calls={rec['tool_calls']} fail_edits={rec['failed_edits']}/{rec['edit_calls']} "
                f"trunc={rec['truncated_outputs']} tok={rec['total_tokens']} {rec['wall_time_s']}s | {rec['verify_detail'][:90]}",
                flush=True,
            )

    total_wall = time.monotonic() - t_all
    summary = compute_aggregate(args.name, args.provider, args.model, binary, results, total_wall)
    summary_path = run_dir / "summary.json"
    summary_path.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")

    print("\n=== EVAL SUMMARY ===")
    print(f"Run: {summary['name']}")
    print(f"Pass rate: {summary['passed']}/{summary['total']} ({summary['pass_rate_pct']}%)")
    print(f"Tool calls/task: {summary['tool_calls_per_task']} (median {summary['tool_calls_median']})")
    print(f"Failed-edit rate: {summary['failed_edits_total']}/{summary['edit_calls_total']} ({summary['failed_edit_rate_pct']}%)")
    print(f"Truncated-output rate: {summary['truncated_outputs_total']}/{summary['tool_calls_total']} ({summary['truncated_output_rate_pct']}%)")
    print(f"Tokens total: {summary['tokens']['total']} (mean/task: {summary['tokens']['per_task_mean']}, i/o mean: {summary['tokens']['io_only_per_task_mean']})")
    print(f"Wall time: {summary['wall_time_s']}s (task mean: {summary['wall_time_per_task_mean_s']}s)")
    print("Categories:", json.dumps(summary["by_category"]))

    analysis = analyze_run(run_dir)
    print("Failure causes:", json.dumps(analysis["causes"]))


if __name__ == "__main__":
    main()

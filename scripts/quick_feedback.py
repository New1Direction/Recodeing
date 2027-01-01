#!/usr/bin/env python3
"""Read the quick checks for HEAD or a specific GitHub Actions run. Never starts a run."""

import argparse
import json
import os
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CONDITIONAL = ("minimum-rust", "lint", "e2e", "release-scripts")
INPUTS = ("changes", "light", *CONDITIONAL)
SUMMARY = "quick-feedback"
WATCHED = (*INPUTS, SUMMARY)
EXIT = {"early_success": 0, "success": 0, "failure": 1, "error": 2, "pending": 3}


def assess(run, page):
    """Only the hosted summary can see the path filter outputs that justify PR skips."""
    if page["total_count"] != len(page["jobs"]):
        raise ValueError("Incomplete jobs page. Inspect the workflow on GitHub.")
    jobs = {}
    for job in page["jobs"]:
        name = job["name"]
        if name not in WATCHED:
            continue
        if (name in jobs or job["run_id"] != run["id"] or job["head_sha"] != run["head_sha"]
                or job["run_attempt"] != run["run_attempt"]):
            raise ValueError(f"Duplicate or mismatched job: {name}")
        jobs[name] = job

    waiting, skipped = [], []
    for name in WATCHED:
        job = jobs.get(name)
        if not job or job["status"] != "completed":
            waiting.append(name)
            continue
        result = job["conclusion"]
        if result == "skipped" and name in CONDITIONAL and run["event"] == "pull_request":
            skipped.append(name)
        elif result != "success":
            return "failure", f"{name} ended with {result}. {job['html_url']}"

    if run["conclusion"] == "cancelled":
        return "failure", "This workflow run was cancelled."
    if waiting and run["status"] == "completed":
        raise ValueError("Run ended without results for " + ", ".join(waiting))
    if not waiting:
        return "success", "GitHub confirmed the quick checks."
    if waiting == [SUMMARY] and SUMMARY in jobs:
        if jobs[SUMMARY]["status"] not in ("queued", "waiting", "pending", "in_progress", "requested"):
            raise ValueError("Unknown quick-feedback status. Inspect the workflow on GitHub.")
        if skipped:
            return "pending", "Waiting for GitHub to verify skips for " + ", ".join(skipped)
        return "early_success", "All six inputs passed. The GitHub summary is still pending."
    return "pending", "Waiting for " + ", ".join(waiting)


def command(deadline, *argv):
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise TimeoutError
    result = subprocess.run(
        argv, cwd=ROOT, stdin=subprocess.DEVNULL, capture_output=True, text=True,
        env=dict(os.environ, GH_PROMPT_DISABLED="1"), timeout=min(remaining, 30),
    )
    if result.returncode:
        raise ValueError(f"{argv[0]} failed. {result.stderr.strip()[:300]}")
    return result.stdout.strip()


def api(deadline, endpoint):
    return json.loads(command(deadline, "gh", "api", "--method", "GET",
                              "repos/{owner}/{repo}/actions/" + endpoint))


def find_run(deadline, run_id, sha):
    if run_id:
        run = api(deadline, f"runs/{run_id}")
        if run["id"] != run_id:
            raise ValueError("Unexpected run ID.")
    else:
        page = api(deadline, f"workflows/ci.yml/runs?head_sha={sha}&per_page=2")
        if page["total_count"] == 0:
            return None
        if page["total_count"] != 1 or len(page["workflow_runs"]) != 1:
            ids = ", ".join(str(r["id"]) for r in page["workflow_runs"])
            raise ValueError(f"Multiple runs for HEAD. Choose one with --run ID ({ids}).")
        run = page["workflow_runs"][0]
    if sha and run["head_sha"] != sha:
        raise ValueError("GitHub returned a different commit.")
    if run["path"] != ".github/workflows/ci.yml" or run["event"] not in ("pull_request", "push", "workflow_dispatch"):
        raise ValueError("Expected a combined-checks run from .github/workflows/ci.yml.")
    return run


def watch(args):
    deadline = time.monotonic() + args.timeout
    run_id = args.run
    info = {}
    previous = None
    try:
        sha = None if run_id else command(deadline, "git", "rev-parse", "--verify", "HEAD")
        while (started := time.monotonic()) < deadline:
            run = find_run(deadline, run_id, sha)
            if run is None:
                info = {"head_sha": sha}
                state, message = "pending", f"No combined-checks run yet for {sha[:12]}."
            else:
                run_id, sha, attempt = run["id"], run["head_sha"], run["run_attempt"]
                info = dict(run_id=run_id, head_sha=sha, attempt=attempt, url=run["html_url"],
                            workflow=run["conclusion"] or run["status"])
                jobs = api(deadline, f"runs/{run_id}/attempts/{attempt}/jobs?per_page=100")
                state, message = assess(run, jobs)
            if state != "pending" or not args.watch:
                return dict(info, status=state, message=message)
            if not args.json and message != previous:
                print(message, file=sys.stderr)
                previous = message
            # Account for the API calls in the five-second interval.
            time.sleep(max(0, min(started + 5, deadline) - time.monotonic()))
    except (TimeoutError, subprocess.TimeoutExpired):
        if time.monotonic() < deadline:
            return dict(info, status="error", message="Request timed out. Check GitHub connectivity.")
    except (OSError, KeyError, TypeError, ValueError) as error:
        return dict(info, status="error", message=str(error))
    return dict(info, status="pending", message=f"No result within {args.timeout}s.")


def main(argv=None):
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="""Examples:
  scripts/quick_feedback.py --watch
  scripts/quick_feedback.py --run 53198156152 --json

Exit codes: 0 quick checks passed, 1 failed or cancelled, 2 unavailable, 3 pending.
This never certifies the full suite. Wait for required checks before merging.""",
    )
    parser.add_argument("--run", type=int, help="GitHub run ID (default: find the run for HEAD)")
    parser.add_argument("--watch", action="store_true", help="check every five seconds until a result")
    parser.add_argument("--timeout", type=int, default=300, help="time limit in seconds (default: 300)")
    parser.add_argument("--json", action="store_true", help="print a single JSON result")
    args = parser.parse_args(argv)
    if args.timeout < 1 or (args.run is not None and args.run < 1):
        parser.error("--run and --timeout must be positive integers")
    result = watch(args)
    state = result["status"]
    if args.json:
        print(json.dumps(result))
    else:
        print(f"Quick checks ({state}): {result['message']}", file=sys.stderr if state == "error" else sys.stdout)
        if "url" in result:
            print(f"Full workflow ({result['workflow']}) for {result['head_sha'][:12]}: {result['url']}")
    return EXIT[state]


if __name__ == "__main__":
    sys.exit(main())

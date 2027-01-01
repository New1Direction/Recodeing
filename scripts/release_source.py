#!/usr/bin/env python3
"""Choose an immutable main-push artifact or build all four targets on the tag.

Only a successful first attempt of release.yml at this exact commit qualifies.
No PR, dispatch, fork or partial rerun can supply anything to a release.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import time
from typing import NamedTuple

WAIT_SECONDS = 55 * 60
ACTIVE = {"requested", "waiting", "pending", "queued", "in_progress"}
MACS = {"dist-macos-aarch64-apple-darwin-adhoc", "dist-macos-x86_64-apple-darwin-adhoc"}


class Choice(NamedTuple):
    reason: str
    run_id: int | None = None
    artifact_id: int | None = None


def api(endpoint: str) -> dict:
    url = f"repos/{os.environ['GITHUB_REPOSITORY']}/actions/{endpoint}"
    return json.loads(subprocess.check_output(["gh", "api", url], timeout=30))


def valid_id(value) -> bool:
    return type(value) is int and value > 0


def choose(get, repository_id: int, sha: str, current_id: int) -> Choice:
    workflow_id = get(f"runs/{current_id}")["workflow_id"]
    if not valid_id(workflow_id) or not re.fullmatch("[a-f0-9]{40}", sha):
        raise RuntimeError("invalid workflow or commit")

    def matches(run):
        return (
            valid_id(run["id"]) and run["id"] != current_id
            and run["workflow_id"] == workflow_id and run["path"] == ".github/workflows/release.yml"
            and run["event"] == "push" and run["head_branch"] == "main" and run["head_sha"] == sha
            and run["repository"]["id"] == repository_id and run["head_repository"]["id"] == repository_id
        )

    data = get(f"workflows/release.yml/runs?event=push&branch=main&head_sha={sha}")
    runs = [run for run in data["workflow_runs"] if matches(run)]
    if not runs:
        return Choice("No matching main push. Building all targets.")
    if len(runs) != 1:
        raise RuntimeError("ambiguous main runs for this commit")

    run = runs[0]
    run_id = run["id"]
    deadline = time.monotonic() + WAIT_SECONDS
    if run["status"] in ACTIVE:
        print(f"Waiting up to 55 minutes for main run {run_id} at {sha}.", flush=True)
    while run["status"] in ACTIVE:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise RuntimeError(f"timed out waiting for main run {run_id}")
        time.sleep(min(45, remaining))
        run = get(f"runs/{run_id}")
        if not matches(run) or run["id"] != run_id:
            raise RuntimeError("main run changed identity while waiting")

    if run["status"] != "completed":
        raise RuntimeError(f"unknown state for main run {run_id}")
    if run["conclusion"] == "cancelled":
        return Choice(f"Main run {run_id} was cancelled. Building all targets.")
    if run["conclusion"] != "success":
        raise RuntimeError(f"main run {run_id} ended with {run['conclusion']}. Inspect it before releasing.")
    if run["run_attempt"] != 1:
        return Choice(f"Main run {run_id} has multiple attempts. Building all targets.")

    artifacts = get(f"runs/{run_id}/artifacts")["artifacts"]
    if not MACS.issubset({a["name"] for a in artifacts if a["expired"] is False}):
        return Choice("Both ad hoc Mac builds are required for reuse. Building all targets.")
    bundles = [a for a in artifacts if a["name"] == "release-files"]
    if not bundles or (len(bundles) == 1 and bundles[0]["expired"] is True):
        return Choice("No retained release bundle. Building all targets.")
    if len(bundles) != 1:
        raise RuntimeError("ambiguous release-files artifact")

    bundle = bundles[0]
    owner = bundle["workflow_run"]
    if not (
        owner["id"] == run_id and owner["head_sha"] == sha and owner["head_branch"] == "main"
        and owner["repository_id"] == owner["head_repository_id"] == repository_id
        and valid_id(bundle["id"]) and bundle["expired"] is False and bundle["size_in_bytes"] > 0
        and re.fullmatch("sha256:[a-f0-9]{64}", bundle["digest"] or "")
    ):
        raise RuntimeError("release-files identity or digest is invalid")
    return Choice(f"Rechecking main run {run_id}, artifact {bundle['id']} at {sha}.", run_id, bundle["id"])


def main() -> None:
    if os.environ["PUBLISH"] != "true":
        choice = Choice("Dry run. Building all targets.")
    elif os.environ["SIGNING_CONFIGURED"] != "false":
        # The Mac jobs must validate the current credentials, including partial configuration.
        choice = Choice("Checking Apple signing on a fresh build.")
    else:
        choice = choose(api, int(os.environ["GITHUB_REPOSITORY_ID"]), os.environ["GITHUB_SHA"],
                        int(os.environ["GITHUB_RUN_ID"]))
    print(choice.reason)
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as handle:
            print(choice.reason, file=handle)
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as handle:
        if choice.run_id is None:
            print("source=build", file=handle)
        else:
            print("source=verified", file=handle)
            print(f"run_id={choice.run_id}", file=handle)
            print(f"artifact_id={choice.artifact_id}", file=handle)


if __name__ == "__main__":
    main()

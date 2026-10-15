#!/usr/bin/env python3
"""Frozen ten-task cohort. Preparation is not an agent attempt or a benchmark success."""
import json
import os
from pathlib import Path
import sys
import time

# Six explicitly synthetic fault fixtures, followed by four real ImOrb defects.
# Each job starts from a clean source snapshot; no prior agent patch is applied.
FIXTURES = [
    ("sum", "export const sum = (xs) => xs.reduce((a, b) => a - b, 0);",
     "expect(sum([3,-2,8])).toBe(9); expect(sum([])).toBe(0);"),
    ("mean", "export const mean = (xs) => xs.reduce((a,b) => a+b, 0);",
     "expect(mean([2,5,11])).toBe(6); expect(mean([-3,1])).toBe(-1); expect(() => mean([])).toThrow(RangeError);"),
    ("median", "export const median = (xs) => xs.sort()[Math.floor(xs.length/2)];",
     "const a=[10,2,3,20]; expect(median(a)).toBe(6.5); expect(a).toEqual([10,2,3,20]); expect(median([8,1,4])).toBe(4); expect(() => median([])).toThrow(RangeError);"),
    ("unique", "export const unique = (xs) => xs.sort();",
     "expect(unique([3,1,3,2,1])).toEqual([3,1,2]); const a=[2,1]; unique(a); expect(a).toEqual([2,1]); expect(unique([])).toEqual([]);"),
    ("chunk", "export const chunk = (xs,n) => [xs.slice(0,n)];",
     "expect(chunk([1,2,3,4,5],2)).toEqual([[1,2],[3,4],[5]]); expect(chunk([],2)).toEqual([]); for(const n of [0,-1,1.5]) expect(() => chunk([1],n)).toThrow(RangeError);"),
    ("slug", "export const slug = (s) => s.toLowerCase().replace(' ','-');",
     "expect(slug('  Hello, WORLD!  ')).toBe('hello-world'); expect(slug('a---b')).toBe('a-b'); expect(slug('!!!')).toBe(''); expect(slug('Version 2')).toBe('version-2');"),
]
IMORB = {
    7: "Reject empty or whitespace-only approved test commands in src/projects.rs Spec.validate, without rejecting a valid command. Add a regression test.",
    8: "Fix src/projects.rs resolve so a registered HTTP URL resolves just like a registered HTTPS URL, even when its identity is a different alias. Preserve unknown-project refusal. Add a regression test.",
    9: "Fix worker/agent_tools.ts execute_command so a failing command before a successful pipeline tail returns a nonzero exit code by default. Keep successful pipelines working. Extend the existing Bun tests; do not mask failures behind pipes.",
    10: "Fix host agent proof in src/main.rs to detect a modified manifest even when its listed files still match: compare manifest bytes to the hash pinned in host.db. Preserve valid proof inspection. Add a Docker-free regression test.",
}


def task(n):
    if not 1 <= n <= 10:
        raise ValueError("task must be 1..10")
    fixture = n <= 6
    goal = (f"Fix {FIXTURES[n-1][0]} in src/math.ts to satisfy the protected tests. Do not modify tests."
            if fixture else IMORB[n])
    return {"task": n, "project": "fixture" if fixture else "self", "goal": goal,
            "max_usd": 0.5, "kind": "synthetic fault fixture" if fixture else "ImOrb defect",
            "verification_quality": "fresh sandbox + protected behavior check + unchanged-base negative control"}


def prepare(n, work, out):
    spec = task(n)
    out.mkdir(parents=True, exist_ok=True)
    (out / "task.json").write_text(json.dumps({**spec, "started_at": time.time(), "github_run": os.getenv("GITHUB_RUN_ID")}, indent=2))
    (work / "goal.txt").write_text(spec["goal"] + " Run the approved tests. No Docker, push or deployment. Do not change acceptance scripts.")
    if n <= 6:
        name, source, checks = FIXTURES[n-1]
        (work / "src/src/math.ts").write_text(source + "\n")
        for filename in ["math.test.ts", "clamp.test.ts"]:
            (work / "src/test" / filename).unlink()
        (work / "src/test/contract.test.ts").write_text(
            'import {test,expect} from "bun:test";\n' + f'import {{{name}}} from "../src/math.ts";\n' +
            f'test("{name} contract", () => {{ {checks} }});\n')
        command = "bun test"
    else:
        command = f"python3 scripts/acceptance/dogfood-check.py {n}"
    (work / "contract.json").write_text(json.dumps({"criteria": [{
        "id": f"task-{n}", "description": spec["goal"], "command": command,
        "expect": "pass", "negative_control": True,
    }]}))


def record(n, out):
    def read(path, default):
        p = out / path
        return json.loads(p.read_text()) if p.exists() else default
    spec = read("task.json", task(n))
    status = read("run/status.json", {})
    usage = read("run/usage-summary.json", {})
    events = read("run/events.json", [])
    interventions = [e for e in events if e["type"] in {
        "steering_queued", "operator_resolved", "approval_decided", "run_resumed", "run_continued", "result_reviewed", "model_retry_authorized"}]
    calls = read("run/tool_calls.json", [])
    model_calls = read("run/model_calls.json", [])
    ledger = {**spec, "state": status.get("state", "SetupFailedOrEvidenceMissing"), "reason": status.get("reason"),
              "usage": usage, "elapsed_seconds": time.time() - spec["started_at"] if "started_at" in spec else None,
              "tool_retries": sum(max(0, c["attempt"]-1) for c in calls),
              "model_retries": sum(c["attempt"] > 1 for c in model_calls),
              "tool_failures": [{"call_id": c["call_id"], "result": c.get("result")} for c in calls
                                if c.get("is_error") or (c.get("result") or {}).get("data", {}).get("exit_code", 0)],
              "human_interventions": interventions, "human_review": "pending",
              "proof": read("run/proof.json", None),
              "execution_environment": {"github_run": os.getenv("GITHUB_RUN_ID"), "sha": os.getenv("GITHUB_SHA")},
              "amp_task_execution_or_repair": None,
              "benchmark_success": False,
              "note": "Completion is not human acceptance. Audit execution provenance, evidence and diff before counting success. Missing usage is unknown, not zero."}
    out.mkdir(parents=True, exist_ok=True)
    (out / "ledger.json").write_text(json.dumps(ledger, indent=2))


if __name__ == "__main__":
    op, n = sys.argv[1], int(sys.argv[2])
    if op == "mode":
        print(task(n)["project"])
    elif op == "prepare":
        prepare(n, Path(sys.argv[3]), Path(sys.argv[4]))
    elif op == "record":
        record(n, Path(sys.argv[3]))
    else:
        raise ValueError("mode | prepare | record")

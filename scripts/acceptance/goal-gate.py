#!/usr/bin/env python3
"""Qualify an existing pair of fresh mathlib orbs; never retry paid work.

The caller owns the disposable home/orbs and their eventual cleanup. This driver
uses the public CLI and the existing host proof verifier, not another verifier.
Live mode requires an approval reference AND successful exact-head GitHub CI.
--scripted accepts only a numeric loopback fixture endpoint and no real key.
"""
import argparse
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import time
from urllib.parse import urlparse


CHECK = "bun -e 'const {clamp}=await import(\"./src/math.ts\"); if(clamp(3,-2,8)!==3||clamp(-9,-2,8)!==-2||clamp(14,-2,8)!==8)throw Error(\"bounds\"); let threw=false;try{clamp(0,4,-1)}catch(e){threw=e instanceof RangeError}if(!threw)throw Error(\"range\");'"
ROOT = Path(__file__).resolve().parents[2]


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "home", "source", "out", "research", "builder"):
        p.add_argument("--" + name, required=True)
    p.add_argument("--approval", help="owner's explicit $0.50 live-goal approval reference")
    p.add_argument("--scripted", action="store_true", help="mechanics only, never live-model qualification")
    args = p.parse_args()
    env = os.environ.copy()
    base = env.get("ORBD_MODEL_BASE_URL", "")
    if args.scripted:
        endpoint = urlparse(base)
        if endpoint.scheme != "http" or not ipaddress.ip_address(endpoint.hostname or "").is_loopback:
            p.error("scripted mode requires a numeric HTTP loopback fixture endpoint")
        if any(env.get(k) for k in ("ANTHROPIC_API_KEY", "OPENROUTER_API_KEY")):
            p.error("scripted mode refuses provider credentials")
    elif not args.approval or base or env.get("ORBD_ALLOW_KEY_TO_CUSTOM_BASE"):
        p.error("live mode needs explicit approval and the standard provider endpoint")
    binary = str(Path(args.binary).resolve())
    home, out = Path(args.home).resolve(), Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=False)  # Retain every attempt; never overwrite a failure.
    env["ORBD_HOME"] = str(home)
    proc = None
    logs = []
    goal = "acceptance-goal"
    created = False
    started = time.monotonic()
    report = {"passed": False, "qualification": "scripted mechanics" if args.scripted else "live provider"}

    def save(name, value):
        (out / name).write_text(json.dumps(value, indent=2) + "\n")

    def run(argv, timeout=60, **kw):
        result = subprocess.run(argv, env=env, cwd=ROOT, capture_output=True, text=True, timeout=timeout, **kw)
        if result.returncode:
            raise RuntimeError(f"{argv}: {result.stderr or result.stdout}")
        return result.stdout

    def cli(*argv):
        return run([binary, "host", *argv])

    def show():
        return json.loads(cli("goal", "show", goal))

    def rows(sql, params=()):
        with sqlite3.connect(f"file:{home / 'host.db'}?mode=ro", uri=True) as db:
            db.row_factory = sqlite3.Row
            return [dict(row) for row in db.execute(sql, params)]

    def calls(run_id):
        return rows("SELECT * FROM model_calls WHERE run_id=? ORDER BY turn,attempt", (run_id,))

    def stop():
        nonlocal proc
        if proc is not None:
            if proc.poll() is None:
                proc.kill()
            proc.wait(timeout=10)
            proc = None

    def supervise(crash=None):
        nonlocal proc
        child_env = dict(env)
        child_env.pop("ORBD_CRASH_AT", None)
        if crash:
            child_env["ORBD_CRASH_AT"] = crash
        log = out / f"agentd-{len(logs) + 1}.log"
        logs.append(log)
        with log.open("w") as f:
            proc = subprocess.Popen([binary, "host", "agentd"], env=child_env, cwd=ROOT, stdout=f, stderr=f)

    def wait(predicate, seconds):
        until = time.monotonic() + seconds
        while time.monotonic() < until:
            value = predicate()
            if value:
                return value
            time.sleep(0.2)
        raise RuntimeError("bounded wait expired; no retry or new budget")

    def completed(run_id):
        state = json.loads(cli("agent", "status", run_id))["state"]
        if state in ("Paused", "Failed", "Cancelled", "AwaitingApproval"):
            raise RuntimeError(f"child {run_id} stopped in {state}; operator review required")
        return state == "Completed"

    def export():
        state = show()
        save("goal.json", state)
        errors = []
        for step in state["steps"]:
            if not step["run_id"]:
                continue
            run_id = step["run_id"]
            dest = out / step["id"]
            dest.mkdir(exist_ok=True)
            run(["python3", "scripts/acceptance/export-evidence.py", str(home / "host.db"), run_id, str(dest)])
            shutil.copytree(home / "agent" / run_id, dest / "files", ignore=shutil.ignore_patterns("engine"), dirs_exist_ok=True)
            try:
                save(f"{step['id']}/proof.json", json.loads(cli("agent", "proof", run_id, "--json")))
            except Exception as error:
                errors.append(str(error))
        if errors:
            raise RuntimeError("; ".join(errors))
        return state

    try:
        # Refuse reuse of a home that has spent, lost, or merely admitted work.
        if rows("SELECT id FROM agent_runs LIMIT 1") or rows("SELECT id FROM goals LIMIT 1"):
            raise RuntimeError("acceptance needs a fresh home with no runs or goals")
        if args.research == args.builder:
            raise RuntimeError("research and build must use distinct orbs")
        if args.scripted and (home / "credentials.env").exists():
            raise RuntimeError("scripted acceptance requires a credential-free home")
        sha = run(["git", "rev-parse", "HEAD"]).strip()
        dirty = run(["git", "status", "--porcelain"]).strip()
        (out / "source.patch").write_text(run(["git", "diff", "HEAD"]))
        save("fingerprint.json", {"source_sha": sha, "dirty": bool(dirty), "binary_sha256": hashlib.sha256(Path(binary).read_bytes()).hexdigest(),
                                  "fixture_sha": run(["git", "--git-dir", args.source, "rev-parse", "HEAD"]).strip(),
                                  "docker": json.loads(run(["docker", "version", "--format", "{{json .}}"])), "approval": args.approval,
                                  "limits": {"goal_usd": 0.50, "research_usd": 0.10, "builder_usd": 0.40, "deadline_secs": 900,
                                             "per_child_turns": 20, "per_child_tools": 80, "per_child_tokens": 50000, "per_child_verifications": 3}})
        if not args.scripted:
            if dirty:
                raise RuntimeError("live acceptance requires a clean committed source")
            ci = json.loads(run(["gh", "run", "list", "--repo", "New1Direction/ImOrb", "--workflow", "ci.yml", "--commit", sha, "--json", "headSha,status,conclusion,url"]))
            save("source-ci.json", ci)
            if not any(r["headSha"] == sha and r["status"] == "completed" and r["conclusion"] == "success" for r in ci):
                raise RuntimeError("successful exact-head source CI required before inference")
            env["CARGO_TARGET_DIR"] = str(ROOT / "target")
            run(["cargo", "build", "--locked"], timeout=600)
            if Path(binary).read_bytes() != (ROOT / "target/debug/orbd").read_bytes():
                raise RuntimeError("supplied binary does not match the exact-head build")
            # Free provider/model/schema preflight, then remove the key before
            # any supervisor, orb tool or agent process is started by this driver.
            env.update(MODE="preflight", OUT=str(out / "preflight"))
            (out / "preflight").mkdir()
            run(["bash", "scripts/acceptance-gate.sh"], timeout=90)
            key = env.pop("ANTHROPIC_API_KEY")
            run([binary, "host", "credential", "set", "ANTHROPIC_API_KEY"], input=key)
            del key
            env.pop("OPENROUTER_API_KEY", None)
            env.update(ORBD_MODEL_PROVIDER="anthropic", ORBD_PRICE_IN_PER_MTOK="1", ORBD_PRICE_OUT_PER_MTOK="5")
        else:
            env["ORBD_MODEL_PROVIDER"] = "openrouter"
        for orb in (args.research, args.builder):
            dest = out / orb
            run(["python3", "scripts/acceptance/workspace-check.py", str(home), orb, args.source, str(dest), "src/math.ts", "test/math.test.ts", "package.json"])
            if cli("exec", orb, "--", "bash", "-c", "git -C /workspace/project status --porcelain").strip():
                raise RuntimeError("fixture workspace is not clean")
            cli("exec", orb, "--", "bash", "-c", "cd /workspace/project && bun test test/math.test.ts")
        model = "claude-haiku-4-5-20251001"
        plan = {"objective": "Inspect arithmetic, then add clamp in an isolated workspace", "acceptance": "Keep arithmetic correct; clamp handles asymmetric bounds and rejects inverted ranges",
                "max_usd": 0.50, "deadline_secs": 900, "steps": [
                    {"id": "inspect", "role": "researcher", "orb": args.research, "model": "m" if args.scripted else model, "max_usd": 0.10,
                     "instruction": "Read src/math.ts and test/math.test.ts. Report the current behavior. Do not edit or run commands; the host runs checks.",
                     "verify": "bun test test/math.test.ts", "proof": {"criteria": [{"id": "original", "description": "Original arithmetic passes", "command": "bun test test/math.test.ts"}]}},
                    {"id": "build", "role": "builder", "orb": args.builder, "model": "scripted/acceptance" if args.scripted else model, "max_usd": 0.40,
                     "depends_on": ["inspect"], "instruction": "Use the checked research result. Add exported clamp(value,min,max), inclusive bounds, RangeError for min > max. Add meaningful tests. Do not change test/math.test.ts. Run bun test and request verification.",
                     "verify": "bun test", "protect": ["test/math.test.ts"], "require": ["src/", "test/"],
                     "proof": {"criteria": [{"id": "clamp", "description": "Asymmetric bounds and inverted range", "command": CHECK, "negative_control": True}]}}]}
        save("plan.json", plan)
        cli("goal", "create", "--id", goal, "--file", str(out / "plan.json"))
        created = True
        cli("goal", "start", goal, "--confirm-spend")
        supervise("goal.after_admission")
        wait(lambda: proc.poll() is not None, 30)
        if "ORBD_CRASH_INJECTED goal.after_admission" not in logs[-1].read_text():
            raise RuntimeError("supervisor stopped without reaching admission crash point")
        stop()
        admitted = show()
        save("admission.json", admitted)
        research = admitted["steps"][0]["run_id"]
        if not research or admitted["steps"][1]["run_id"] or calls(research):
            raise RuntimeError("expected one admitted researcher and zero inference before crash")
        cli("goal", "pause", goal)
        supervise()
        wait(lambda: completed(research), 450)
        boundary = show()
        if boundary["state"] != "Paused" or boundary["steps"][1]["run_id"]:
            raise RuntimeError("builder admitted while scheduling was paused")
        # This is an observed boundary: completed researcher, no builder admitted.
        before = calls(research)
        save("handoff-boundary.json", {"goal": boundary, "research_calls": before})
        stop()
        supervise()
        cli("goal", "start", goal, "--confirm-spend")

        def goal_done():
            state = show()
            if state["state"] in ("Failed", "Blocked", "Cancelled", "Paused"):
                raise RuntimeError(f"goal stopped: {state['state']}: {state['reason']}")
            return state["state"] == "Completed"

        wait(goal_done, max(1, 900 - (time.monotonic() - started)))
        stop()
        state = export()
        if calls(research) != before:
            raise RuntimeError("research journal changed across handoff recovery")
        if len(state["messages"]) != 1 or state["messages"][0]["kind"] != "VerifiedResult" or state["messages"][0]["payload"]["run"] != research:
            raise RuntimeError("expected exactly one hash-bound research result")
        if len(state["steps"]) != 2 or not all(s["state"] == "Completed" and s["evidence_valid_now"] is True for s in state["steps"]):
            raise RuntimeError("both child results must remain independently valid")
        for step in state["steps"]:
            proof = json.loads((out / step["id"] / "proof.json").read_text())
            journal = calls(step["run_id"])
            if not proof.get("passed") or not proof.get("digests_ok") or not journal or any(c["state"] != "Completed" or c["attempt"] != 1 for c in journal):
                raise RuntimeError("failed proof, uncertain inference, or replacement attempt")
        cost = state["usage"]["known_usd"] + state["usage"]["lost_upper_usd"]
        if not 0 < cost <= 0.50:
            raise RuntimeError("goal accounting outside authorized ceiling")
        report.update(passed=True, cost_usd_accounted=cost, research_replayed=False)
    except Exception as error:
        report["error"] = str(error)
    finally:
        stop()
        if created:
            if not report["passed"]:
                # Pause admissions and admitted children; never reset their budget.
                try:
                    cli("goal", "pause", goal)
                    for step in show()["steps"]:
                        if step["run_id"] and json.loads(cli("agent", "status", step["run_id"]))["state"] not in ("Completed", "Failed", "Cancelled"):
                            cli("agent", "pause", step["run_id"])
                except Exception as error:
                    report["pause_error"] = str(error)
            try:
                export()
            except Exception as error:
                report["passed"] = False
                report["export_error"] = str(error)
        report["elapsed_secs"] = round(time.monotonic() - started, 3)
        save("result.json", report)
    print(json.dumps(report, indent=2))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())

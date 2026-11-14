#!/usr/bin/env python3
"""Read-only, offline audit of an exported run; no ImOrb daemon or model calls.

Usage: python3 scripts/acceptance/audit-evidence.py <exported-run-directory>
Checks pinned hashes and accounting, not provider billing or the truth of prose.
Inspect negative-control logs to establish WHY the unchanged code failed.
"""
import hashlib
import json
from decimal import Decimal
from pathlib import Path
import sys

p = Path(sys.argv[1])


def read(name):
    return json.loads((p / name).read_text())


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


events = read("events.json")
calls = read("model_calls.json")
tools = read("tool_calls.json")
status = read("status.json")
usage = read("usage-summary.json")
cost = Decimal(0)
for call in calls:
    require(call["request"]["model"] == "claude-haiku-4-5-20251001", "unpriced model")
    if call["state"] != "Completed":
        continue
    raw = call["response"]["usage"]
    require((raw["prompt_tokens"], raw["completion_tokens"]) == (call["prompt_tokens"], call["completion_tokens"]), "usage mismatch")
    amount = (Decimal(raw["prompt_tokens"]) + 5 * Decimal(raw["completion_tokens"])) / 1_000_000
    require(abs(amount - Decimal(str(call["cost_usd"]))) < Decimal("0.000000001"), "call cost mismatch")
    cost += amount
require(abs(cost - Decimal(str(usage["cost_usd_accounted"]))) < Decimal("0.000000001"), "total cost mismatch")
require(cost + Decimal(str(usage["run_lost_cost_upper_usd"])) <= Decimal(str(usage["run_max_usd"])) + Decimal("0.000000001"), "budget exceeded")
require(read("effects.json") == [], "unexpected external effects")
require(len(tools) == len({t["call_id"] for t in tools}), "duplicate tool ids")
recovery = []
for tool in tools:
    ds = [e for e in events if e["type"] == "tool_dispatched" and e["data"]["call_id"] == tool["call_id"]]
    rs = [e for e in events if e["type"] == "tool_result" and e["data"]["call_id"] == tool["call_id"]]
    require(tool["attempt"] == 1 and len(ds) == len(rs) == 1, "tool replay or missing result; investigate")
    require(ds[0]["data"]["orb_task_id"] == rs[0]["data"]["orb_task_id"], "task identity changed")
    for e in events:
        if e["type"] == "supervisor_attached" and ds[0]["seq"] < e["seq"] < rs[0]["seq"]:
            recovery.append({"tool": tool["name"], "dispatch": ds[0]["seq"], "resume": e["seq"], "result": rs[0]["seq"]})
require(recovery, "no in-flight recovery demonstrated")
checked = []
if status["state"] == "Completed":
    proof = read("proof.json")
    folder = p / "files" / f'proof-{proof["attempt"]}'
    completion = [e for e in events if e["type"] == "run_completed"][-1]
    receipt_path = p / "files/receipt.json"
    require(digest(receipt_path) == completion["data"]["receipt_sha256"], "receipt hash mismatch")
    receipt = json.loads(receipt_path.read_text())
    pinned = [b for b in receipt["proof_bundles"] if b["seq"] == proof["attempt"]][0]
    require(digest(folder / "manifest.json") == pinned["manifest_sha256"] == proof["manifest_sha256"], "manifest hash mismatch")
    manifest = json.loads((folder / "manifest.json").read_text())
    require(manifest["passed"] and pinned["passed"], "proof did not pass")
    for f in manifest["files"]:
        path = (folder / f["path"]).resolve()
        require(path.is_relative_to(folder.resolve()), "proof path escapes bundle")
        require(path.stat().st_size == f["bytes"] and digest(path) == f["sha256"], f'file mismatch: {f["path"]}')
        checked.append(f["path"])
    require(digest(folder / "final.diff") == receipt["diff"]["sha256"], "diff mismatch")
    criteria = json.loads((folder / "criteria.json").read_text())
    require(all(c["ok"] for c in criteria), "failed criterion")
    checks = json.loads((folder / "checks.json").read_text())
    controls = [c for c in checks if c["phase"] == "base"]
    require(controls and all(c["ok"] and c["exit_code"] != 0 for c in controls), "missing negative control")
    require(all(c["ok"] for c in checks), "failed proof check")
print(json.dumps({"run": status["run"], "state": status["state"], "cost_usd_token_accounted": str(cost),
                  "lost_cost_upper_usd": usage["run_lost_cost_upper_usd"], "provider_billed_usd": None,
                  "recovery": recovery, "checked_proof_files": checked,
                  "limitation": "Journal dispatch/results are not an independent worker execution ledger; inspect control logs and workflow provenance."}, indent=2))

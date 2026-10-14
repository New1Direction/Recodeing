#!/usr/bin/env python3
"""Export one agent run's complete journal from host.db as JSON evidence.

Usage: export-evidence.py <host.db> <run-id> <out-dir>

Writes model_calls.json (every request, the provider's raw response and usage,
cost and reservation per call), transcript.json (the conversation), tool_calls.json,
events.json, verifications.json, proof_bundles.json, approvals.json, steering.json, effects.json,
run.json and a usage summary. host.db holds no model credentials (those live
in credentials.env, which is never exported).
"""
import json, sqlite3, sys, os

db, run, out = sys.argv[1], sys.argv[2], sys.argv[3]
os.makedirs(out, exist_ok=True)
c = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
c.row_factory = sqlite3.Row

def rows(sql):
    res = []
    for r in c.execute(sql, (run,)):
        d = {}
        for k in r.keys():
            v = r[k]
            if isinstance(v, str) and v[:1] in "[{":
                try:
                    v = json.loads(v)
                except ValueError:
                    pass
            d[k] = v
        res.append(d)
    return res

def dump(name, data):
    with open(os.path.join(out, name), "w") as f:
        json.dump(data, f, indent=2)

dump("run.json", rows("SELECT * FROM agent_runs WHERE id = ?"))
calls = rows("SELECT * FROM model_calls WHERE run_id = ? ORDER BY turn, attempt")
dump("model_calls.json", calls)
dump("transcript.json", rows("SELECT seq, role, content, tool_calls, tool_call_id, created_at FROM agent_messages WHERE run_id = ? ORDER BY seq"))
dump("tool_calls.json", rows("SELECT * FROM agent_tool_calls WHERE run_id = ? ORDER BY started_at"))
dump("events.json", rows("SELECT seq, at, type, data FROM agent_events WHERE run_id = ? ORDER BY seq"))
dump("verifications.json", rows("SELECT * FROM agent_verifications WHERE run_id = ? ORDER BY seq"))
dump("proof_bundles.json", rows("SELECT * FROM proof_bundles WHERE run_id = ? ORDER BY seq"))
dump("approvals.json", rows("SELECT * FROM agent_approvals WHERE run_id = ?"))
dump("steering.json", rows("SELECT * FROM agent_steering WHERE run_id = ? ORDER BY id"))
dump("effects.json", rows("SELECT * FROM agent_effects WHERE run_id = ?"))

completed = [x for x in calls if x.get("state") == "Completed"]
reported_costs = [(x.get("response") or {}).get("usage", {}).get("cost") for x in completed]
summary = {
    "model_calls": len(calls),
    "completed": sum(1 for x in calls if x.get("state") == "Completed"),
    "lost": sum(1 for x in calls if x.get("state") == "Lost"),
    "failed": sum(1 for x in calls if x.get("state") == "Failed"),
    "prompt_tokens": sum(x.get("prompt_tokens") or 0 for x in calls),
    "completion_tokens": sum(x.get("completion_tokens") or 0 for x in calls),
    "cost_usd_accounted": round(sum(x.get("cost_usd") or 0 for x in calls), 6),
    "cost_usd_reported_by_provider": round(sum(reported_costs), 6) if completed and all(isinstance(x, (int, float)) for x in reported_costs) else None,
    "cost_basis": "provider USD" if completed and all(isinstance(x, (int, float)) for x in reported_costs) else "reported tokens and configured prices (or no completed calls)",
    "provider_generation_ids": [x.get("upstream_id") for x in calls if x.get("upstream_id")],
}
r = rows("SELECT cost_usd, lost_cost_upper_usd, max_usd, turns, max_turns, tool_calls, max_tool_calls FROM agent_runs WHERE id = ?")[0]
summary.update({"run_" + k: v for k, v in r.items()})
dump("usage-summary.json", summary)
print(json.dumps(summary, indent=2))

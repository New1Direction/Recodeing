"""A `harbor` for the runner's tests: it starts nothing and writes what a job would have left behind.

    python3 fake_harbor.py run -c job.json --yes

FAKE_HARBOR_LOG gets one line for each call. FAKE_HARBOR_SAYS is JSON of what the trials are to look
like: `{"<engine>" or "<task>" or "<task>/<engine>": {...}}`, the later ones over the earlier ones.
`{"no_result": true}` is a trial that was cut off, as when the machine goes down.
"""

import json
import os
import sys
import time
from pathlib import Path

ENGINES = {"recodeing_agent:Recodeing": "recode", "solo_agent:RecodeingSolo": "recode-solo"}


def trial(engine: str, task: dict, kwargs: dict, says: dict, model: str = "m/claude") -> dict:
    """A trial's result.json, with the parts that the comparison reads, as Harbor 0.28.0 writes it."""
    known = {"solved": True, "stop": "finished", "cost": 0.5, "seconds": 60, "ran": True, **says}
    at_least = known.get("at_least", known["cost"])
    metadata = {
        "engine": engine,
        "binary_sha256": known.get("binary_sha256", kwargs.get("binary_sha256")),
        "settings": known.get("settings", kwargs.get("settings", {})),
        "exit": 0,
        "stop": known["stop"],
        "requests": known.get("requests", 10),
        "resent": None if engine == "recode" else known.get("resent", 0),
        "calls": known.get("calls", 12),
        "failed_calls": known.get("failed_calls", 1),
        "repeated_calls": 0,
        "edits": 3,
        "failed_edits": known.get("failed_edits", 0),
        "refused_calls": 0,
        "models": known.get("models", ["claude"]),
        "reported_cost_usd": None if engine == "recode" else known["cost"],
        "tokens": {"input": 1000, "output": 500, "cache_read": 9000, "cache_write": 700},
        "list_cost_usd": known["cost"],
        "list_cost_at_least_usd": at_least,
    }
    ended = f"2026-01-01T00:{known['seconds'] // 60:02d}:{known['seconds'] % 60:02d}Z"
    reward = {"rewards": {"reward": 1.0 if known["solved"] else 0.0}}
    exception = known.get("exception")
    return {
        "task_name": task["name"],
        "source": task.get("source"),
        "trial_name": f"{task['name'].split('/')[-1]}__{engine}",
        "task_checksum": known.get("checksum", "c0ffee"),
        "config": {
            "agent": {
                "import_path": next(path for path, name in ENGINES.items() if name == engine),
                "model_name": model,
            }
        },
        "agent_result": {"metadata": metadata} if known["ran"] else None,
        "verifier_result": reward if known.get("graded", known["ran"]) else None,
        "reward_valid": known.get("graded", known["ran"]),
        "exception_info": {"exception_type": exception, "exception_message": "x"}
        if exception
        else None,
        "agent_execution": {"started_at": "2026-01-01T00:00:00Z", "finished_at": ended}
        if known["ran"]
        else None,
    }


def main(argv: list[str]) -> None:
    job = json.loads(Path(argv[argv.index("-c") + 1]).read_text())
    [task] = job["tasks"]
    engines = [ENGINES[agent["import_path"]] for agent in job["agents"]]
    with open(os.environ["FAKE_HARBOR_LOG"], "a") as log:
        log.write(json.dumps({"task": task["name"], "engines": engines, "job": job}) + "\n")
    says = json.loads(os.environ.get("FAKE_HARBOR_SAYS", "{}"))
    for engine, agent in zip(engines, job["agents"]):
        told = {}
        for name in (engine, task["name"], f"{task['name']}/{engine}"):
            told = {**told, **says.get(name, {})}
        time.sleep(told.get("sleep", 0))
        if told.get("no_result"):
            continue
        found = trial(engine, task, agent["kwargs"], told, agent["model_name"])
        folder = Path(job["jobs_dir"]) / job["job_name"] / found["trial_name"]
        folder.mkdir(parents=True)
        (folder / "result.json").write_text(json.dumps(found))


if __name__ == "__main__":
    main(sys.argv[1:])

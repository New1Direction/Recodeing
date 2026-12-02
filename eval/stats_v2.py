from __future__ import annotations

import argparse
import json
import random
from collections import defaultdict
from pathlib import Path


def bootstrap_mean_ci(
    values: list[float],
    n_boot: int = 10000,
    seed: int = 20261201,
) -> tuple[float, float, float]:
    if not values:
        return (0.0, 0.0, 0.0)
    n = len(values)
    mean = sum(values) / n
    if n == 1:
        return (mean, mean, mean)
    rng = random.Random(seed)
    samples = []
    for _ in range(n_boot):
        s = sum(values[rng.randrange(n)] for _ in range(n)) / n
        samples.append(s)
    samples.sort()
    lo = samples[int(0.025 * n_boot)]
    hi = samples[min(n_boot - 1, int(0.975 * n_boot))]
    return (mean, lo, hi)


def paired_bootstrap_delta_ci(
    pairs: list[tuple[float, float]],
    n_boot: int = 10000,
    seed: int = 20261201,
) -> tuple[float, float, float]:
    """pairs = [(candidate, baseline), ...] -> (mean_delta, lo95, hi95)."""
    diffs = [c - b for c, b in pairs]
    return bootstrap_mean_ci(diffs, n_boot=n_boot, seed=seed)


def load_latest_records(jsonl_paths: list[Path]) -> list[dict]:
    latest: dict[tuple[str, str, str, int], dict] = {}
    for p in jsonl_paths:
        if not p.exists():
            continue
        for line in p.read_text(encoding="utf-8", errors="replace").splitlines():
            line = line.strip()
            if not line:
                continue
            try:
                r = json.loads(line)
            except json.JSONDecodeError:
                continue
            key = (r["config"], r["model_alias"], r["task_id"], int(r["run_idx"]))
            latest[key] = r
    return list(latest.values())


def summarize_config(
    rows: list[dict],
    base_rows: list[dict] | None,
) -> dict:
    completed = [r for r in rows if r.get("status") == "completed"]
    if not completed:
        return {
            "n_trials": len(rows),
            "completed": 0,
            "blocked": [r.get("error_taxonomy") for r in rows],
        }

    pass_vals = [100.0 if r["passed"] else 0.0 for r in completed]
    req_vals = [float(r["requests_used"]) for r in completed]
    cap_vals = [100.0 if r["cap_hit"] else 0.0 for r in completed]
    in_vals = [float(r["input_tokens"]) for r in completed]
    cached_vals = [float(r["cached_tokens"]) for r in completed]
    out_vals = [float(r["output_tokens"]) for r in completed]
    tot_vals = [float(r["total_tokens"]) for r in completed]
    wall_vals = [float(r["wall_time_s"]) for r in completed]
    fer_vals = [float(r["failed_edit_rate_pct"]) for r in completed]
    trunc_vals = [float(r["truncated_output_rate_pct"]) for r in completed]

    # pass^k: fraction of distinct tasks that pass on EVERY observed run (when runs >= 1)
    by_task: dict[str, list[dict]] = defaultdict(list)
    for r in completed:
        by_task[r["task_id"]].append(r)
    full_k = sum(1 for rs in by_task.values() if rs and all(x["passed"] for x in rs))
    pass_all_k_pct = (full_k / len(by_task) * 100.0) if by_task else 0.0

    # Pair with baseline on identical (task_id, run_idx)
    delta_pass = None
    delta_tok = None
    delta_wall = None
    if base_rows is not None:
        base_map = {(r["task_id"], int(r["run_idx"])): r for r in base_rows if r.get("status") == "completed"}
        paired_pass = []
        paired_tok = []
        paired_wall = []
        for r in completed:
            b = base_map.get((r["task_id"], int(r["run_idx"])))
            if b is not None:
                paired_pass.append((100.0 if r["passed"] else 0.0, 100.0 if b["passed"] else 0.0))
                paired_tok.append((float(r["total_tokens"]), float(b["total_tokens"])))
                paired_wall.append((float(r["wall_time_s"]), float(b["wall_time_s"])))
        if paired_pass:
            delta_pass = paired_bootstrap_delta_ci(paired_pass)
            delta_tok = paired_bootstrap_delta_ci(paired_tok)
            delta_wall = paired_bootstrap_delta_ci(paired_wall)

    return {
        "n_trials": len(completed),
        "n_tasks": len(by_task),
        "pass_rate_pct": bootstrap_mean_ci(pass_vals),
        "pass_all_runs_pct": round(pass_all_k_pct, 2),
        "delta_pass_pct": delta_pass,
        "delta_total_tokens": delta_tok,
        "delta_wall_s": delta_wall,
        "requests_used": bootstrap_mean_ci(req_vals),
        "cap_hit_pct": bootstrap_mean_ci(cap_vals),
        "input_tokens": bootstrap_mean_ci(in_vals),
        "cached_tokens": bootstrap_mean_ci(cached_vals),
        "output_tokens": bootstrap_mean_ci(out_vals),
        "total_tokens": bootstrap_mean_ci(tot_vals),
        "wall_time_s": bootstrap_mean_ci(wall_vals),
        "failed_edit_rate_pct": bootstrap_mean_ci(fer_vals),
        "truncated_output_rate_pct": bootstrap_mean_ci(trunc_vals),
        "taxonomy_counts": _count_taxonomy(completed),
    }


def _count_taxonomy(rows: list[dict]) -> dict[str, int]:
    counts: dict[str, int] = defaultdict(int)
    for r in rows:
        counts[r.get("error_taxonomy", "unknown")] += 1
    return dict(sorted(counts.items()))


def judge_keep_revert(cand_hard: dict, base_hard: dict, cand_floor: dict | None) -> str:
    dp = cand_hard.get("delta_pass_pct")
    if not dp:
        return "INSUFFICIENT_DATA"
    dt = cand_hard.get("delta_total_tokens")
    dw = cand_hard.get("delta_wall_s")
    floor_regressed = False
    if cand_floor and cand_floor.get("delta_pass_pct"):
        if cand_floor["delta_pass_pct"][1] < -2.0 and cand_floor["delta_pass_pct"][2] < 0.0:
            floor_regressed = True
    if floor_regressed:
        return "REVERT (floor regression)"
    if dp[1] > 0.0:
        return "KEEP (pass_rate CI > 0)"
    sig_tok_red = bool(dt and dt[2] < 0.0)
    sig_lat_red = bool(dw and dw[2] < 0.0)
    if (sig_tok_red or sig_lat_red) and dp[1] >= -2.0:
        return "KEEP (efficiency + non-inferior)"
    return "REVERT"


def collect_flaky_tasks(rows: list[dict]) -> list[dict]:
    grouped: dict[tuple[str, str, str], list[dict]] = defaultdict(list)
    for r in rows:
        if r.get("status") == "completed":
            grouped[(r["model_alias"], r["config"], r["task_id"])].append(r)
    flaky = []
    for (model_alias, config, task_id), rs in sorted(grouped.items()):
        passes = sum(1 for x in rs if x["passed"])
        n = len(rs)
        if 0 < passes < n:
            inconsistent = any(not x.get("grader_consistent", True) for x in rs)
            cause = "grader_nondeterminism" if inconsistent else "agent_variance"
            flaky.append({
                "model": model_alias,
                "config": config,
                "task_id": task_id,
                "suite": rs[0].get("suite", ""),
                "category": rs[0].get("category", ""),
                "passes": passes,
                "runs": n,
                "classification": cause,
                "sample_error": next((x.get("verify_detail", "") for x in rs if not x["passed"]), "")[:180],
            })
    return flaky


def main() -> int:
    parser = argparse.ArgumentParser(description="Compute V2 eval statistics and CIs")
    parser.add_argument("jsonl_files", nargs="+", type=Path)
    parser.add_argument("--baseline-config", default="baseline")
    parser.add_argument("--out-json", type=Path)
    args = parser.parse_args()

    records = load_latest_records(args.jsonl_files)
    models = sorted({r["model_alias"] for r in records})
    report: dict = {"models": {}, "flaky_tasks": collect_flaky_tasks(records)}

    for model_alias in models:
        m_rows = [r for r in records if r["model_alias"] == model_alias]
        configs = sorted({r["config"] for r in m_rows})
        m_out: dict = {"floor": {}, "hard": {}, "all": {}, "verdicts": {}}
        for suite_key, suite_filter in [("floor", lambda r: r["suite"] == "floor"), ("hard", lambda r: r["suite"] == "hard"), ("all", lambda r: True)]:
            s_rows = [r for r in m_rows if suite_filter(r)]
            base_s = [r for r in s_rows if r["config"] == args.baseline_config]
            for cfg in configs:
                c_s = [r for r in s_rows if r["config"] == cfg]
                m_out[suite_key][cfg] = summarize_config(c_s, base_s if cfg != args.baseline_config else None)
        base_hard = m_out["hard"].get(args.baseline_config, {})
        for cfg in configs:
            if cfg == args.baseline_config:
                continue
            m_out["verdicts"][cfg] = judge_keep_revert(
                m_out["hard"].get(cfg, {}),
                base_hard,
                m_out["floor"].get(cfg),
            )
        report["models"][model_alias] = m_out

    text = json.dumps(report, indent=2)
    if args.out_json:
        args.out_json.parent.mkdir(parents=True, exist_ok=True)
        args.out_json.write_text(text + "\n", encoding="utf-8")
    else:
        print(text)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

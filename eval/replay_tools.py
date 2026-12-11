#!/usr/bin/env python3
"""Replay saved Recodeing trials through a Recodeing build, with no model and no cost.

Each saved trial's recorded replies become a recode-mock@v1 script (eval/replay_script.py). The
trial then runs through run_matrix's own trial code, in a fresh copy of the task's repo with the
same setup, mid-task change and grader. Only the model is replaced. The report compares each
call's outcome with the recording, and the replay's numbers with the recorded ones. Failed edits
and cut output are counted by eval/analyze_streams.py's rules, the ones its paired CIs use: a
stale refusal on a task that changes its own file mid-run is right, not a failed edit, and a
page or result limit the model asked for is not a cut.

    python3 eval/replay_tools.py --binary target/debug/recode \
        --run-dir ~/Documents/Projects/recodeing-eval-runs/phase2b-a183964-20261210 \
        --config recode_a183964 --out-dir /tmp/replay

Limits: the replies are fixed, so a replay answers "what would these exact calls get from this
build", not "what would the model do now". Once a call's outcome differs from the recording, the
recorded replies after it no longer follow from what the harness said; the report marks the
first such call. Helper sessions, and applied patches whose dry run was not in the reply just
before, cannot be replayed (the mock has no other way to learn a new review ID). Token counts
of a replay are the mock's, not a model's: they are not reported. Replay through a release build,
as the eval runs do: in a slow build, tools with a time limit (search stops at 20 seconds) hit it
where the recording did not, and the result changes without an error. Only the cut count shows
that, so the report counts trials whose cuts differ.
"""

from __future__ import annotations

import argparse
import json
import shlex
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT_DIR = Path(__file__).resolve().parent.parent
if str(ROOT_DIR) not in sys.path:
    sys.path.insert(0, str(ROOT_DIR))

from eval.analyze_streams import MID_RUN_CHANGE_TASKS, read_stream  # noqa: E402
from eval.analyze_streams import summarize as summarize_calls  # noqa: E402
from eval.analyze_streams import tool_calls as stream_calls  # noqa: E402
from eval.replay_script import mock_script_from_stream, tool_results  # noqa: E402
from eval.run_matrix import REPOS_FILE, ConfigSpec, cli_version_of, execute_one_trial  # noqa: E402
from eval.tasks import TASKS, TaskSpec  # noqa: E402
from eval.tasks_hard import TASKS_HARD  # noqa: E402

Results = list[tuple[str, bool | None, int]]
KEPT_FIELDS = ("passed", "runner_error", "verify_detail")
COUNT_FIELDS = ("tool_calls", "edit_calls", "failed_edits", "expected_stale", "cuts")


def compare_results(before: Results, after: Results) -> dict:
    """How the replay's call outcomes differ from the recording's, call by call.

    `misaligned_at`: the first call that is not the same tool (or is missing), or None.
    `first_change`: the first aligned call whose outcome (error or not) changed, or None.
    """
    aligned = min(len(before), len(after))
    misaligned_at = next((i for i in range(aligned) if before[i][0] != after[i][0]), None)
    if misaligned_at is None and len(before) != len(after):
        misaligned_at = aligned
    pairs = list(zip(before, after))[: aligned if misaligned_at is None else misaligned_at]
    known = [(b[1], a[1]) for b, a in pairs if b[1] is not None and a[1] is not None]
    return {
        "error_to_ok": sum(1 for b, a in known if b and not a),
        "ok_to_error": sum(1 for b, a in known if a and not b),
        "first_change": next((i for i, (b, a) in enumerate(pairs) if b[1] != a[1]), None),
        "misaligned_at": misaligned_at,
        "chars_before": sum(r[2] for r in before),
        "chars_after": sum(r[2] for r in after),
    }


def stream_counts(path: Path, task_id: str) -> dict:
    """A Recodeing stream's calls, edits, failed edits, right stale refusals and harness cuts.

    `expected_stale`: failed edits that refused a stale file on a task that changes that file
    mid-run, which is the right answer there.
    """
    changes_file = task_id in MID_RUN_CHANGE_TASKS
    summary = summarize_calls("recode", list(stream_calls(read_stream(path))), changes_files_mid_run=changes_file)
    return {
        "tool_calls": summary["tool_calls"],
        "edit_calls": summary["edit_calls"],
        "failed_edits": summary["failed_edits"],
        "expected_stale": summary["causes"].get("stale_file", 0) if changes_file else 0,
        "cuts": summary["cut_by_harness"],
    }


def _pct(part: int, whole: int) -> float | None:
    return round(100 * part / whole, 2) if whole else None


def summarize(rows: list[dict]) -> dict:
    """Pass count, and pooled failed-edit and cut rates over the trials whose counts are known.

    Right stale refusals are left out of both the failed edits and the edits.
    """
    known = [r for r in rows if all(r.get(k) is not None for k in COUNT_FIELDS)]
    failed = sum(r["failed_edits"] - r["expected_stale"] for r in known)
    edits = sum(r["edit_calls"] - r["expected_stale"] for r in known)
    return {
        "trials": len(rows),
        "passed": sum(1 for r in rows if r.get("passed")),
        "unknown": len(rows) - len(known),
        "failed_edits": failed,
        "failed_edit_pct": _pct(failed, edits),
        "cut_pct": _pct(sum(r["cuts"] for r in known), sum(r["tool_calls"] for r in known)),
    }


def _saved_trials(run_dir: Path, config: str, wanted: set[str]) -> list[tuple[dict, Path]]:
    rows = [json.loads(raw) for raw in (run_dir / "trials.jsonl").read_text(encoding="utf-8").splitlines() if raw.strip()]
    chosen = []
    for row in rows:
        if row.get("config") != config or row.get("status") != "completed":
            continue
        if wanted and row["task_id"] not in wanted:
            continue
        stream = run_dir / "streams" / f"{config}__{row['model_alias']}__{row['task_id']}__r{row['run_idx']}.jsonl"
        chosen.append((row, stream))
    return chosen


def _replay_one(args: argparse.Namespace, tasks: dict[str, tuple[str, TaskSpec]], row: dict, stream: Path) -> dict:
    suite, task = tasks[row["task_id"]]
    cfg = ConfigSpec(
        name="replay",
        kind="recode",
        target=args.binary,
        extra_args=tuple(shlex.split(args.recode_args)),
        replay_stream=str(stream),
    )
    out_streams = Path(args.out_dir) / "streams"
    replay = execute_one_trial(
        cfg, args.cli_version, row["model_alias"], task, suite, row["run_idx"],
        args.repos, args.max_requests, args.timeout, streams_dir=out_streams,
    )
    lines = stream.read_text(encoding="utf-8").splitlines()
    _, script = mock_script_from_stream(lines, Path("/replay") / task.repo)
    new_stream = out_streams / f"replay__{row['model_alias']}__{task.id}__r{row['run_idx']}.jsonl"
    diff = compare_results(tool_results(lines), tool_results(new_stream.read_text(encoding="utf-8").splitlines()))
    return {
        "task_id": task.id,
        "run_idx": row["run_idx"],
        "recorded": {**{k: row.get(k) for k in KEPT_FIELDS}, **stream_counts(stream, task.id)},
        "replay": {**{k: replay.get(k) for k in KEPT_FIELDS}, **stream_counts(new_stream, task.id)},
        "diff": diff,
        "script": script,
    }


def _check_streams(trials: list[tuple[dict, Path]], tasks: dict[str, tuple[str, TaskSpec]]) -> list[str]:
    """Why each unreplayable trial cannot be replayed; checked before any trial runs."""
    problems = []
    for row, stream in trials:
        name = f"{row['task_id']} r{row['run_idx']}"
        if row["task_id"] not in tasks:
            problems.append(f"{name}: task is no longer in the suite")
        elif not stream.exists():
            problems.append(f"{name}: no saved stream at {stream}")
        else:
            try:
                mock_script_from_stream(stream.read_text(encoding="utf-8").splitlines(), Path("/replay") / tasks[row["task_id"]][1].repo)
            except ValueError as error:
                problems.append(f"{name}: {error}")
    return problems


def _report(records: list[dict]) -> None:
    before = summarize([r["recorded"] for r in records])
    after = summarize([r["replay"] for r in records])
    print(f"{'':24s} {'recorded':>10s} {'replay':>10s}")
    for key in ("trials", "passed", "unknown", "failed_edits", "failed_edit_pct", "cut_pct"):
        print(f"{key:24s} {str(before[key]):>10s} {str(after[key]):>10s}")
    chars = [(r["diff"]["chars_before"], r["diff"]["chars_after"]) for r in records]
    print(f"{'tool output chars':24s} {sum(b for b, _ in chars):>10d} {sum(a for _, a in chars):>10d}")
    print(f"calls ok->error {sum(r['diff']['ok_to_error'] for r in records)}, error->ok {sum(r['diff']['error_to_ok'] for r in records)}")
    print(f"trials with a changed outcome {sum(1 for r in records if r['diff']['first_change'] is not None)}, "
          f"misaligned {sum(1 for r in records if r['diff']['misaligned_at'] is not None)}, "
          f"runner errors {sum(1 for r in records if r['replay']['runner_error'])}, "
          f"pass changed {sum(1 for r in records if bool(r['recorded']['passed']) != bool(r['replay']['passed']))}, "
          f"cuts changed {sum(1 for r in records if r['recorded']['cuts'] != r['replay']['cuts'])}")
    print(f"calls the mock cannot replay: stale review IDs {sum(r['script']['review_ids_stale'] for r in records)}, "
          f"scratch file calls {sum(r['script']['scratch_file_calls'] for r in records)}")


def main() -> int:
    parser = argparse.ArgumentParser(description="Replay saved Recodeing trials through a build, with no model")
    parser.add_argument("--binary", required=True, help="The recode build to replay through")
    parser.add_argument("--run-dir", required=True, help="A run folder with trials.jsonl and streams/")
    parser.add_argument("--config", required=True, help="The recorded arm to replay, e.g. recode_a183964")
    parser.add_argument("--out-dir", required=True, help="Where replay.jsonl and the replay streams go")
    parser.add_argument("--tasks", default="", help="Optional comma-separated task ID filter")
    parser.add_argument("--recode-args", default="", help="Extra recode flags, split like a shell")
    parser.add_argument("--max-requests", type=int, default=60)
    parser.add_argument("--timeout", type=int, default=360)
    parser.add_argument("--concurrency", type=int, default=4)
    args = parser.parse_args()
    args.binary = str(Path(args.binary).resolve())
    args.repos = json.loads(REPOS_FILE.read_text(encoding="utf-8"))
    args.cli_version = cli_version_of(args.binary)
    tasks = {t.id: ("floor", t) for t in TASKS} | {t.id: ("hard", t) for t in TASKS_HARD}
    wanted = {x.strip() for x in args.tasks.split(",") if x.strip()}
    trials = _saved_trials(Path(args.run_dir), args.config, wanted)
    problems = _check_streams(trials, tasks)
    if problems:
        print("These trials cannot be replayed:\n  " + "\n  ".join(problems), file=sys.stderr)
        return 2
    if not trials:
        print(f"No completed trials of '{args.config}' in {args.run_dir}", file=sys.stderr)
        return 2
    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    with ThreadPoolExecutor(max_workers=args.concurrency) as pool:
        records = list(pool.map(lambda t: _replay_one(args, tasks, *t), trials))
    with (out_dir / "replay.jsonl").open("w", encoding="utf-8") as out:
        for record in records:
            out.write(json.dumps(record) + "\n")
    _report(records)
    return 0


if __name__ == "__main__":
    sys.exit(main())

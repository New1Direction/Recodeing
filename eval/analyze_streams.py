#!/usr/bin/env python3
"""Failed edits by cause, and truncation, counted from the raw event streams of a matrix run.

`eval/run_matrix.py --streams-dir DIR` keeps each trial's stream. This reads them, pairs every
tool result with the call that asked for it, and reports, for each config:

- edit calls, failed edits and their causes, named the same way for every harness;
- `runner_truncated`: truncation as the runner counts it, which differs by harness (any paging
  or cut note for Recodeing, the word "truncated" anywhere for Claude Code), kept so results
  stay comparable with earlier runs;
- `cut_by_harness`: only output the harness cut on its own. A page the model asked for, such as
  a `read_file` with a `limit` that returned that many lines, is not a cut.

Each trial's rates are paired with the baseline config's trial of the same task and run, and the
mean difference gets a 95% CI from eval/stats_v2.py, as pass rate, tokens and wall time do there.

Usage: python3 eval/analyze_streams.py RUN_DIR --baseline CONFIG
(reads RUN_DIR/trials.jsonl and RUN_DIR/streams/, as `run_matrix.py --streams-dir` names them)

# Limits

- A cause comes from the refusal text a harness prints. Text no rule knows is `other`, never
  dropped, so the causes always add up to the failed edits.
- Claude Code's cuts are the lines its own source lists as cut markers, plus a `Read` whose
  `numLines` falls short of both the lines left and the `limit` asked. A long line Claude Code
  shortens inside a `Read` leaves no marker and is not counted; Recodeing marks it and is.
- A rate with nothing to count (no edit calls, no tool calls) is unknown, not zero.
"""

from __future__ import annotations

import json
import re
import sys
from collections import Counter
from collections.abc import Iterable, Iterator
from dataclasses import dataclass, field
from pathlib import Path

EVAL_DIR = Path(__file__).resolve().parent
ROOT_DIR = EVAL_DIR.parent
for _path in (str(ROOT_DIR), str(EVAL_DIR)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

from eval.run_eval import EDIT_TOOLS, TRUNCATION_MARKERS  # noqa: E402
from eval.run_matrix import ConfigSpec, stream_log_path  # noqa: E402
from eval.stats_v2 import bootstrap_mean_ci, load_latest_records, paired_bootstrap_delta_ci  # noqa: E402
from eval.tasks_hard import TASKS_HARD  # noqa: E402

# The hard suite's rollback tasks change the file being edited while the agent works, so a stale
# refusal there is right. The floor suite's stale_unrelated_* tasks change other text, where it is
# not, so they are left out.
MID_RUN_CHANGE_TASKS = frozenset(t.id for t in TASKS_HARD if t.mid_task_mutation_path)

CLAUDE_CODE_EDIT_TOOLS = frozenset({"Edit", "Write", "MultiEdit", "NotebookEdit"})

# Ordered: the first cause whose phrase appears in the refusal names it.
EDIT_FAILURE_CAUSES: tuple[tuple[str, tuple[str, ...]], ...] = (
    ("not_read_first", ("before editing or overwriting", "has not been read yet", "requires prior read_file hash", "before patching it directly", "with read_file before patching, then")),
    ("stale_file", ("changed before apply", "modified since read", "changed externally")),
    ("direct_patch_file_cap", ("only supports up to 2 non-delete",)),
    ("stale_review_id", ("review_id is unknown", "review_id must be")),
    ("no_op_replacement", ("must differ", "no changes to make")),
    ("ambiguous_match", ("matched more than one place", "matches of the string to replace")),
    ("text_not_found", ("did not match", "string to replace not found")),
    ("overlapping_edits", ("overlap",)),
    ("path_outside_project", ("outside the project", "parent traversal")),
    ("credential_refused", ("credential-like",)),
    ("malformed_input", ("unexpected patch input field", "__unparsedtoolinput", "invalid input", "was not valid json", "must be a json object")),
    ("file_missing", ("does not exist", "no such file")),
    ("size_or_count_limit", ("at most", "between ", "too large", "exceeds")),
)

READ_PAGE = re.compile(r"\[Showing lines (\d+)-(\d+) of \d+ total\. Continue with offset=\d+\.\]")
PAGE_MARKER = "Continue with offset="
CUT_MARKERS = tuple(m for m in TRUNCATION_MARKERS if m != PAGE_MARKER)
ASKED_SEARCH_STOP = "[search stopped at the result limit"

# The lines Claude Code itself prints where it cut a tool's output, as its own source lists them
# (2.1.341): output kept in a file, a cut middle, a refused oversize result.
CLAUDE_CODE_CUT_LINE = re.compile(
    r"^(?:<persisted-output>|<truncated-output>|Output too large.*|\(output truncated[^)\n]*\)"
    r"|[.\u2026 \t]*\[[^\]\n]{0,99}truncated[^\]\n]{0,99}\][. \t]*"
    r"|Error: result \(.* exceeds maximum allowed tokens.*)$",
    re.MULTILINE,
)
CLAUDE_CODE_CUT_PHRASES = ("exceeds maximum allowed tokens", "(Results are truncated")


@dataclass(frozen=True)
class Call:
    """One tool call and the result it got."""

    name: str
    args: dict
    content: str
    is_error: bool
    meta: dict = field(default_factory=dict)


def _text(content: object) -> str:
    if isinstance(content, list):
        return "\n".join(p.get("text", "") for p in content if isinstance(p, dict))
    if isinstance(content, str):
        return content
    return json.dumps(content)


def tool_calls(events: Iterable[dict]) -> Iterator[Call]:
    """Every tool result in `events`, with the name and arguments of the call it answers."""
    asked: dict[str, tuple[str, dict]] = {}
    for event in events:
        message = event.get("message") or {}
        for block in message.get("content") or []:
            if not isinstance(block, dict):
                continue
            if block.get("type") == "tool_use":
                asked[block.get("id", "")] = (block.get("name", ""), block.get("input") or {})
            elif block.get("type") == "tool_result":
                name, args = asked.pop(block.get("tool_use_id", ""), ((event.get("tool") or {}).get("name", ""), {}))
                meta = event.get("tool_use_result")
                yield Call(
                    name=name,
                    args=args if isinstance(args, dict) else {},
                    content=_text(block.get("content", "")),
                    is_error=bool(block.get("is_error")),
                    meta=meta if isinstance(meta, dict) else {},
                )


def is_edit(harness: str, name: str) -> bool:
    return name in (CLAUDE_CODE_EDIT_TOOLS if harness == "claude_code" else EDIT_TOOLS)


def edit_failure_cause(harness: str, text: str) -> str:
    """The cause of a refused edit, from its text; `other` when no rule knows it."""
    del harness  # Both harnesses' phrases are in one table; the name is kept for callers.
    low = text.lower()
    for cause, phrases in EDIT_FAILURE_CAUSES:
        if any(phrase.lower() in low for phrase in phrases):
            return cause
    return "other"


def runner_truncated(harness: str, call: Call) -> bool:
    """Truncation as eval/run_matrix.py counts it for `harness`."""
    if harness == "claude_code":
        return "truncated" in call.content.lower()
    return any(marker in call.content for marker in TRUNCATION_MARKERS)


def _short_of_what_was_asked(shown: int, left: int, limit: object) -> bool:
    """A read showed fewer lines than were left in the file and than the model asked for."""
    if shown >= left:
        return False
    return not (isinstance(limit, int) and shown >= limit)


def _claude_code_cut(call: Call) -> bool:
    # A JSON result keeps its line breaks escaped; the cut marker sits on a line of its own.
    unescaped = call.content.replace("\\n", "\n")
    if CLAUDE_CODE_CUT_LINE.search(unescaped) or any(p in call.content for p in CLAUDE_CODE_CUT_PHRASES):
        return True
    read = call.meta.get("file") if call.name == "Read" else None
    if not isinstance(read, dict) or not all(isinstance(read.get(k), int) for k in ("numLines", "startLine", "totalLines")):
        return False
    left = read["totalLines"] - read["startLine"] + 1
    return _short_of_what_was_asked(read["numLines"], left, call.args.get("limit"))


def cut_by_harness(harness: str, call: Call) -> bool:
    """Whether the harness cut this result on its own, not a page or limit the model asked for."""
    if harness == "claude_code":
        return _claude_code_cut(call)
    content = call.content
    if isinstance(call.args.get("max_results"), int):
        # A search that stopped at the max_results the model set stopped where it asked.
        content = content.replace(ASKED_SEARCH_STOP, "")
    if any(marker in content for marker in CUT_MARKERS):
        return True
    page = READ_PAGE.search(call.content)
    if page is None:
        return False
    shown = int(page.group(2)) - int(page.group(1)) + 1
    # The page note means lines were left after it, so any page short of the limit was cut.
    return _short_of_what_was_asked(shown, shown + 1, call.args.get("limit"))


def _pct(part: int | None, whole: int) -> float | None:
    if part is None or whole == 0:
        return None
    return round(100.0 * part / whole, 2)


def summarize(harness: str, calls: list[Call], changes_files_mid_run: bool = False) -> dict:
    """Edit and truncation counts and rates for one config's calls. On a task that changes its own
    files mid-run, refusing a stale edit is the right answer, so a second rate leaves those out."""
    edits = [c for c in calls if is_edit(harness, c.name)]
    failed = [c for c in edits if c.is_error]
    outside = [c for c in failed if changes_files_mid_run and edit_failure_cause(harness, c.content) == "stale_file"]
    cut_count = sum(1 for c in calls if cut_by_harness(harness, c))
    runner_count = sum(1 for c in calls if runner_truncated(harness, c))
    return {
        "tool_calls": len(calls),
        "edit_calls": len(edits),
        "failed_edits": len(failed),
        "failed_edit_pct": _pct(len(failed), len(edits)),
        "failed_edit_excl_outside_change_pct": _pct(len(failed) - len(outside), len(edits) - len(outside)),
        "causes": dict(Counter(edit_failure_cause(harness, c.content) for c in failed)),
        "runner_truncated": runner_count,
        "runner_truncated_pct": _pct(runner_count, len(calls)),
        "cut_by_harness": cut_count,
        "cut_by_harness_pct": _pct(cut_count, len(calls)),
    }


def read_stream(path: Path) -> list[dict]:
    events = []
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        line = line.strip()
        if line.startswith("{"):
            try:
                events.append(json.loads(line))
            except json.JSONDecodeError:
                continue
    return events


# Per-trial values compared between configs: the runner's own fields, then the stream counts.
PAIRED_KEYS = (
    "pass_pct",
    "failed_edit_rate_pct",
    "stream_failed_edit_pct",
    "stream_failed_edit_excl_outside_change_pct",
    "truncated_output_rate_pct",
    "cut_by_harness_pct",
    "total_tokens",
    "wall_time_s",
)


def paired_delta(rows: list[dict], candidate: str, baseline: str, key: str) -> dict | None:
    """Mean candidate-minus-baseline difference of `key` with its 95% CI, over trials paired on
    model, task and run where both observed it; None when no pair did. Unknown is not zero."""
    base = {(r["model_alias"], r["task_id"], int(r["run_idx"])): r for r in rows if r["config"] == baseline}
    pairs = []
    for r in rows:
        if r["config"] != candidate:
            continue
        b = base.get((r["model_alias"], r["task_id"], int(r["run_idx"])))
        if b is not None and r.get(key) is not None and b.get(key) is not None:
            pairs.append((float(r[key]), float(b[key])))
    if not pairs:
        return None
    mean, lo, hi = paired_bootstrap_delta_ci(pairs)
    return {"mean": round(mean, 2), "lo95": round(lo, 2), "hi95": round(hi, 2), "n_pairs": len(pairs)}


def trial_rows(run_dir: Path) -> tuple[list[dict], dict[str, Counter]]:
    """One row per completed trial with its runner fields and stream counts, and each config's
    failed-edit causes added up. A trial whose stream is missing keeps its runner fields only."""
    rows: list[dict] = []
    causes: dict[str, Counter] = {}
    for record in load_latest_records([run_dir / "trials.jsonl"]):
        if record.get("status") != "completed":
            continue
        cfg = ConfigSpec(name=record["config"], kind=record["backend"], target="")
        stream = stream_log_path(run_dir / "streams", cfg, record["model_alias"], _TaskId(record["task_id"]), int(record["run_idx"]))
        row = dict(record, pass_pct=100.0 if record.get("passed") else 0.0)
        if stream is not None and stream.exists():
            summary = summarize(
                record["backend"],
                list(tool_calls(read_stream(stream))),
                changes_files_mid_run=record["task_id"] in MID_RUN_CHANGE_TASKS,
            )
            row.update(
                stream_failed_edit_pct=summary["failed_edit_pct"],
                stream_failed_edit_excl_outside_change_pct=summary["failed_edit_excl_outside_change_pct"],
                cut_by_harness_pct=summary["cut_by_harness_pct"],
                stream_edit_calls=summary["edit_calls"],
                stream_failed_edits=summary["failed_edits"],
                stream_cuts=summary["cut_by_harness"],
                stream_tool_calls=summary["tool_calls"],
            )
            causes.setdefault(record["config"], Counter()).update(summary["causes"])
        rows.append(row)
    return rows, causes


@dataclass(frozen=True)
class _TaskId:
    """The one TaskSpec field stream_log_path reads."""

    id: str


def report(run_dir: Path, baseline: str) -> dict:
    rows, causes = trial_rows(run_dir)
    out: dict = {"baseline": baseline, "configs": {}}
    for config in sorted({r["config"] for r in rows}):
        mine = [r for r in rows if r["config"] == config]
        means = {}
        for key in PAIRED_KEYS:
            known = [float(r[key]) for r in mine if r.get(key) is not None]
            means[key] = [round(v, 2) for v in bootstrap_mean_ci(known)] + [len(known)] if known else None
        totals = {k: sum(r.get(k) or 0 for r in mine) for k in ("stream_edit_calls", "stream_failed_edits", "stream_cuts", "stream_tool_calls")}
        out["configs"][config] = {
            "trials": len(mine),
            "mean_ci95_n": means,
            "totals": totals,
            "causes": dict(causes.get(config, Counter()).most_common()),
            "vs_baseline": None if config == baseline else {key: paired_delta(rows, config, baseline, key) for key in PAIRED_KEYS},
        }
    return out


def main(argv: list[str]) -> int:
    if len(argv) != 4 or argv[2] != "--baseline":
        print("usage: analyze_streams.py RUN_DIR --baseline CONFIG", file=sys.stderr)
        return 2
    print(json.dumps(report(Path(argv[1]), argv[3]), indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))

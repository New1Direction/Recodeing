#!/usr/bin/env python3
"""Prove each eval grader before its numbers are trusted.

For each chosen task, this prepares the workdir exactly as a trial does
(`run_matrix.prepare_trial_workdir`), then:

1. runs `verify` on the task as set up. It must fail; otherwise doing nothing passes the task.
2. for a task with a mid-task change, applies the change as the runner does (once) and runs
   `verify` again. It must still fail.
3. applies the task's reference solution (`TaskSpec.reference`) and runs `verify` twice, as the
   runner does. Both runs must pass.

It also checks each workdir for anything that would show the agent its grader: eval/ or
RESULTS*.md in a copy of the Recodeing repo, a symlink that leads out of the workdir, or a .git
that borrows objects from, or names as a remote, a local repository.

Each workdir is deleted as soon as its task is checked. Before each Rust task the free space in
the home volume is read; once it is under --min-free-gib, that task and every later Rust task
are reported as not run.

Usage:
  python3 eval/check_graders.py                          # all tasks
  python3 eval/check_graders.py --tasks ID[,ID...]       # chosen task ids
  python3 eval/check_graders.py --category CAT[,CAT...]  # chosen categories
  python3 eval/check_graders.py --suite floor|hard

Exit status: 0 when every chosen grader is proven, 1 when any is broken, 2 when none is broken
but some are unchecked (no reference) or not run.

Limits: a passing check shows the grader accepts one correct solution and rejects the untouched
task. It does not show the grader rejects every wrong solution, or accepts every correct one.
The mid-task change is applied once, at the start; a trial may apply it a second time after a
patch preview. Upstream repos must already be in the cache eval/setup_repos.py fills; the check
stops if one is missing, dirty, or at another commit than eval/repos.json pins. Nothing here
calls a model or the network.
"""

from __future__ import annotations

import argparse
import functools
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable, Iterable, Sequence
from dataclasses import dataclass
from pathlib import Path

ROOT_DIR = Path(__file__).resolve().parent.parent
EVAL_DIR = ROOT_DIR / "eval"
# run_matrix imports eval.run_eval, which imports its neighbours as top-level modules.
for _path in (str(ROOT_DIR), str(EVAL_DIR)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

from eval.run_matrix import REPOS_FILE, prepare_trial_workdir  # noqa: E402
from eval.tasks import TASKS, TaskSpec  # noqa: E402
from eval.tasks_hard import TASKS_HARD  # noqa: E402

OK = "ok"
PASSES_WITHOUT_WORK = "passes without the work"
REFERENCE_FAILS = "reference fails"
SETUP_FAILS = "setup fails"
LEAKS_GRADER = "workdir shows the grader"
UNCHECKED = "unchecked"
NOT_RUN = "not run"
BROKEN = frozenset({PASSES_WITHOUT_WORK, REFERENCE_FAILS, SETUP_FAILS, LEAKS_GRADER})

RUST_REPOS = frozenset({"recodeing"})
GIB = 1024**3
DEFAULT_MIN_FREE_GIB = 9
DETAIL_CHARS = 300
LOCAL_URL_PREFIXES = ("/", "./", "../", "~", "file:")

Prepare = Callable[[TaskSpec, str, Path], Path]


@dataclass(frozen=True)
class GraderCheck:
    task_id: str
    suite: str
    category: str
    result: str
    without_work: str = "-"
    with_reference: str = "-"
    isolation: str = "-"
    detail: str = ""

    @property
    def is_proven(self) -> bool:
        return self.result == OK

    @property
    def is_broken(self) -> bool:
        return self.result in BROKEN


def _short(text: str) -> str:
    text = " ".join(str(text).split())
    return text if len(text) <= DETAIL_CHARS else text[: DETAIL_CHARS - 3] + "..."


def _error(exc: BaseException) -> str:
    return _short(f"{type(exc).__name__}: {exc}")


def run_verify(task: TaskSpec, workdir: Path) -> tuple[bool, str]:
    """Run the grader as a trial does. An exception fails the trial there, so it fails here."""
    try:
        passed, detail = task.verify(workdir)
    except subprocess.TimeoutExpired as exc:
        return False, f"verifier timed out after {exc.timeout} s"
    except Exception as exc:  # run_matrix records any other grader exception as a failed trial.
        return False, f"verify raised {_error(exc)}"
    return bool(passed), _short(detail)


def _symlinks_out(workdir: Path) -> list[str]:
    root = workdir.resolve()
    found = []
    # os.walk does not enter symlinked directories, but lists them, so every link is seen once.
    for dirpath, dirnames, filenames in os.walk(workdir):
        for name in (*dirnames, *filenames):
            path = Path(dirpath) / name
            if path.is_symlink() and not Path(os.path.realpath(path)).is_relative_to(root):
                found.append(f"symlink {path.relative_to(workdir)} leads out of the workdir")
    return found


def _git_problems(git_dir: Path) -> list[str]:
    if not git_dir.is_dir():
        return []
    found = []
    if (git_dir / "objects" / "info" / "alternates").exists():
        found.append(".git borrows objects from another repository (objects/info/alternates)")
    config = git_dir / "config"
    if config.is_file():
        for line in config.read_text(encoding="utf-8", errors="replace").splitlines():
            key, sep, value = line.partition("=")
            url = value.strip()
            if sep and key.strip() == "url" and url.startswith(LOCAL_URL_PREFIXES):
                found.append(f".git names a local repository as a remote: {url}")
    return found


def audit_workdir(task: TaskSpec, workdir: Path) -> list[str]:
    """What in the workdir would show the agent what grades it."""
    found = []
    if task.repo in RUST_REPOS:
        if (workdir / "eval").exists():
            found.append("has eval/")
        found.extend(f"has {p.name}" for p in sorted(workdir.glob("RESULTS*.md")))
    found.extend(_git_problems(workdir / ".git"))
    found.extend(_symlinks_out(workdir))
    return found


def _try_reference(task: TaskSpec, workdir: Path) -> tuple[str, str]:
    """Apply the reference and grade it twice. Returns (column text, failure detail)."""
    if task.reference is None:
        return "no reference", ""
    try:
        task.reference(workdir)
    except Exception as exc:  # a reference that cannot apply is reported, not raised
        return "FAILS", f"reference raised {_error(exc)}"
    first_passed, first_detail = run_verify(task, workdir)
    second_passed, second_detail = run_verify(task, workdir)
    if first_passed and second_passed:
        return "passes", ""
    if first_passed != second_passed:
        return "FAILS", f"the two verify runs disagree: {first_detail} / {second_detail}"
    return "FAILS", f"with the reference: {first_detail}"


def _check_in(suite: str, task: TaskSpec, prepare: Prepare, temp_root: Path) -> GraderCheck:
    base = {"task_id": task.id, "suite": suite, "category": task.category}
    try:
        workdir = prepare(task, suite, temp_root)
    except Exception as exc:  # a setup that cannot apply is reported, not raised
        return GraderCheck(**base, result=SETUP_FAILS, detail=f"setup raised {_error(exc)}")
    leaks = audit_workdir(task, workdir)
    isolation = "; ".join(leaks) if leaks else "clean"
    details = []

    passed, detail = run_verify(task, workdir)
    without = ["PASSES" if passed else "fails"]
    if passed:
        details.append(f"passes as set up: {detail}")
    if task.mid_task_mutation is not None:
        try:
            task.mid_task_mutation(workdir)
        except Exception as exc:  # the runner skips a change that cannot apply; here it is a fault
            return GraderCheck(
                **base,
                result=SETUP_FAILS,
                without_work=without[0],
                isolation=isolation,
                detail=f"mid-task change raised {_error(exc)}",
            )
        passed_after, detail_after = run_verify(task, workdir)
        without.append(("PASSES" if passed_after else "fails") + " after the change")
        if passed_after:
            details.append(f"passes after the mid-task change alone: {detail_after}")
    with_reference, reference_detail = _try_reference(task, workdir)
    if reference_detail:
        details.append(reference_detail)

    if leaks:
        result = LEAKS_GRADER
    elif any(text.startswith("PASSES") for text in without):
        result = PASSES_WITHOUT_WORK
    elif with_reference == "FAILS":
        result = REFERENCE_FAILS
    elif task.reference is None:
        result = UNCHECKED
    else:
        result = OK
    return GraderCheck(
        **base,
        result=result,
        without_work=", ".join(without),
        with_reference=with_reference,
        isolation=isolation,
        detail=" | ".join(details),
    )


def check_task(suite: str, task: TaskSpec, prepare: Prepare) -> GraderCheck:
    """Check one task in a fresh temp dir, deleted before returning."""
    temp_root = Path(tempfile.mkdtemp(prefix=f"check-{task.id}-"))
    try:
        return _check_in(suite, task, prepare, temp_root)
    finally:
        shutil.rmtree(temp_root, ignore_errors=True)


def home_free_bytes() -> int:
    return shutil.disk_usage(Path.home()).free


def check_tasks(
    entries: Iterable[tuple[str, TaskSpec]],
    prepare: Prepare,
    free_bytes: Callable[[], int] = home_free_bytes,
    min_free_bytes: int = DEFAULT_MIN_FREE_GIB * GIB,
    progress: Callable[[GraderCheck, float], None] | None = None,
) -> list[GraderCheck]:
    checks = []
    rust_stop_reason = ""
    for suite, task in entries:
        if task.repo in RUST_REPOS and not rust_stop_reason:
            free = free_bytes()
            if free < min_free_bytes:
                rust_stop_reason = f"{free / GIB:.1f} GiB free, under {min_free_bytes / GIB:.0f} GiB"
        started = time.monotonic()
        if task.repo in RUST_REPOS and rust_stop_reason:
            check = GraderCheck(
                task_id=task.id,
                suite=suite,
                category=task.category,
                result=NOT_RUN,
                detail=f"Rust tasks skipped from here on: {rust_stop_reason}",
            )
        else:
            check = check_task(suite, task, prepare)
        checks.append(check)
        if progress is not None:
            progress(check, time.monotonic() - started)
    return checks


def select_tasks(
    entries: Sequence[tuple[str, TaskSpec]],
    suite: str = "all",
    ids: set[str] | None = None,
    categories: set[str] | None = None,
) -> list[tuple[str, TaskSpec]]:
    known_ids = {task.id for _, task in entries}
    known_categories = {task.category for _, task in entries}
    unknown = sorted((ids or set()) - known_ids) + sorted((categories or set()) - known_categories)
    if unknown:
        raise ValueError(f"unknown task id or category: {', '.join(unknown)}")
    return [
        (task_suite, task)
        for task_suite, task in entries
        if suite in ("all", task_suite)
        and (not ids or task.id in ids)
        and (not categories or task.category in categories)
    ]


def format_table(checks: Sequence[GraderCheck]) -> str:
    header = ("task", "suite", "category", "without the work", "with the reference", "isolation", "result")
    lines = ["| " + " | ".join(header) + " |", "|" + "---|" * len(header)]
    for c in checks:
        cells = (c.task_id, c.suite, c.category, c.without_work, c.with_reference, c.isolation, c.result)
        lines.append("| " + " | ".join(cells) + " |")
    return "\n".join(lines)


def format_details(checks: Sequence[GraderCheck]) -> str:
    return "\n".join(f"- {c.task_id} ({c.result}): {c.detail}" for c in checks if c.detail)


def exit_code(checks: Sequence[GraderCheck]) -> int:
    if any(c.is_broken for c in checks):
        return 1
    if not checks or not all(c.is_proven for c in checks):
        return 2
    return 0


def repo_problems(repos: dict, names: Iterable[str]) -> list[str]:
    """Upstream copies that are missing, dirty, or not at the commit repos.json pins."""
    found = []
    for name in sorted(set(names)):
        info = repos.get(name)
        if info is None:
            found.append(f"{name}: not in {REPOS_FILE.name}")
            continue
        path = Path(info["path"])
        res = subprocess.run(
            ["git", "-C", str(path), "rev-parse", "HEAD"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        if res.returncode != 0:
            found.append(f"{name}: no git checkout at {path} (run eval/setup_repos.py)")
            continue
        if res.stdout.strip() != info["sha"]:
            found.append(f"{name}: {path} is at {res.stdout.strip()}, {REPOS_FILE.name} pins {info['sha']}")
        status = subprocess.run(
            ["git", "-C", str(path), "status", "--porcelain"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        if status.returncode != 0 or status.stdout.strip():
            found.append(f"{name}: {path} has local changes")
    return found


def _print_progress(check: GraderCheck, seconds: float) -> None:
    free = home_free_bytes() / GIB
    print(f"[{check.result}] {check.task_id} ({seconds:.1f} s, {free:.1f} GiB free)", file=sys.stderr, flush=True)


def _split(value: str) -> set[str]:
    return {part.strip() for part in value.split(",") if part.strip()}


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Prove each eval grader fails without the work and passes with it.")
    parser.add_argument("--suite", default="all", choices=["floor", "hard", "all"])
    parser.add_argument("--tasks", default="", help="comma-separated task ids")
    parser.add_argument("--category", default="", help="comma-separated categories")
    parser.add_argument("--min-free-gib", type=float, default=DEFAULT_MIN_FREE_GIB)
    args = parser.parse_args(argv)

    entries = [("floor", t) for t in TASKS] + [("hard", t) for t in TASKS_HARD]
    try:
        chosen = select_tasks(entries, args.suite, _split(args.tasks), _split(args.category))
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    repos = json.loads(REPOS_FILE.read_text(encoding="utf-8"))
    problems = repo_problems(repos, (task.repo for _, task in chosen))
    if problems:
        print("error: upstream repos are not as eval/repos.json pins them:", file=sys.stderr)
        print("\n".join(f"- {p}" for p in problems), file=sys.stderr)
        return 1
    # Each task is graded more than once in one workdir with edits in between. A .pyc written by
    # an earlier run is reused when an edit keeps the source's size and its mtime second.
    os.environ["PYTHONDONTWRITEBYTECODE"] = "1"
    prepare = functools.partial(_prepare, repos=repos)
    checks = check_tasks(
        chosen, prepare, min_free_bytes=int(args.min_free_gib * GIB), progress=_print_progress
    )
    print(format_table(checks))
    details = format_details(checks)
    if details:
        print("\n" + details)
    proven = sum(c.is_proven for c in checks)
    broken = sum(c.is_broken for c in checks)
    print(f"\n{proven} proven, {broken} broken, {len(checks) - proven - broken} unchecked or not run, of {len(checks)}.")
    return exit_code(checks)


def _prepare(task: TaskSpec, suite: str, temp_root: Path, repos: dict) -> Path:
    return prepare_trial_workdir(task, suite, repos, temp_root)


if __name__ == "__main__":
    raise SystemExit(main())

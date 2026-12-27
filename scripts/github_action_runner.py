#!/usr/bin/env python3
"""Safe composite runner for `New1Direction/Recodeing` GitHub Action.

Reads untrusted event payloads strictly from `GITHUB_EVENT_PATH` JSON (never via YAML shell
interpolation), enforces `author_association` checks for `@recode` comment triggers, writes an
isolated spend-capped `settings.json`, and executes `recode` via argv lists (`shell=False`).
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

PROOF_MARKER = "<!-- recode-proof-receipt -->"
REVIEW_MARKER = "<!-- recode-ai-review -->"
RESPOND_MARKER = "<!-- recode-agent-response -->"
AUTOFIX_MARKER = "<!-- recode-autofix-ci -->"
AUTOFIX_TAG = "[recode-autofix"


def write_output(key: str, value: str) -> None:
    out_path = os.environ.get("GITHUB_OUTPUT")
    if not out_path:
        return
    clean = str(value).replace("\r", " ").replace("\n", " ")
    with open(out_path, "a", encoding="utf-8") as fh:
        fh.write(f"{key}={clean}\n")


def append_summary(markdown: str) -> None:
    summary_path = os.environ.get("GITHUB_STEP_SUMMARY")
    if not summary_path:
        return
    with open(summary_path, "a", encoding="utf-8") as fh:
        fh.write(markdown.rstrip() + "\n\n")


def load_event() -> dict[str, Any]:
    event_path = os.environ.get("GITHUB_EVENT_PATH", "")
    if event_path and os.path.isfile(event_path):
        with open(event_path, "r", encoding="utf-8") as fh:
            data = json.load(fh)
            if isinstance(data, dict):
                return data
    return {}


def extract_mention_task(body: str) -> str | None:
    match = re.search(r"(?:^|\s)@recode(?:ing)?\b[:,\s]*(.+)", body, re.IGNORECASE | re.DOTALL)
    if not match:
        return None
    task = match.group(1).strip()
    return task if task else None


def resolve_mode(raw_mode: str, event_name: str, event: dict[str, Any], prompt: str) -> tuple[str, str | None]:
    mode = (raw_mode or "auto").strip().lower()
    comment = event.get("comment") if isinstance(event.get("comment"), dict) else {}
    body = str(comment.get("body") or "")
    mention_task = extract_mention_task(body)

    if mode == "auto":
        if event_name == "workflow_run":
            wfr = event.get("workflow_run") if isinstance(event.get("workflow_run"), dict) else {}
            if str(wfr.get("conclusion") or "").lower() == "failure":
                return ("autofix-ci", None)
            return ("skipped", None)
        if event_name in ("issue_comment", "pull_request_review_comment"):
            if mention_task:
                return ("respond", mention_task)
            return ("skipped", None)
        if prompt.strip():
            return ("review", prompt.strip())
        return ("proof", None)

    if mode == "respond":
        task = prompt.strip() or mention_task
        return ("respond" if task else "skipped", task)
    if mode in ("proof", "review", "autofix-ci"):
        return (mode, prompt.strip() or None)
    raise SystemExit(
        f"recode action: unsupported mode '{raw_mode}' (expected auto, proof, review, respond, or autofix-ci)"
    )


def author_allowed(event: dict[str, Any], allow_csv: str) -> tuple[bool, str]:
    allowed = {item.strip().upper() for item in allow_csv.split(",") if item.strip()}
    comment = event.get("comment") if isinstance(event.get("comment"), dict) else {}
    assoc = str(comment.get("author_association") or "NONE").strip().upper()
    return (assoc in allowed, assoc)


def build_isolated_env(work_dir: Path, max_usd_raw: str) -> dict[str, str]:
    try:
        max_usd = float(max_usd_raw)
    except ValueError as exc:
        raise SystemExit(f"recode action: invalid max_usd '{max_usd_raw}'") from exc
    if max_usd <= 0 or max_usd > 1000:
        raise SystemExit(f"recode action: max_usd must be in (0, 1000], got {max_usd}")
    micro_usd = max(1, int(round(max_usd * 1_000_000)))

    cfg_root = work_dir / "xdg-config"
    data_root = work_dir / "xdg-data"
    (cfg_root / "recode").mkdir(parents=True, exist_ok=True)
    (data_root / "recode").mkdir(parents=True, exist_ok=True)
    settings = {
        "gate": {
            "mode": "workspace",
            "dev_allowlist": True,
            "deny_secret_reads": True,
            "block_git_push": True,
            "block_giant_dumps": True,
        },
        "limits": {"max_cost_micro_usd": micro_usd},
    }
    (cfg_root / "recode" / "settings.json").write_text(json.dumps(settings, indent=2), encoding="utf-8")
    env = dict(os.environ)
    env["XDG_CONFIG_HOME"] = str(cfg_root)
    env["XDG_DATA_HOME"] = str(data_root)
    return env


def detect_pr_number(event: dict[str, Any]) -> int | None:
    pr = event.get("pull_request")
    if isinstance(pr, dict) and isinstance(pr.get("number"), int):
        return int(pr["number"])
    issue = event.get("issue")
    if isinstance(issue, dict) and isinstance(issue.get("number"), int) and issue.get("pull_request"):
        return int(issue["number"])
    return None


def detect_issue_number(event: dict[str, Any]) -> int | None:
    issue = event.get("issue")
    if isinstance(issue, dict) and isinstance(issue.get("number"), int):
        return int(issue["number"])
    return detect_pr_number(event)


def detect_base_ref(event: dict[str, Any]) -> str | None:
    pr = event.get("pull_request")
    if isinstance(pr, dict):
        base = pr.get("base")
        if isinstance(base, dict) and isinstance(base.get("ref"), str) and base["ref"].strip():
            candidate = f"origin/{base['ref'].strip()}"
            chk = subprocess.run(["git", "rev-parse", "--verify", candidate], capture_output=True, text=True)
            if chk.returncode == 0:
                return candidate
    return None


def upsert_github_comment(issue_or_pr_number: int, marker: str, body: str) -> None:
    repo = os.environ.get("GITHUB_REPOSITORY", "").strip()
    token = (os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN") or "").strip()
    if not repo or not token or issue_or_pr_number <= 0:
        return
    if subprocess.run(["which", "gh"], capture_output=True).returncode != 0:
        return

    tagged_body = f"{marker}\n{body.strip()}\n"
    list_cmd = [
        "gh",
        "api",
        f"repos/{repo}/issues/{issue_or_pr_number}/comments?per_page=100",
    ]
    listed = subprocess.run(list_cmd, capture_output=True, text=True)
    existing_id: int | None = None
    if listed.returncode == 0:
        try:
            comments = json.loads(listed.stdout)
            if isinstance(comments, list):
                for item in comments:
                    if isinstance(item, dict) and marker in str(item.get("body") or ""):
                        if isinstance(item.get("id"), int):
                            existing_id = int(item["id"])
                            break
        except json.JSONDecodeError:
            existing_id = None

    with tempfile.NamedTemporaryFile("w", encoding="utf-8", suffix=".json", delete=False) as tf:
        json.dump({"body": tagged_body}, tf)
        payload_path = tf.name
    try:
        if existing_id is not None:
            subprocess.run(
                [
                    "gh",
                    "api",
                    "--method",
                    "PATCH",
                    f"repos/{repo}/issues/comments/{existing_id}",
                    "--input",
                    payload_path,
                ],
                check=False,
                capture_output=True,
            )
        else:
            subprocess.run(
                [
                    "gh",
                    "api",
                    "--method",
                    "POST",
                    f"repos/{repo}/issues/{issue_or_pr_number}/comments",
                    "--input",
                    payload_path,
                ],
                check=False,
                capture_output=True,
            )
    finally:
        try:
            os.unlink(payload_path)
        except OSError:
            pass


def run_proof(env: dict[str, str], work_dir: Path, event: dict[str, Any], comment_on_pr: bool) -> int:
    verify = os.environ.get("RECODE_INPUT_VERIFY", "auto").strip()
    base_ref = detect_base_ref(event)
    base_args = ["--base", base_ref] if base_ref else []
    verify_args = ["--verify", verify] if verify and verify.lower() != "none" else []

    json_proc = subprocess.run(
        ["recode", "proof", *base_args, *verify_args, "--json"],
        env=env,
        capture_output=True,
        text=True,
    )
    if json_proc.returncode != 0:
        sys.stderr.write(json_proc.stderr or json_proc.stdout)
        return json_proc.returncode or 1

    receipt_path = work_dir / "recode-proof-receipt.json"
    receipt_path.write_text(json_proc.stdout, encoding="utf-8")
    receipt = json.loads(json_proc.stdout)

    diff_sha = str(receipt.get("diff_sha256") or "")
    # None when there was no change to look at, which is not the same as nothing found.
    secrets = receipt.get("secret_findings")
    verify_obj = receipt.get("verify")
    verify_passed = True if not isinstance(verify_obj, dict) else bool(verify_obj.get("passed", False))

    write_output("diff_sha256", diff_sha)
    write_output("verify_passed", "true" if verify_passed else "false")
    write_output("secret_findings", "not_checked" if secrets is None else str(secrets))
    write_output("receipt_json_path", str(receipt_path))

    md_proc = subprocess.run(
        ["recode", "proof", *base_args, "--dry-run"],
        env=env,
        capture_output=True,
        text=True,
    )
    md = md_proc.stdout.strip() if md_proc.returncode == 0 else f"```json\n{json.dumps(receipt, indent=2)}\n```"
    if isinstance(verify_obj, dict):
        status = "PASS" if verify_passed else f"FAIL (exit {verify_obj.get('exit_code')})"
        md += f"\n\n**CI Verification (`{verify_obj.get('command')}`):** `{status}` in `{verify_obj.get('duration_ms')} ms`"

    append_summary(md)
    pr_num = detect_pr_number(event)
    if comment_on_pr and pr_num is not None:
        upsert_github_comment(pr_num, PROOF_MARKER, md)

    if secrets is None:
        sys.stderr.write("recode action: there was no change to check for secrets.\n")
    elif secrets > 0:
        sys.stderr.write(f"recode action: proof detected {secrets} secret finding(s) in diff.\n")
        return 1
    if not verify_passed:
        sys.stderr.write("recode action: verification command failed.\n")
        return 1
    return 0


def build_agent_cmd(prompt: str) -> list[str]:
    provider = os.environ.get("RECODE_INPUT_PROVIDER", "anthropic").strip() or "anthropic"
    model = os.environ.get("RECODE_INPUT_MODEL", "").strip()
    sandbox = os.environ.get("RECODE_INPUT_SANDBOX", "auto").strip() or "auto"
    max_req = os.environ.get("RECODE_INPUT_MAX_REQUESTS", "25").strip() or "25"
    cmd = [
        "recode",
        "--provider",
        provider,
        "--booth",
        sandbox,
        "--gate",
        "dev",
        "--no-push",
        "--max-requests",
        max_req,
        "--no-save",
    ]
    if model:
        cmd.extend(["--model", model])
    cmd.extend(["-x", prompt])
    return cmd


def run_review(env: dict[str, str], event: dict[str, Any], custom_prompt: str | None, comment_on_pr: bool) -> int:
    base_ref = detect_base_ref(event) or "HEAD~1"
    prompt = custom_prompt or (
        f"Review the git diff against {base_ref}. Identify concrete bugs, security risks, "
        "missing edge-case tests, and produce a concise 5-chapter architectural file tour. "
        "Do not modify any files."
    )
    proc = subprocess.run(build_agent_cmd(prompt), env=env, capture_output=True, text=True)
    if proc.returncode != 0:
        sys.stderr.write(proc.stderr or proc.stdout)
        return proc.returncode or 1
    body = f"## Recodeing Spend-Capped PR Review\n\n{proc.stdout.strip()}"
    append_summary(body)
    pr_num = detect_pr_number(event)
    if comment_on_pr and pr_num is not None:
        upsert_github_comment(pr_num, REVIEW_MARKER, body)
    return 0


def run_respond(
    env: dict[str, str],
    work_dir: Path,
    event: dict[str, Any],
    task: str,
    comment_on_pr: bool,
    push_changes: bool,
) -> int:
    allowed, assoc = author_allowed(event, os.environ.get("RECODE_INPUT_ALLOWED_ASSOC", "OWNER,MEMBER,COLLABORATOR"))
    if not allowed:
        msg = f"Skipping `@recode` trigger: commenter author_association `{assoc}` is not in allowed_associations."
        print(msg)
        append_summary(f"> {msg}")
        write_output("resolved_mode", "skipped")
        return 0

    issue_num = detect_issue_number(event) or 0
    pr_num = detect_pr_number(event)
    if pr_num is not None and subprocess.run(["which", "gh"], capture_output=True).returncode == 0:
        subprocess.run(["gh", "pr", "checkout", str(pr_num)], check=False)
    elif issue_num > 0:
        branch = f"recode/issue-{issue_num}"
        subprocess.run(["git", "checkout", "-B", branch], check=False)

    prompt = (
        f"Complete the following repository request carefully, run relevant checks, "
        f"and summarize what changed:\n\n{task}"
    )
    proc = subprocess.run(build_agent_cmd(prompt), env=env, capture_output=True, text=True)
    if proc.returncode != 0:
        sys.stderr.write(proc.stderr or proc.stdout)
        return proc.returncode or 1

    reply_md = f"## `@recode` Run Summary\n\n{proc.stdout.strip()}"
    status_proc = subprocess.run(["git", "status", "--porcelain"], capture_output=True, text=True)
    has_edits = bool(status_proc.stdout.strip())

    if has_edits:
        proof_rc = run_proof(env, work_dir, event, comment_on_pr=False)
        if proof_rc != 0:
            return proof_rc
        if push_changes:
            subprocess.run(["git", "config", "user.name", "recode-bot[bot]"], check=False)
            subprocess.run(
                ["git", "config", "user.email", "recode-bot[bot]@users.noreply.github.com"],
                check=False,
            )
            subprocess.run(["git", "add", "-A"], check=True)
            title = f"recode: {task.splitlines()[0][:64]}"
            subprocess.run(["git", "commit", "-m", title], check=True)
            head_branch = subprocess.run(
                ["git", "rev-parse", "--abbrev-ref", "HEAD"], capture_output=True, text=True, check=True
            ).stdout.strip()
            subprocess.run(["git", "push", "-u", "origin", head_branch], check=True)
            if pr_num is None and subprocess.run(["which", "gh"], capture_output=True).returncode == 0:
                pr_out = subprocess.run(
                    ["gh", "pr", "create", "--title", title, "--body", reply_md],
                    capture_output=True,
                    text=True,
                )
                if pr_out.returncode == 0 and pr_out.stdout.strip():
                    reply_md += f"\n\nOpened Pull Request: {pr_out.stdout.strip()}"
            else:
                reply_md += f"\n\nPushed verified commit to `{head_branch}`."

    append_summary(reply_md)
    if comment_on_pr and issue_num > 0:
        upsert_github_comment(issue_num, RESPOND_MARKER, reply_md)
    return 0


def can_autofix_workflow_run(event: dict[str, Any], repo: str) -> tuple[bool, str]:
    wfr = event.get("workflow_run") if isinstance(event.get("workflow_run"), dict) else {}
    if not wfr:
        return (False, "no workflow_run payload in event")
    if str(wfr.get("conclusion") or "").lower() != "failure":
        return (False, f"workflow_run conclusion is '{wfr.get('conclusion')}', not failure")
    head_repo = wfr.get("head_repository") if isinstance(wfr.get("head_repository"), dict) else {}
    head_full = str(head_repo.get("full_name") or "").strip()
    if repo and head_full and head_full.lower() != repo.lower():
        return (False, f"refusing external fork workflow_run ({head_full})")
    head_branch = str(wfr.get("head_branch") or "").strip()
    if head_branch in ("", "main", "master"):
        return (False, f"refusing autofix directly on protected branch '{head_branch}'")
    head_commit = wfr.get("head_commit") if isinstance(wfr.get("head_commit"), dict) else {}
    commit_msg = str(head_commit.get("message") or "")
    author = head_commit.get("author") if isinstance(head_commit.get("author"), dict) else {}
    author_name = str(author.get("name") or "").lower()
    if AUTOFIX_TAG in commit_msg or "recode-bot" in author_name:
        return (False, "1-attempt-per-SHA circuit breaker tripped (previous commit is already recode-autofix)")
    return (True, "eligible")


def run_autofix_ci(
    env: dict[str, str],
    work_dir: Path,
    event: dict[str, Any],
    comment_on_pr: bool,
    push_changes: bool,
) -> int:
    repo = os.environ.get("GITHUB_REPOSITORY", "").strip()
    eligible, reason = can_autofix_workflow_run(event, repo)
    if not eligible:
        msg = f"Skipping `autofix-ci`: {reason}."
        print(msg)
        append_summary(f"> {msg}")
        write_output("resolved_mode", "skipped")
        return 0

    wfr = event["workflow_run"]
    run_id = int(wfr.get("id") or 0)
    head_branch = str(wfr.get("head_branch") or "").strip()
    head_sha = str(wfr.get("head_sha") or "")[:7]
    log_proc = subprocess.run(
        ["gh", "run", "view", str(run_id), "--log-failed"],
        env=env,
        capture_output=True,
        text=True,
    )
    raw_log = (log_proc.stdout or log_proc.stderr or "")[-10240:]
    cmd = build_agent_cmd(
        f"GitHub Actions run #{run_id} failed on branch `{head_branch}` ({head_sha}). "
        f"Fix the root cause without weakening locked tests:\n\n```text\n{raw_log}\n```"
    )
    cmd.insert(-2, "--lock-tests")
    proc = subprocess.run(cmd, env=env, capture_output=True, text=True)
    if proc.returncode != 0:
        sys.stderr.write(proc.stderr or proc.stdout)
        return proc.returncode or 1

    status_proc = subprocess.run(["git", "status", "--porcelain"], capture_output=True, text=True)
    if not status_proc.stdout.strip():
        append_summary(f"## `autofix-ci` Run #{run_id}\n\nNo file modifications produced.")
        return 0

    proof_rc = run_proof(env, work_dir, event, comment_on_pr=False)
    if proof_rc != 0:
        return proof_rc

    summary_md = f"## Self-Healed CI Run #{run_id} (`{head_sha}`)\n\n{proc.stdout.strip()}"
    if push_changes:
        subprocess.run(["git", "config", "user.name", "recode-bot[bot]"], check=False)
        subprocess.run(["git", "config", "user.email", "recode-bot[bot]@users.noreply.github.com"], check=False)
        subprocess.run(["git", "add", "-A"], check=True)
        title = f"fix(ci): self-heal run #{run_id} [recode-autofix:{head_sha}]"
        subprocess.run(["git", "commit", "-m", title], check=True)
        subprocess.run(["git", "push", "origin", f"HEAD:{head_branch}"], check=True)
        summary_md += f"\n\nPushed verified repair commit `{title}` to `{head_branch}`."

    append_summary(summary_md)
    prs = wfr.get("pull_requests") if isinstance(wfr.get("pull_requests"), list) else []
    if comment_on_pr and prs and isinstance(prs[0], dict) and isinstance(prs[0].get("number"), int):
        upsert_github_comment(int(prs[0]["number"]), AUTOFIX_MARKER, summary_md)
    return 0


def main() -> int:
    event_name = os.environ.get("GITHUB_EVENT_NAME", "workflow_dispatch")
    event = load_event()
    raw_mode = os.environ.get("RECODE_INPUT_MODE", "auto")
    prompt = os.environ.get("RECODE_INPUT_PROMPT", "")
    resolved, task = resolve_mode(raw_mode, event_name, event, prompt)
    write_output("resolved_mode", resolved)

    if resolved == "skipped":
        print(f"recode action: nothing to run for event '{event_name}' in mode '{raw_mode}'.")
        return 0

    base_tmp = Path(os.environ.get("RUNNER_TEMP") or tempfile.gettempdir())
    work_dir = Path(tempfile.mkdtemp(prefix="recode-gh-action-", dir=str(base_tmp)))
    env = build_isolated_env(work_dir, os.environ.get("RECODE_INPUT_MAX_USD", "5.00"))
    comment_on_pr = os.environ.get("RECODE_INPUT_COMMENT_ON_PR", "true").strip().lower() == "true"
    push_changes = os.environ.get("RECODE_INPUT_PUSH_CHANGES", "true").strip().lower() == "true"

    if resolved == "proof":
        return run_proof(env, work_dir, event, comment_on_pr)
    if resolved == "review":
        return run_review(env, event, task, comment_on_pr)
    if resolved == "respond":
        assert task is not None
        return run_respond(env, work_dir, event, task, comment_on_pr, push_changes)
    if resolved == "autofix-ci":
        return run_autofix_ci(env, work_dir, event, comment_on_pr, push_changes)
    return 0


if __name__ == "__main__":
    sys.exit(main())

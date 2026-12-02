#!/usr/bin/env python3
"""Clone and pin real open-source repositories for the Recodeing eval suite."""

from __future__ import annotations

import json
import os
import subprocess
from pathlib import Path

CACHE_DIR = Path.home() / ".cache" / "recode-eval-repos"
EVAL_DIR = Path(__file__).resolve().parent
REPOS_JSON = EVAL_DIR / "repos.json"
RECODEING_ROOT = EVAL_DIR.parent

REPOS = {
    "click": "https://github.com/pallets/click.git",
    "itsdangerous": "https://github.com/pallets/itsdangerous.git",
    "markupsafe": "https://github.com/pallets/markupsafe.git",
    "lodash": "https://github.com/lodash/lodash.git",
    "node": "https://github.com/nodejs/node.git",
}


def run(cmd: list[str], cwd: Path | None = None, timeout: int = 180) -> str:
    res = subprocess.run(
        cmd,
        cwd=str(cwd) if cwd else None,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        timeout=timeout,
    )
    if res.returncode != 0:
        raise RuntimeError(f"Command failed: {' '.join(cmd)}\n{res.stderr}")
    return res.stdout.strip()


def count_files(repo: Path) -> int:
    total = 0
    for root, dirs, files in os.walk(repo):
        if ".git" in dirs:
            dirs.remove(".git")
        total += len(files)
    return total


def main() -> None:
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    metadata: dict[str, dict[str, object]] = {}

    for name, url in REPOS.items():
        dest = CACHE_DIR / name
        if not (dest / ".git").exists():
            print(f"Cloning {name} from {url}...")
            run(
                ["git", "clone", "--depth=1", "--single-branch", url, str(dest)],
                timeout=300,
            )
        sha = run(["git", "rev-parse", "HEAD"], cwd=dest)
        files = count_files(dest)
        print(f"  {name}: sha={sha[:12]} files={files}")
        metadata[name] = {
            "url": url,
            "path": str(dest),
            "sha": sha,
            "files": files,
        }

    # Also cache a local clean snapshot of Recodeing's recode-core workspace
    rec_dest = CACHE_DIR / "recodeing"
    if not (rec_dest / ".git").exists():
        print("Cloning local Recodeing snapshot...")
        run(["git", "clone", "--depth=1", str(RECODEING_ROOT), str(rec_dest)])
    rec_sha = run(["git", "rev-parse", "HEAD"], cwd=rec_dest)
    rec_files = count_files(rec_dest)
    print(f"  recodeing: sha={rec_sha[:12]} files={rec_files}")
    metadata["recodeing"] = {
        "url": str(RECODEING_ROOT),
        "path": str(rec_dest),
        "sha": rec_sha,
        "files": rec_files,
    }

    assert metadata["node"]["files"] >= 10_000, f"Expected >= 10k files in node, got {metadata['node']['files']}"
    REPOS_JSON.write_text(json.dumps(metadata, indent=2) + "\n", encoding="utf-8")
    print(f"Saved repo metadata to {REPOS_JSON}")


if __name__ == "__main__":
    main()

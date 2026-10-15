#!/usr/bin/env python3
"""Check the registered acceptance checkout against its prepared source before inference.

workspace-check.py HOME ORB BARE_SOURCE OUT REQUIRED_FILE...
Read-only: never creates a run, invokes a provider or repairs the checkout.
"""
import hashlib
import json
from pathlib import Path, PurePosixPath
import sqlite3
import subprocess
import sys

home, orb, source, out, *files = sys.argv[1:]
out = Path(out)
out.mkdir(parents=True, exist_ok=True)
report = {'passed': False, 'orb': orb, 'repository_root': '/workspace/project'}
try:
    if not files or any(PurePosixPath(p).is_absolute() or '..' in PurePosixPath(p).parts or '\n' in p for p in files):
        raise RuntimeError('expected files must be nonempty repository-relative paths')
    def git(*args):
        return subprocess.check_output(['git', '--git-dir', source, *args], timeout=30)
    revision = git('rev-parse', 'HEAD').decode().strip()
    report['expected_revision'] = revision
    expected = {p: hashlib.sha256(git('show', f'{revision}:{p}')).hexdigest() for p in files}
    db = sqlite3.connect(f'file:{Path(home) / "host.db"}?mode=ro', uri=True)
    db.row_factory = sqlite3.Row
    rec = db.execute('SELECT container_id, repo_commit FROM orbs WHERE name=?', (orb,)).fetchone()
    if rec is None or rec['repo_commit'] != revision:
        raise RuntimeError('registered source revision does not match the intended source')
    # Execute as the container's normal user, just like the coding tools, not root.
    # Physical root and each file must stay inside the existing checkout.
    check = '''set -eu
cd /workspace/project
test "$(pwd -P)" = /workspace/project
test "$(git rev-parse --show-toplevel)" = /workspace/project
test "$(git rev-parse HEAD)" = "$1"
shift
for p in "$@"; do
  test -f "$p" && test -r "$p"
  case "$(readlink -f -- "$p")" in /workspace/project/*) ;; *) exit 1;; esac
  sha256sum -- "$p"
done
'''
    result = subprocess.run(['docker', 'exec', rec['container_id'], 'bash', '-c', check,
                             '_', revision, *files], capture_output=True, text=True, timeout=30)
    report['checkout_check'] = {'exit_code': result.returncode, 'stdout': result.stdout, 'stderr': result.stderr}
    if result.returncode != 0:
        raise RuntimeError('checkout root, revision or readable workspace files failed validation')
    actual = [line.split()[0] for line in result.stdout.splitlines()]
    if actual != list(expected.values()):
        raise RuntimeError('workspace files do not match the intended source')
    report.update(passed=True, files=expected, container=rec['container_id'])
except Exception as error:
    report['error'] = str(error)
finally:
    (out / 'workspace-preflight.json').write_text(json.dumps(report, indent=2) + '\n')
if not report['passed']:
    sys.exit(report['error'])
print(json.dumps(report, indent=2))

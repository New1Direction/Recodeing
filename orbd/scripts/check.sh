#!/usr/bin/env bash
# Canonical verification for orbd in the combined workspace.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
if [ "${1:-}" = "--full" ] && [ "${ORBD_ISOLATION_DISPOSABLE:-}" != "1" ]; then
  echo 'The Docker suite requires a disposable host and ORBD_ISOLATION_DISPOSABLE=1.' >&2
  exit 1
fi
mkdir -p orbd/target
cargo build -p orbd -p orbd-runner --tests
if [ "${1:-}" = "--full" ]; then
  cargo test -p orbd -p orbd-runner
else
  cargo test -p orbd -p orbd-runner --lib
  # Workbench/API and stored-goal controls need no Docker or model credentials.
  cargo test -p orbd --test platform workbench
  cargo test -p orbd --test platform goals_
  # The rules shared with the coding agent. No Docker, no model.
  cargo test -p orbd --test shared_rules
fi
(cd orbd/agent && bun test)
(cd orbd/worker && bun test)
python3 -B -m unittest discover -s orbd/tests -p installer_test.py

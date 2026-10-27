#!/usr/bin/env bash
# Canonical verification for orbd. Fast by default; --full runs the Docker e2e suite.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --tests
if [ "${1:-}" = "--full" ]; then
  cargo test
else
  cargo test --lib
  # Workbench/API and stored-goal controls need no Docker or model credentials.
  cargo test --test platform workbench
  cargo test --test platform goals_
fi
(cd agent && bun test)
(cd worker && bun test)
python3 -B -m unittest discover -s tests -p installer_test.py

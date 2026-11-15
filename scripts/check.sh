#!/usr/bin/env bash
# Fast checks for the combined project. Docker and provider credentials are not required.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo test --workspace --exclude orbd --exclude orbd-runner
orbd/scripts/check.sh
python3 -B -m unittest discover -s examples -p 'test_*.py'

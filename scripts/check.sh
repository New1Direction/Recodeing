#!/usr/bin/env bash
# Fast checks for the combined project. Docker and provider credentials are not required.
set -euo pipefail
cd "$(dirname "$0")/.."
rust_tests=(--workspace --exclude orbd --exclude orbd-runner)
# cargo-nextest, where installed (CI installs it), runs each test as its own process, one per CPU
# at a time, instead of one test program after another. It skips doc tests, so those run apart.
if cargo nextest --version >/dev/null 2>&1; then
  cargo nextest run "${rust_tests[@]}"
  cargo test --doc "${rust_tests[@]}"
else
  cargo test "${rust_tests[@]}"
fi
orbd/scripts/check.sh
scripts/check-light.sh

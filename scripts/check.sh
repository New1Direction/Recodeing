#!/usr/bin/env bash
# Fast checks for the combined project. Docker and provider credentials are not required.
set -euo pipefail
cd "$(dirname "$0")/.."
if (( $# > 1 )) || [[ $# == 1 && $1 != --rust-only ]]; then
  echo 'usage: scripts/check.sh [--rust-only]' >&2
  exit 2
fi
rust_tests=(--locked --workspace --exclude orbd --exclude orbd-runner)
# cargo-nextest, where installed (CI installs it), runs each test as its own process, one per CPU
# at a time, instead of one test program after another. It skips doc tests, so those run apart.
if cargo nextest --version >/dev/null 2>&1; then
  cargo nextest run "${rust_tests[@]}"
  cargo test --doc "${rust_tests[@]}"
else
  cargo test "${rust_tests[@]}"
fi
# These have their own runners in CI. Keep the whole suite as the local default.
if [[ $# == 0 ]]; then
  orbd/scripts/check.sh
  scripts/check-light.sh
fi

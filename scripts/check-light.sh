#!/usr/bin/env bash
# The checks that need no Rust, C or C++ build: scripts, pages, documents and the maps of the project. CI runs them on
# every pull request, whatever it changes (`light` in .github/workflows/ci.yml), and scripts/check.sh runs them after
# the Rust tests.
set -euo pipefail
cd "$(dirname "$0")/.."
if (( $# > 1 )) || [[ $# == 1 && $1 != --parallel ]]; then
  echo 'usage: scripts/check-light.sh [--parallel]' >&2
  exit 2
fi

# CI can overlap the four independent suites on one runner. Keep local runs serial by default.
parallel=${1:-}
if [[ -n $parallel ]]; then
  logs=$(mktemp -d)
  names=()
  pids=()
  cleanup_checks() {
    local pid
    for pid in $(jobs -pr); do kill "$pid" 2>/dev/null || true; done
    wait
    rm -rf "$logs"
  }
  trap cleanup_checks EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM
fi
run_group() {
  local name=$1
  shift
  if [[ -n $parallel ]]; then
    "$@" >"$logs/$name" 2>&1 &
    pids+=("$!")
    names+=("$name")
  else
    "$@"
  fi
}

run_group examples python3 -B -m unittest discover -s examples -p 'test_*.py'
# Eval runner tests use a fake `codex` (eval/testdata/fake_codex.py); no model or network.
run_group eval python3 -I -B -m unittest discover -s eval -p 'test_*.py'
run_group scripts python3 -I -B -m unittest discover -s scripts -p 'test_*.py'
# Every test of the page, the site and the documents: a new file is found by its name.
run_group node node --test integrations/vscode/test/extension.test.js crates/recode-server/tests/*.test.cjs \
  crates/recode-press/tests/*.test.cjs tests/*.test.cjs
if [[ -n $parallel ]]; then
  # Do not lose an earlier failure to a later successful wait. Keep each suite's output together.
  result=0
  for i in "${!pids[@]}"; do
    wait "${pids[$i]}" || result=$?
    cat "$logs/${names[$i]}"
  done
  rm -rf "$logs"
  trap - EXIT INT TERM
  if (( result != 0 )); then exit "$result"; fi
fi
if command -v nvim >/dev/null 2>&1; then
  nvim_home=$(mktemp -d)
  trap 'rm -rf "$nvim_home"' EXIT
  HOME="$nvim_home" XDG_CONFIG_HOME="$nvim_home/config" XDG_DATA_HOME="$nvim_home/data" \
    XDG_STATE_HOME="$nvim_home/state" NVIM_LOG_FILE="$nvim_home/nvim.log" \
    RECODE_TEST_PLUGIN="$PWD/integrations/nvim" \
    nvim --headless -u NONE -i NONE -l integrations/nvim/test/test.lua
  rm -rf "$nvim_home"
  trap - EXIT
else
  printf '%s\n' 'Neovim launcher test skipped: nvim is not installed.'
fi

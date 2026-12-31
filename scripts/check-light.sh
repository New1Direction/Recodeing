#!/usr/bin/env bash
# The checks that need no Rust, C or C++ build: scripts, pages, documents and the maps of the project. CI runs them on
# every pull request, whatever it changes (`light` in .github/workflows/ci.yml), and scripts/check.sh runs them after
# the Rust tests.
set -euo pipefail
cd "$(dirname "$0")/.."
python3 -B -m unittest discover -s examples -p 'test_*.py'
# Eval runner tests use a fake `codex` (eval/testdata/fake_codex.py); no model or network.
python3 -I -B -m unittest discover -s eval -p 'test_*.py'
python3 -I -B -m unittest discover -s scripts -p 'test_*.py'
# Every test of the page, the site and the documents: a new file is found by its name.
node --test integrations/vscode/test/extension.test.js crates/recode-server/tests/*.test.cjs \
  crates/recode-press/tests/*.test.cjs tests/*.test.cjs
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

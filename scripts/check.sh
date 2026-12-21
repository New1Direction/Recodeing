#!/usr/bin/env bash
# Fast checks for the combined project. Docker and provider credentials are not required.
set -euo pipefail
cd "$(dirname "$0")/.."
scripts/build-wallpapers.sh --check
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
python3 -B -m unittest discover -s examples -p 'test_*.py'
# Eval runner tests use a fake `codex` (eval/testdata/fake_codex.py); no model or network.
python3 -I -B -m unittest discover -s eval -p 'test_*.py'
python3 -I -B -m unittest discover -s scripts -p 'test_*.py'
node --test integrations/vscode/test/extension.test.js
node --test crates/recode-server/tests/receipt.test.cjs
node --test crates/recode-server/tests/material.test.cjs
node --test crates/recode-server/tests/appearance.test.cjs
node --test crates/recode-server/tests/wallpaper.test.cjs
node --test crates/recode-server/tests/presets.test.cjs
node --test crates/recode-server/tests/chat-activity.test.cjs
node --test crates/recode-server/tests/chat-images.test.cjs
node --test crates/recode-server/tests/chat-media.test.cjs
node --test crates/recode-server/tests/cloud-orb-multiplayer.test.cjs
node --test crates/recode-server/tests/chat-visuals.test.cjs
node --test crates/recode-server/tests/chat-look.test.cjs
node --test crates/recode-server/tests/pick-and-snow.test.cjs
node --test crates/recode-server/tests/climb.test.cjs
node --test crates/recode-server/tests/connection.test.cjs
node --test crates/recode-server/tests/run-choices.test.cjs
node --test crates/recode-server/tests/field.test.cjs
node --test crates/recode-press/tests/gallery.test.cjs
node --test crates/recode-server/tests/pressings-view.test.cjs
node --test crates/recode-server/tests/swarms.test.cjs
node --test crates/recode-server/tests/walkaway.test.cjs
node --test crates/recode-server/tests/labs.test.cjs
node --test crates/recode-server/tests/preview-origin.test.cjs
node --test crates/recode-server/tests/toolbox-review.test.cjs
node --test crates/recode-server/tests/bots-no-project.test.cjs
node --test crates/recode-server/tests/agent-ready.test.cjs
node --test crates/recode-server/tests/bots-cloud.test.cjs
node --test crates/recode-server/tests/change-review.test.cjs
node --test crates/recode-server/tests/cloud-onboard.test.cjs
node --test crates/recode-server/tests/mobile-ui.test.cjs
node --test tests/install.test.cjs
node --test tests/version.test.cjs
node --test tests/macos-signing.test.cjs
node --test tests/site.test.cjs
node --test tests/docs.test.cjs
node --test tests/claims.test.cjs
node --test tests/tools-doc.test.cjs
node --test tests/trial-gateway.test.cjs
node --test tests/trial-gateway-sites-off.test.cjs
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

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
node --test integrations/vscode/test/extension.test.js
node --test crates/recode-server/tests/receipt.test.cjs
node --test crates/recode-server/tests/material.test.cjs
node --test crates/recode-server/tests/appearance.test.cjs
node --test crates/recode-server/tests/wallpaper.test.cjs
node --test crates/recode-server/tests/state-files.test.cjs
node --test crates/recode-server/tests/chat-activity.test.cjs
node --test crates/recode-server/tests/chat-images.test.cjs
node --test crates/recode-server/tests/chat-media.test.cjs
node --test crates/recode-server/tests/cloud-orb-multiplayer.test.cjs
node --test crates/recode-server/tests/orb-fleet.test.cjs
node --test crates/recode-server/tests/chat-visuals.test.cjs
node --test crates/recode-server/tests/chat-look.test.cjs
node --test crates/recode-server/tests/pick-and-snow.test.cjs
node --test crates/recode-server/tests/unknown-not-zero.test.cjs
node --test crates/recode-server/tests/page-parts.test.cjs
node --test crates/recode-server/tests/export.test.cjs
node --test crates/recode-server/tests/growing-reply.test.cjs
node --test crates/recode-server/tests/model-lists.test.cjs
node --test crates/recode-server/tests/not-saved.test.cjs
node --test crates/recode-server/tests/dollars.test.cjs
node --test crates/recode-server/tests/capture-and-remote.test.cjs
node --test crates/recode-server/tests/climb.test.cjs
node --test crates/recode-server/tests/connection.test.cjs
node --test crates/recode-server/tests/open-chats.test.cjs
node --test crates/recode-server/tests/many-chats.test.cjs
node --test crates/recode-server/tests/lost-chats.test.cjs
node --test crates/recode-server/tests/rejoin.test.cjs
node --test crates/recode-server/tests/chat-actions.test.cjs
node --test crates/recode-server/tests/run-choices.test.cjs
node --test crates/recode-server/tests/field.test.cjs
node --test crates/recode-press/tests/gallery.test.cjs
node --test crates/recode-server/tests/pressings-view.test.cjs
node --test crates/recode-server/tests/swarms.test.cjs
node --test crates/recode-server/tests/threads.test.cjs
node --test crates/recode-server/tests/jam.test.cjs
node --test crates/recode-server/tests/walkaway.test.cjs
node --test crates/recode-server/tests/fork.test.cjs
node --test crates/recode-server/tests/checkpoints.test.cjs
node --test crates/recode-server/tests/browser-version.test.cjs
node --test crates/recode-server/tests/browser-key.test.cjs
node --test crates/recode-server/tests/walkaway-race.test.cjs
node --test crates/recode-server/tests/reverts.test.cjs
node --test crates/recode-server/tests/bakeoff.test.cjs
node --test crates/recode-server/tests/ship-confirm.test.cjs
node --test crates/recode-server/tests/refused-message.test.cjs
node --test crates/recode-server/tests/project-switch.test.cjs
node --test crates/recode-server/tests/project-tools.test.cjs
node --test crates/recode-server/tests/panels.test.cjs
node --test crates/recode-server/tests/labs.test.cjs
node --test crates/recode-server/tests/relaunch.test.cjs
node --test crates/recode-server/tests/preview-origin.test.cjs
node --test crates/recode-server/tests/toolbox-review.test.cjs
node --test crates/recode-server/tests/automation-review.test.cjs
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

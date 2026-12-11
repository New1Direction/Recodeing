#!/usr/bin/env bash
# Formatting and lint checks for the combined project. No Docker or provider credentials needed.
#
# Formatting is enforced for the Recodeing crates under crates/. The imported orbd/ runtime keeps
# its original layout (see docs/MERGE_NOTES.md), so it is linted by clippy but not by rustfmt.
set -euo pipefail
cd "$(dirname "$0")/.."

# No source file passes 800 lines, and none already past it grows (scripts/file_lines.py).
python3 -I -B scripts/file_lines.py

fmt_packages=()
for manifest in crates/*/Cargo.toml; do
  name=$(sed -n 's/^name = "\(.*\)"/\1/p' "$manifest" | head -1)
  fmt_packages+=(-p "$name")
done

if [ "${1:-}" = "--fix" ]; then
  cargo fmt "${fmt_packages[@]}"
else
  cargo fmt --check "${fmt_packages[@]}"
fi
cargo clippy --locked --workspace --all-targets -- -D warnings
# No unwrap or expect outside tests and build scripts (AGENTS.md). Only the library and binary
# targets of the crates under crates/ are checked, so test code is left out; a build.rs, and a
# rare call that cannot fail, says so with `#[expect(clippy::expect_used, reason = "...")]`.
cargo clippy --locked "${fmt_packages[@]}" --lib --bins -- -D clippy::unwrap_used -D clippy::expect_used

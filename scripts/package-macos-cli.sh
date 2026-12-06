#!/usr/bin/env bash
# Packages the `recode` command for a release that signs with Developer ID (docs/RELEASING.md):
# signs a copy of the binary, has Apple notarize it, checks it, and writes recode-<target>.tar.gz
# and recode-<target>.sha256 to <out-dir>, with the same names and layout as the unsigned release.
# A bare program cannot hold a stapled ticket, so Gatekeeper looks up its notarization online.
#
# Usage: scripts/package-macos-cli.sh <target> <recode-binary> <out-dir>
set -euo pipefail

if [[ $# -ne 3 ]]; then
  echo "usage: $0 <target> <recode-binary> <out-dir>" >&2
  exit 2
fi
TARGET="$1"
BIN="$2"
OUT="$3"
case "$TARGET" in
  aarch64-apple-darwin | x86_64-apple-darwin) ;;
  *) echo "package-macos-cli: $TARGET is not a Mac target" >&2; exit 1 ;;
esac
[[ -x "$BIN" ]] || { echo "package-macos-cli: no recode binary at $BIN" >&2; exit 1; }

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SIGNING="$ROOT_DIR/scripts/macos-signing.sh"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

cp "$BIN" "$STAGE/recode"
"$SIGNING" sign cli "$STAGE/recode"
"$SIGNING" notarize "$STAGE/recode"
"$SIGNING" verify cli "$STAGE/recode"

NAME="recode-$TARGET"
mkdir -p "$OUT"
COPYFILE_DISABLE=1 tar -C "$STAGE" -czf "$OUT/$NAME.tar.gz" recode
(cd "$OUT" && shasum -a 256 "$NAME.tar.gz" >"$NAME.sha256")
cat "$OUT/$NAME.sha256"

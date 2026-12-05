#!/usr/bin/env bash
# Packages the Mac app for a release: Recodeing.app around the given `recode`, written to
# <out-dir> as recode-app-<target>.tar.gz with its recode-app-<target>.sha256. install.sh
# downloads these two files on a Mac.
#
# Usage: scripts/package-macos-app.sh <target> <recode-binary> <out-dir>
set -euo pipefail

if [[ $# -ne 3 ]]; then
  echo "usage: $0 <target> <recode-binary> <out-dir>" >&2
  exit 2
fi
TARGET="$1"
BIN="$2"
OUT="$3"
case "$TARGET" in
  aarch64-apple-darwin) ARCH=arm64 ;;
  x86_64-apple-darwin) ARCH=x86_64 ;;
  *) echo "package-macos-app: $TARGET is not a Mac target" >&2; exit 1 ;;
esac
[[ -x "$BIN" ]] || { echo "package-macos-app: no recode binary at $BIN" >&2; exit 1; }

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

"$ROOT_DIR/scripts/build-macos-app.sh" "$STAGE" "$BIN"
APP="$STAGE/Recodeing.app"

# A release ships the native window for the right processor. The build script falls back to a
# browser launcher when Swift is missing; that fallback is never packaged.
for exe in Recodeing recode; do
  got="$(lipo -archs "$APP/Contents/MacOS/$exe" 2>/dev/null || echo "not a Mac program")"
  if [[ "$got" != "$ARCH" ]]; then
    echo "package-macos-app: Contents/MacOS/$exe is $got, expected $ARCH" >&2
    exit 1
  fi
done
codesign --verify --deep --strict "$APP"

NAME="recode-app-$TARGET"
mkdir -p "$OUT"
COPYFILE_DISABLE=1 tar -C "$STAGE" -czf "$OUT/$NAME.tar.gz" Recodeing.app
(cd "$OUT" && shasum -a 256 "$NAME.tar.gz" >"$NAME.sha256")
cat "$OUT/$NAME.sha256"

#!/usr/bin/env bash
# Packages a drag-to-Applications macOS disk image (`Recodeing-<target>.dmg` + `.dmg.sha256`)
# around an already-packaged `recode-app-<target>.tar.gz` (or `Recodeing.app` directory),
# and signs + notarizes + staples the `.dmg` when `RECODE_MAC_SIGN_IDENTITY` is set.
#
# Usage: scripts/package-macos-dmg.sh <target> <app-tarball-or-dir> <out-dir>
set -euo pipefail

if [[ $# -ne 3 ]]; then
  echo "usage: $0 <target> <app-tarball-or-dir> <out-dir>" >&2
  exit 2
fi
TARGET="$1"
SOURCE_APP="$2"
OUT="$3"

case "$TARGET" in
  aarch64-apple-darwin) ARCH=arm64 ;;
  x86_64-apple-darwin) ARCH=x86_64 ;;
  *) echo "package-macos-dmg: $TARGET is not a Mac target" >&2; exit 1 ;;
esac

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

DMG_ROOT="$STAGE/dmg-root"
mkdir -p "$DMG_ROOT"

if [[ -d "$SOURCE_APP" && "$SOURCE_APP" == *.app ]]; then
  ditto "$SOURCE_APP" "$DMG_ROOT/Recodeing.app"
elif [[ -f "$SOURCE_APP" ]]; then
  tar -xzf "$SOURCE_APP" -C "$DMG_ROOT"
else
  echo "package-macos-dmg: no Recodeing.app or archive at $SOURCE_APP" >&2
  exit 1
fi

APP="$DMG_ROOT/Recodeing.app"
[[ -d "$APP" ]] || { echo "package-macos-dmg: archive did not contain Recodeing.app" >&2; exit 1; }

for exe in Recodeing recode; do
  got="$(lipo -archs "$APP/Contents/MacOS/$exe" 2>/dev/null || echo "not a Mac program")"
  if [[ "$got" != "$ARCH" ]]; then
    echo "package-macos-dmg: Contents/MacOS/$exe is $got, expected $ARCH" >&2
    exit 1
  fi
done

ln -s /Applications "$DMG_ROOT/Applications"

mkdir -p "$OUT"
DMG_NAME="Recodeing-$TARGET.dmg"
DMG_PATH="$OUT/$DMG_NAME"
rm -f "$DMG_PATH"

hdiutil create \
  -volname "Recodeing" \
  -srcfolder "$DMG_ROOT" \
  -ov \
  -format UDZO \
  "$DMG_PATH"

if [[ -n "${RECODE_MAC_SIGN_IDENTITY:-}" ]]; then
  "$ROOT_DIR/scripts/macos-signing.sh" sign dmg "$DMG_PATH"
  "$ROOT_DIR/scripts/macos-signing.sh" notarize "$DMG_PATH"
  "$ROOT_DIR/scripts/macos-signing.sh" verify dmg "$DMG_PATH"
fi

(cd "$OUT" && shasum -a 256 "$DMG_NAME" >"$DMG_NAME.sha256")
cat "$OUT/$DMG_NAME.sha256"

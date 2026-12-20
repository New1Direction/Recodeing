#!/usr/bin/env bash
# Developer ID signing and notarization for the Mac release. It stays off until all six Apple
# secrets are in GitHub; docs/RELEASING.md has the owner's checklist and the limits.
#
# Usage:
#   scripts/macos-signing.sh mode                       prints adhoc or developer-id
#   scripts/macos-signing.sh sign app <Recodeing.app>   signs inside out, hardened runtime
#   scripts/macos-signing.sh sign cli <recode>
#   scripts/macos-signing.sh notarize <Recodeing.app | recode>
#   scripts/macos-signing.sh verify app <Recodeing.app>
#   scripts/macos-signing.sh verify cli <recode>
#
# Settings are environment variables. They are named here and never printed.
#   mode      the six secrets below (SECRETS)
#   sign      RECODE_MAC_SIGN_IDENTITY: the certificate's SHA-1 or full name.
#             RECODE_MAC_SIGN_KEYCHAIN: optional, the only keychain to look in.
#   notarize  RECODE_NOTARY_KEY_FILE (the .p8 file), APPLE_NOTARY_KEY_ID, APPLE_NOTARY_ISSUER_ID
#   verify    APPLE_TEAM_ID
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ENTITLEMENTS="$ROOT_DIR/packaging/macos/Recodeing.entitlements"
SECRETS=(
  APPLE_DEVELOPER_ID_CERT_P12_BASE64
  APPLE_DEVELOPER_ID_CERT_PASSWORD
  APPLE_TEAM_ID
  APPLE_NOTARY_KEY_P8_BASE64
  APPLE_NOTARY_KEY_ID
  APPLE_NOTARY_ISSUER_ID
)
# Signing identifiers of the programs inside the app, and of the command: dev.recodeing.recode.
IDENTIFIER_PREFIX="dev.recodeing."
# How long to wait for Apple's notary service before failing the release.
NOTARY_TIMEOUT="1h"
# A ticket can take a moment to appear after Apple accepts a submission.
TICKET_TRIES=3
TICKET_WAIT_SECONDS=30

die() {
  printf 'macos-signing: %s\n' "$*" >&2
  exit 1
}

usage() {
  cat >&2 <<'USAGE'
usage: scripts/macos-signing.sh mode
       scripts/macos-signing.sh sign app|cli|dmg <path>
       scripts/macos-signing.sh notarize <path>
       scripts/macos-signing.sh verify app|cli|dmg <path>
USAGE
  exit 2
}

# The names among the arguments whose variable is unset or empty, as "A, B".
missing_names() {
  local name list=""
  for name in "$@"; do
    if [[ -z "${!name:-}" ]]; then
      list="${list:+$list, }$name"
    fi
  done
  printf '%s' "$list"
}

cmd_mode() {
  local name set_count=0 missing
  for name in "${SECRETS[@]}"; do
    if [[ -n "${!name:-}" ]]; then
      set_count=$((set_count + 1))
    fi
  done
  missing="$(missing_names "${SECRETS[@]}")"
  if [[ "$set_count" -eq 0 ]]; then
    echo "Mac signing skipped: the Apple signing secrets are not set, so the Mac app is signed ad hoc as before." >&2
    echo adhoc
    return
  fi
  if [[ -n "$missing" ]]; then
    die "Mac signing stopped: some Apple signing secrets are set and some are not. Missing: $missing. Add the missing ones, or delete all six to go back to ad hoc signing (docs/RELEASING.md)."
  fi
  local bad=""
  if [[ ! "$APPLE_TEAM_ID" =~ ^[A-Z0-9]{10}$ ]]; then
    bad="$bad APPLE_TEAM_ID is not a team ID (10 capital letters and digits)."
  fi
  if [[ ! "$APPLE_NOTARY_KEY_ID" =~ ^[A-Za-z0-9]+$ ]]; then
    bad="$bad APPLE_NOTARY_KEY_ID is not a key ID (letters and digits only)."
  fi
  local hex4='[0-9a-fA-F]{4}'
  if [[ ! "$APPLE_NOTARY_ISSUER_ID" =~ ^[0-9a-fA-F]{8}-$hex4-$hex4-$hex4-[0-9a-fA-F]{12}$ ]]; then
    bad="$bad APPLE_NOTARY_ISSUER_ID is not an issuer ID (a UUID)."
  fi
  if [[ -n "$bad" ]]; then
    die "Mac signing stopped:$bad"
  fi
  echo "Mac signing on: all six Apple signing secrets are set, so the release signs with Developer ID and notarizes." >&2
  echo developer-id
}

codesign_with_identity() {
  local target="$1"
  shift
  local args=(--force --timestamp --options runtime --sign "$RECODE_MAC_SIGN_IDENTITY")
  if [[ -n "${RECODE_MAC_SIGN_KEYCHAIN:-}" ]]; then
    args+=(--keychain "$RECODE_MAC_SIGN_KEYCHAIN")
  fi
  codesign "${args[@]}" "$@" "$target"
}

cmd_sign() {
  local kind="${1:-}" target="${2:-}"
  [[ -n "$kind" && -n "$target" ]] || usage
  if [[ -z "${RECODE_MAC_SIGN_IDENTITY:-}" ]]; then
    die "RECODE_MAC_SIGN_IDENTITY is not set; nothing was signed"
  fi
  case "$kind" in
    cli)
      [[ -f "$target" ]] || die "no program at $target"
      codesign_with_identity "$target" --identifier "$IDENTIFIER_PREFIX$(basename "$target")"
      ;;
    dmg)
      [[ -f "$target" ]] || die "no disk image at $target"
      codesign_with_identity "$target" --identifier "${IDENTIFIER_PREFIX}dmg"
      ;;
    app)
      [[ -f "$target/Contents/Info.plist" ]] || die "no app at $target"
      local main exe
      main="$(plutil -extract CFBundleExecutable raw -o - "$target/Contents/Info.plist")"
      # Inside out: every other program in the app first, then the app itself, which signs the
      # main program with the app's entitlements and seals everything else. The app holds no
      # nested bundles; codesign refuses to seal one that is unsigned, so a new one would stop
      # the release rather than ship unsigned.
      while IFS= read -r -d '' exe; do
        [[ "$exe" == "$target/Contents/MacOS/$main" ]] && continue
        codesign_with_identity "$exe" --identifier "$IDENTIFIER_PREFIX$(basename "$exe")"
      done < <(find "$target/Contents" -type f -perm -u+x -print0)
      codesign_with_identity "$target" --entitlements "$ENTITLEMENTS"
      ;;
    *) usage ;;
  esac
}

json_field() {
  plutil -extract "$1" raw -o - "$2" 2>/dev/null || true
}

notary() {
  xcrun notarytool "$@" --key "$RECODE_NOTARY_KEY_FILE" --key-id "$APPLE_NOTARY_KEY_ID" \
    --issuer "$APPLE_NOTARY_ISSUER_ID"
}

# Runs a check that reads Apple's ticket, trying again while the ticket may not be visible yet.
with_ticket_retries() {
  local what="$1" try
  shift
  for ((try = 1; try <= TICKET_TRIES; try++)); do
    if "$@"; then
      return 0
    fi
    if ((try < TICKET_TRIES)); then
      echo "$what failed (try $try of $TICKET_TRIES); trying again in ${TICKET_WAIT_SECONDS}s." >&2
      sleep "$TICKET_WAIT_SECONDS"
    fi
  done
  die "$what failed $TICKET_TRIES times"
}

cmd_notarize() {
  local target="${1:-}"
  [[ -n "$target" ]] || usage
  local missing
  missing="$(missing_names RECODE_NOTARY_KEY_FILE APPLE_NOTARY_KEY_ID APPLE_NOTARY_ISSUER_ID)"
  [[ -z "$missing" ]] || die "cannot notarize, not set: $missing"
  [[ -f "$RECODE_NOTARY_KEY_FILE" ]] || die "RECODE_NOTARY_KEY_FILE names no file"
  [[ -e "$target" ]] || die "nothing to notarize at $target"

  local name work status id rc submit_path
  name="$(basename "$target")"
  work="$(mktemp -d)"
  # shellcheck disable=SC2064 # the path is fixed now, on purpose
  trap "rm -rf '$work'" EXIT
  if [[ "$target" == *.dmg ]]; then
    submit_path="$target"
  else
    ditto -c -k --keepParent "$target" "$work/$name.zip"
    submit_path="$work/$name.zip"
  fi
  echo "Sending $name to Apple's notary service and waiting (at most $NOTARY_TIMEOUT)."
  set +e
  notary submit "$submit_path" --wait --timeout "$NOTARY_TIMEOUT" --output-format json \
    >"$work/result.json"
  rc=$?
  set -e
  status="$(json_field status "$work/result.json")"
  id="$(json_field id "$work/result.json")"
  echo "Notary result for $name: ${status:-unknown} (submission ${id:-unknown})"
  if [[ "$status" != "Accepted" ]]; then
    if [[ -n "$id" ]]; then
      notary log "$id" || echo "The notary log could not be fetched." >&2
    fi
    die "Apple did not accept $name (status ${status:-unknown}, notarytool exit $rc). The log above says why."
  fi
  if [[ "$rc" -ne 0 ]]; then
    die "notarytool reported Accepted but exited $rc; stopping because the outcome is unclear"
  fi
  if [[ "$target" == *.app || "$target" == *.dmg ]]; then
    with_ticket_retries "Stapling the ticket to $name" xcrun stapler staple "$target"
  fi
}

# Checks that the code at $1 carries a Developer ID signature from APPLE_TEAM_ID, with the
# hardened runtime and a secure timestamp. Prints none of the signature, which names the owner.
check_signer() {
  local info
  info="$(codesign -dv --verbose=2 "$1" 2>&1)" || die "codesign cannot read the signature of $1"
  grep -qxF "TeamIdentifier=$APPLE_TEAM_ID" <<<"$info" ||
    die "$1 is not signed by the team in APPLE_TEAM_ID"
  grep -q '^Authority=Developer ID Application: ' <<<"$info" ||
    die "$1 is not signed with a Developer ID Application certificate"
  grep -Eq '^CodeDirectory .*flags=0x[0-9a-f]+\([^)]*runtime' <<<"$info" ||
    die "$1 is signed without the hardened runtime"
  grep -q '^Timestamp=' <<<"$info" || die "$1 has no secure timestamp"
}

cmd_verify() {
  local kind="${1:-}" target="${2:-}"
  [[ -n "$kind" && -n "$target" ]] || usage
  [[ -n "${APPLE_TEAM_ID:-}" ]] || die "APPLE_TEAM_ID is not set, so the signer cannot be checked"
  [[ -e "$target" ]] || die "nothing to check at $target"
  case "$kind" in
    app)
      codesign --verify --strict --deep --verbose=2 "$target" || die "codesign rejects $target"
      local out rc=0
      out="$(spctl -a -t exec -vv "$target" 2>&1)" || rc=$?
      # The origin= line is the certificate's name, which is the owner's name; it is not printed.
      printf '%s\n' "$out" | grep -v '^origin=' || true
      if [[ "$rc" -ne 0 || "$out" != *"source=Notarized Developer ID"* ]]; then
        die "Gatekeeper does not accept $target as notarized Developer ID software"
      fi
      xcrun stapler validate "$target" || die "$target has no valid stapled ticket"
      check_signer "$target"
      ;;
    cli)
      codesign --verify --strict --verbose=2 "$target" || die "codesign rejects $target"
      check_signer "$target"
      # A bare program cannot hold a stapled ticket; Gatekeeper looks its ticket up online.
      with_ticket_retries "The online notarization check of $(basename "$target")" \
        codesign --verify --check-notarization -R=notarized "$target"
      ;;
    dmg)
      codesign --verify --strict --verbose=2 "$target" || die "codesign rejects $target"
      xcrun stapler validate "$target" || die "$target has no valid stapled ticket"
      check_signer "$target"
      ;;
    *) usage ;;
  esac
  echo "Checked $target: Developer ID, hardened runtime, timestamp, notarized."
}

case "${1:-}" in
  mode) cmd_mode ;;
  sign) cmd_sign "${2:-}" "${3:-}" ;;
  notarize) cmd_notarize "${2:-}" ;;
  verify) cmd_verify "${2:-}" "${3:-}" ;;
  *) usage ;;
esac

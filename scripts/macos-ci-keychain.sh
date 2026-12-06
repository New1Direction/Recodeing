#!/usr/bin/env bash
# The throwaway keychain for a signed Mac release. Runs only on a GitHub-hosted Mac runner: it
# changes the keychain search list, so it refuses to run on anyone's own Mac.
#
# Usage:
#   scripts/macos-ci-keychain.sh create
#       Makes a keychain in $RUNNER_TEMP with a random password, imports the Developer ID
#       certificate into it, writes the notary key to a file next to it, and puts identity=,
#       keychain= and notary-key-file= in $GITHUB_OUTPUT.
#   scripts/macos-ci-keychain.sh delete
#       Deletes that keychain and both key files. Safe to run after a create that failed.
#
# Reads APPLE_DEVELOPER_ID_CERT_P12_BASE64, APPLE_DEVELOPER_ID_CERT_PASSWORD, APPLE_TEAM_ID and
# APPLE_NOTARY_KEY_P8_BASE64. Prints none of them, and masks the certificate's name and hash.
set -euo pipefail

die() {
  printf 'macos-ci-keychain: %s\n' "$*" >&2
  exit 1
}

if [[ "${GITHUB_ACTIONS:-}" != true || "${RUNNER_ENVIRONMENT:-}" != github-hosted ||
  -z "${RUNNER_TEMP:-}" || "$(uname -s)" != Darwin ]]; then
  die "runs only in GitHub Actions on a GitHub-hosted Mac runner; nothing was changed"
fi

DIR="${RUNNER_TEMP:?}/recode-signing"
KEYCHAIN="$DIR/signing.keychain-db"
# The keychain locks itself after this long, which is longer than any job may run.
LOCK_AFTER_SECONDS=21600

# Puts the new keychain first in the user search list, keeping the ones already there.
add_to_search_list() {
  local line list=()
  while IFS= read -r line; do
    line="${line#"${line%%[![:space:]]*}"}"
    line="${line#\"}"
    line="${line%\"}"
    if [[ -n "$line" ]]; then
      list+=("$line")
    fi
  done < <(security list-keychains -d user)
  security list-keychains -d user -s "$KEYCHAIN" ${list[@]+"${list[@]}"}
}

# Decodes base64 from the variable named $1 into the file $2, readable only by this user.
decode_to() {
  local name="$1" file="$2"
  # macOS base64 accepts bad input without an error, so the alphabet is checked first.
  [[ "${!name}" =~ ^[A-Za-z0-9+/=[:space:]]+$ ]] || die "$name is not base64"
  (umask 077 && printf '%s' "${!name}" | base64 --decode >"$file") ||
    die "$name could not be decoded"
  [[ -s "$file" ]] || die "$name decodes to nothing"
}

create() {
  local name missing=""
  for name in APPLE_DEVELOPER_ID_CERT_P12_BASE64 APPLE_DEVELOPER_ID_CERT_PASSWORD APPLE_TEAM_ID \
    APPLE_NOTARY_KEY_P8_BASE64; do
    if [[ -z "${!name:-}" ]]; then
      missing="${missing:+$missing, }$name"
    fi
  done
  [[ -z "$missing" ]] || die "not set: $missing"
  [[ ! -e "$DIR" ]] || die "$DIR already exists; was the keychain created twice?"
  mkdir -m 700 "$DIR"

  local password
  password="$(openssl rand -hex 32)"
  echo "::add-mask::$password"
  security create-keychain -p "$password" "$KEYCHAIN"
  security set-keychain-settings -lut "$LOCK_AFTER_SECONDS" "$KEYCHAIN"
  security unlock-keychain -p "$password" "$KEYCHAIN"

  decode_to APPLE_DEVELOPER_ID_CERT_P12_BASE64 "$DIR/certificate.p12"
  security import "$DIR/certificate.p12" -k "$KEYCHAIN" -f pkcs12 \
    -P "$APPLE_DEVELOPER_ID_CERT_PASSWORD" -T /usr/bin/codesign >/dev/null ||
    die "the certificate did not import. Is APPLE_DEVELOPER_ID_CERT_PASSWORD the password it was exported with?"
  rm -f "$DIR/certificate.p12"
  # Lets codesign use the key without a password dialog, which a runner cannot answer.
  security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$KEYCHAIN" \
    >/dev/null
  add_to_search_list

  local found matches count hash cert_name
  found="$(security find-identity -v -p codesigning "$KEYCHAIN")"
  matches="$(grep -F '"Developer ID Application: ' <<<"$found" | grep -F "($APPLE_TEAM_ID)\"" || true)"
  count="$(grep -c . <<<"$matches" || true)"
  if [[ "$count" -ne 1 ]]; then
    die "the certificate holds $count valid Developer ID Application identities for the team in APPLE_TEAM_ID, not 1. It must be a Developer ID Application certificate (not Apple Development or Developer ID Installer), unexpired, exported with its private key."
  fi
  hash="$(awk '{print $2}' <<<"$matches")"
  cert_name="$(sed -E 's/^[^"]*"(.*)"$/\1/' <<<"$matches")"
  # The name on the certificate is the owner's name; keep it and the hash out of the log.
  echo "::add-mask::$cert_name"
  echo "::add-mask::$hash"

  decode_to APPLE_NOTARY_KEY_P8_BASE64 "$DIR/notary-key.p8"
  grep -q -- '-----BEGIN PRIVATE KEY-----' "$DIR/notary-key.p8" ||
    die "APPLE_NOTARY_KEY_P8_BASE64 does not decode to a .p8 private key"

  {
    echo "identity=$hash"
    echo "keychain=$KEYCHAIN"
    echo "notary-key-file=$DIR/notary-key.p8"
  } >>"${GITHUB_OUTPUT:?}"
  echo "Signing keychain ready, with one Developer ID Application identity for the team."
}

delete() {
  local deleted=1
  if [[ -f "$KEYCHAIN" ]]; then
    security delete-keychain "$KEYCHAIN" || deleted=0
  fi
  # The key files go even when the keychain could not be deleted.
  rm -rf "${DIR:?}"
  [[ "$deleted" == 1 ]] || die "could not delete the signing keychain; the key files are deleted"
  echo "Deleted the signing keychain and the key files."
}

case "${1:-}" in
  create) create ;;
  delete) delete ;;
  *)
    echo "usage: $0 create|delete" >&2
    exit 2
    ;;
esac

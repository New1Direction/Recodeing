#!/usr/bin/env bash
# 1-Command Interactive Live Launch Configurator (`scripts/configure-live-launch.sh`).
#
# Safely configures (with hidden `read -r -s` input — NEVER echoing secret values or writing
# secrets to git):
#   1. Custom Domain (`site/CNAME` + exact GitHub Pages DNS records)
#   2. Apple Developer ID `.dmg` Notarization (`APPLE_*` 6 GitHub Actions secrets)
#   3. Package & Editor Marketplaces (`NPM_TOKEN`, `VSCE_PAT`, `OVSX_PAT`, `HOMEBREW_TAP_TOKEN`)
#
# Usage:
#   ./scripts/configure-live-launch.sh                  # interactive menu for all 3 sections
#   ./scripts/configure-live-launch.sh --domain foo.com # set site/CNAME and print DNS instructions
#   ./scripts/configure-live-launch.sh --apple          # Apple Developer ID + Notary secrets only
#   ./scripts/configure-live-launch.sh --marketplaces   # npm / VS Code / OpenVSX / Homebrew tokens
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO="${RECODE_GH_REPO:-New1Direction/Recodeing}"

put_gh_secret_hidden() {
  local name="$1" prompt_label="$2"
  printf "  %s (typing hidden, Enter to skip): " "$prompt_label"
  local val=""
  read -r -s val || true
  echo ""
  if [[ -z "$val" ]]; then
    echo "    -> skipped $name"
    return 0
  fi
  printf '%s' "$val" | gh secret set "$name" --repo "$REPO"
  unset val
  echo "    -> set GitHub secret $name on $REPO"
}

put_gh_secret_plain() {
  local name="$1" prompt_label="$2"
  printf "  %s (Enter to skip): " "$prompt_label"
  local val=""
  read -r val || true
  if [[ -z "$val" ]]; then
    echo "    -> skipped $name"
    return 0
  fi
  printf '%s' "$val" | gh secret set "$name" --repo "$REPO"
  echo "    -> set GitHub secret $name on $REPO"
}

put_gh_secret_file_b64() {
  local name="$1" prompt_label="$2"
  printf "  %s (file path, Enter to skip): " "$prompt_label"
  local fpath=""
  read -r fpath || true
  fpath="${fpath/#\~/$HOME}"
  if [[ -z "$fpath" ]]; then
    echo "    -> skipped $name"
    return 0
  fi
  if [[ ! -f "$fpath" ]]; then
    echo "    ! file not found: $fpath (skipped $name)" >&2
    return 1
  fi
  base64 <"$fpath" | tr -d '\r\n' | gh secret set "$name" --repo "$REPO"
  echo "    -> encoded & set GitHub secret $name on $REPO"
}

configure_domain() {
  local domain="${1:-}"
  echo ""
  echo "=== [1/3] Custom Domain (GitHub Pages site/CNAME) ==="
  if [[ -z "$domain" ]]; then
    printf "  Enter custom domain (e.g. recodeing.com, or Enter to skip): "
    read -r domain || true
  fi
  domain="$(printf '%s' "$domain" | tr '[:upper:]' '[:lower:]' | sed -E 's|^https?://||; s|/.*$||; s/[[:space:]]+//g')"
  if [[ -z "$domain" ]]; then
    echo "    -> skipped custom domain (currently serving at new1direction.github.io/Recodeing/)"
    return 0
  fi
  if [[ ! "$domain" =~ ^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$ ]]; then
    echo "    ! invalid domain '$domain'" >&2
    return 1
  fi
  printf '%s\n' "$domain" >"$ROOT_DIR/site/CNAME"
  echo "    -> wrote $domain to site/CNAME"
  echo ""
  echo "  Add these DNS records at your registrar, then commit & push site/CNAME:"
  echo "    Apex domain ($domain) A records:"
  echo "      185.199.108.153"
  echo "      185.199.109.153"
  echo "      185.199.110.153"
  echo "      185.199.111.153"
  echo "    Subdomain (www.$domain) CNAME record:"
  echo "      new1direction.github.io"
}

configure_apple() {
  echo ""
  echo "=== [2/3] Apple Developer ID Signing & Notarized .dmg Releases ==="
  echo "  Requires an Apple Developer Program account (https://developer.apple.com/account)."
  echo "  Note: all 6 APPLE_* secrets must be set together so release.yml signs & notarizes .dmg files."
  printf "  Configure Apple Developer ID & Notary secrets on %s now? [y/N]: " "$REPO"
  local ans=""
  read -r ans || true
  if [[ ! "$ans" =~ ^[Yy]$ ]]; then
    echo "    -> skipped Apple notarization secrets"
    return 0
  fi
  put_gh_secret_file_b64 "APPLE_DEVELOPER_ID_CERT_P12_BASE64" "Path to exported Developer ID Application .p12"
  put_gh_secret_hidden "APPLE_DEVELOPER_ID_CERT_PASSWORD" "Export password for .p12"
  put_gh_secret_plain "APPLE_TEAM_ID" "10-character Apple Team ID (e.g. ABCDE12345)"
  put_gh_secret_file_b64 "APPLE_NOTARY_KEY_P8_BASE64" "Path to App Store Connect AuthKey_XXXX.p8"
  put_gh_secret_plain "APPLE_NOTARY_KEY_ID" "App Store Connect Key ID (10 chars)"
  put_gh_secret_plain "APPLE_NOTARY_ISSUER_ID" "App Store Connect Issuer UUID"
}

configure_marketplaces() {
  echo ""
  echo "=== [3/3] Automated Package & Editor Marketplaces ==="
  printf "  Configure npm / VS Code / OpenVSX / Homebrew tokens on %s now? [y/N]: " "$REPO"
  local ans=""
  read -r ans || true
  if [[ ! "$ans" =~ ^[Yy]$ ]]; then
    echo "    -> skipped marketplace tokens"
    return 0
  fi
  put_gh_secret_hidden "NPM_TOKEN" "NPM_TOKEN (https://www.npmjs.com/settings/~/tokens)"
  put_gh_secret_hidden "VSCE_PAT" "VSCE_PAT (Azure DevOps Marketplace PAT)"
  put_gh_secret_hidden "OVSX_PAT" "OVSX_PAT (https://open-vsx.org/user-settings/tokens)"
  put_gh_secret_hidden "HOMEBREW_TAP_TOKEN" "HOMEBREW_TAP_TOKEN (GitHub PAT for New1Direction/homebrew-tap)"
}

MODE="${1:---all}"
case "$MODE" in
  --domain)
    configure_domain "${2:-}"
    ;;
  --apple)
    configure_apple
    ;;
  --marketplaces)
    configure_marketplaces
    ;;
  --all|"")
    configure_domain ""
    configure_apple
    configure_marketplaces
    echo ""
    echo "Done! Run ./scripts/launch-preflight.sh anytime to audit live status."
    ;;
  *)
    echo "usage: $0 [--all | --domain <domain> | --apple | --marketplaces]" >&2
    exit 2
    ;;
esac

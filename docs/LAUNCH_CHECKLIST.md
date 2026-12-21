# Consumer & Business Launch Checklist

**This is a draft that was never sent.** It was written when Recodeing was pitched as an app builder with paid plans, before the product was narrowed to the developer agent. The speeds in it are not measured and the install commands are not published. The trial gateway and paid plans it described have been removed from the repository. The [README](../README.md) says what holds today.

Everything required to ship **Recodeing** to everyday consumers (notarized `.dmg`) is wired into the repository.

Run the **1-command interactive hidden-input configurator** (never echoes secret values or writes secrets to git) and preflight doctor anytime:

```sh
./scripts/configure-live-launch.sh   # Interactive wizard: Custom Domain, Apple Notarization & Marketplaces
./scripts/launch-preflight.sh        # Audit configured GitHub secrets (names only) & the custom domain
```

---

## 1. Turn On Apple Developer ID Signing & Notarized `.dmg` Releases

When all 6 secrets below are set in **GitHub → Settings → Secrets and variables → Actions**, `.github/workflows/release.yml` automatically signs, notarizes, and staples both `Recodeing-aarch64-apple-darwin.dmg`, `Recodeing-x86_64-apple-darwin.dmg`, `Recodeing.app`, and `recode` so macOS Gatekeeper opens them with zero warnings:

```sh
# 1. Export your "Developer ID Application" certificate + private key from Keychain Access as Cert.p12:
base64 -i Cert.p12 | tr -d '\n' | gh secret set APPLE_DEVELOPER_ID_CERT_P12_BASE64
gh secret set APPLE_DEVELOPER_ID_CERT_PASSWORD
gh secret set APPLE_TEAM_ID   # e.g. 10-character Apple Team ID

# 2. Create an App Store Connect API Key (.p8) with Developer/App Manager role for notarytool:
base64 -i AuthKey_XXXXXXXXXX.p8 | tr -d '\n' | gh secret set APPLE_NOTARY_KEY_P8_BASE64
gh secret set APPLE_NOTARY_KEY_ID
gh secret set APPLE_NOTARY_ISSUER_ID
```

---

## 2. Turn On Automated Package & Editor Marketplaces

Set any of these optional GitHub Actions secrets once; every tagged `vX.Y.Z` release publishes to them automatically:

```sh
gh secret set NPM_TOKEN            # Publishes `npx recodeing@latest` with Sigstore provenance
gh secret set HOMEBREW_TAP_TOKEN   # Updates Formula/recode.rb in New1Direction/homebrew-tap
gh secret set VSCE_PAT             # Publishes recodeing-<ver>.vsix to VS Code Marketplace
gh secret set OVSX_PAT             # Publishes recodeing-<ver>.vsix to OpenVSX (Cursor & Windsurf)
```

---

## 3. Attach Your Custom Domain

Point your domain's DNS (`A` / `CNAME`) to GitHub Pages and add `site/CNAME`:

```sh
echo "recodeing.com" > site/CNAME
```

---

## Limits

- **Apple notarization requires all 6 secrets:** If none of the 6 `APPLE_*` secrets are set, macOS releases continue building with ad-hoc code signatures; if some (but not all 6) are set, the release fails closed rather than shipping partially signed binaries.

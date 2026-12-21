# Consumer & Business Launch Checklist

**This is a draft that was never sent.** It was written when Recodeing was pitched as an app builder with paid plans, before the product was narrowed to the developer agent. The speeds in it are not measured, the prices are not for sale, and the install commands are not published. The [README](../README.md) says what holds today.

Everything required to ship **Recodeing** to everyday consumers (notarized `.dmg` + zero-key Browser/Desktop trial) and business buyers (`$20/mo` Pro Builder + `$39/seat` Team Control) is wired into the repository.

Run the **1-command interactive hidden-input configurator** (never echoes secret values or writes secrets to git) and preflight doctor anytime:

```sh
./scripts/configure-live-launch.sh   # Interactive wizard: Cloudflare Gateway, Custom Domain, Apple Notarization & Marketplaces
./scripts/launch-preflight.sh        # Audit configured GitHub secrets (names only), custom domain & live gateway status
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

## 4. Deploy the "First 3 Builds Free" + Stripe `$20/mo` Pro Gateway (`cloud/trial-gateway/`)

The zero-dependency Cloudflare Worker in `cloud/trial-gateway/` gives brand-new visitors **3 free instant app builds** (with per-device quota + a hard global daily USD circuit breaker so abuse can never exceed your daily cap) and upgrades customers cleanly via **Stripe Checkout** (`$20/mo` Pro or `$39/seat` Business):

```sh
cd cloud/trial-gateway
npx wrangler kv namespace create RECODE_TRIAL_KV
# Paste the KV namespace id into wrangler.toml, then set secrets:
npx wrangler secret put UPSTREAM_API_KEY        # OpenRouter, Gemini, or Anthropic API key
npx wrangler secret put LICENSE_SIGNING_SECRET  # 32+ byte random HMAC secret (`openssl rand -hex 32`)
npx wrangler secret put STRIPE_SECRET_KEY       # sk_live_...
npx wrangler secret put STRIPE_WEBHOOK_SECRET   # whsec_...
npx wrangler secret put STRIPE_PRO_PRICE_ID     # price_... ($20/mo Pro plan)
npx wrangler secret put STRIPE_TEAM_PRICE_ID    # price_... ($39/seat Business plan)
npx wrangler deploy
```

Once deployed, users can connect the gateway in 1 click inside **Home → Instant Free Builds** (or pre-bake the Worker URL in `globalThis.__RECODE_TRIAL_GATEWAY__`).

---

## Limits

- **Apple notarization requires all 6 secrets:** If none of the 6 `APPLE_*` secrets are set, macOS releases continue building with ad-hoc code signatures; if some (but not all 6) are set, the release fails closed rather than shipping partially signed binaries.
- **Cloudflare KV eventual consistency:** Free-trial quota counters and `DAILY_FREE_BUILD_CAP` stored in Cloudflare KV are eventually consistent (~60s across distant edge PoPs), so concurrent bursts across multiple PoPs can slightly exceed `DAILY_FREE_BUILD_CAP` by a few requests; set a matching monthly hard spend limit on your upstream OpenRouter / Gemini / Anthropic API key as a hard backstop.
- **License revocation TTL:** `rc_pro_...` subscription tokens expire every 35 days and are checked against `revoked:<customer_id>` in KV on every request upon Stripe `customer.subscription.deleted` or non-active `customer.subscription.updated` webhooks.

# Recodeing Cloud: Phone → Isolated Cloud Workers → Verified Production

Run Recodeing's persistent **Bots** controller and **ImOrb (`orbd`)** together on one Linux cloud VM behind Tailscale HTTPS. Send work from your phone or laptop, close your laptop, get alerted when a staged preview is ready or live in production, and ship without PR ceremony—with protected paths automatically downgraded to PR-only.

## Architecture

1. **Single front door (phone + desktop):** `recode cloud serve` runs the responsive Bots UI and deterministic reconcile loop continuously with a persistent `0600` bearer token and an explicit Tailscale HTTPS origin allowlist (`--allow-origin https://<box>.<tailnet>.ts.net`).
2. **Dual worker backends (selectable per bot in Settings → Cloud):**
   - **Local jail (`local`):** Runs host `recode -x` workers inside isolated Git worktrees + sandbox jail, reusing your existing local CLIs/subscriptions (`claude`, `codex`, `opencode`).
   - **ImOrb Docker (`orbd`):** Runs workers inside colocated Linux Docker + nftables Orbs with hard USD spend caps (`orbd.max_micro_usd_per_task` / `max_micro_usd_per_day`), explicit HTTPS egress allowlists, independent fresh-sandbox verification, and authenticated Portal preview links. Uses deterministic `submission_key` (`root_goal_id`) reattachment so controller restarts never double-start or double-bill.
3. **3-tier No-PR Release Controller:**
   - **`pr_only`** (default): Existing push-branch + open-PR flow.
   - **`staged_promote`:** Serialized release queue integrates onto current base head (re-running `verify_command` if base moved), builds an immutable staged production deploy (`vercel deploy --prod --skip-domain --yes`), verifies staged HTTP health, and pings your phone for **1-tap Promote to Prod**.
   - **`auto_deploy`:** Same serialized integration + staged health verification, automatically promotes to production, probes live production health, and triggers an **ownership-checked automatic rollback** to `previous_deployment_id` if live health fails (refusing to roll back if a newer deployment already owns production).
   - **Protected path globs (`protected_globs`):** Any change touching sensitive paths (for example `migrations/**`, `solana/**`, `contracts/**`, `auth/**`, `payments/**`) is deterministically downgraded to `pr_only` even when the bot is set to `auto_deploy` or `staged_promote`.
4. **Phone push alerts:** Durable, deduplicated outbox (`bot_notifications`) sending alerts via `ntfy`, Discord, Slack, or generic JSON webhook when a staged preview is ready to promote, a release goes live, or a release fails/rolls back.

## 5-Minute Cloud Setup (Ubuntu/Debian + Tailscale)

Recommended starter VM: **4–8 vCPU, 16–32 GB RAM, 100–200 GB SSD** (Hetzner / DigitalOcean / AWS). Keep production hosting (Vercel / Cloudflare) separate from this dev VM.

```bash
# 1. On your Linux VM, clone Recodeing and install Tailscale + Docker + nftables
git clone https://github.com/New1Direction/Recodeing.git
cd Recodeing

# 2. Check your Tailscale HTTPS hostname (e.g. https://cloudbox.tail1234.ts.net)
tailscale status

# 3. Build recode + orbd, init ~/.orbd, create ~/.config/recode/cloud.env, and emit systemd units
bash scripts/cloud-setup.sh \
  --project /srv/my-app \
  --origin https://cloudbox.tail1234.ts.net \
  --port 7842

# 4. Add your API keys / VERCEL_TOKEN / RECODE_NOTIFY_URL (ntfy topic) to ~/.config/recode/cloud.env
chmod 600 ~/.config/recode/cloud.env
$EDITOR ~/.config/recode/cloud.env

# 5. Start all services and survive SSH logout
systemctl --user daemon-reload
systemctl --user enable --now orbd-egress orbd-agentd recode-cloud
sudo loginctl enable-linger "$USER"

# 6. Expose private Tailscale HTTPS (zero public ports open on the internet!)
tailscale serve --bg 7842

# 7. Grab your persistent phone bookmark URL (Add to Home Screen on iOS/Android)
journalctl --user -u recode-cloud -n 30 --no-pager
```

## Recommended Safety Preset for Real-Money Apps (e.g. `repo.ing`)

In **Bots → Settings → Cloud execution, no-PR delivery & phone alerts**:

- **Worker backend:** `orbd Docker` (or `Local jail`) with per-task cap `$2.00`, daily cap `$15.00`, egress `registry.npmjs.org`.
- **Delivery mode:** `No PR: Staged preview → 1-tap Promote` (gives zero-PR phone shipping while letting you eyeball the live staged build before promoting).
- **Deploy adapter:** `Vercel`, deploy token env var `VERCEL_TOKEN`, health path `/api/health`, rollback policy `Auto-rollback on failed health`.
- **Protected path globs:** `migrations/**, solana/**, contracts/**, auth/**, payments/**, scripts/**` (any diff touching these automatically falls back to a reviewed PR).
- **Push alerts:** `ntfy`, URL env var `RECODE_NOTIFY_URL`, dashboard link `https://cloudbox.tail1234.ts.net`.

## Live Portals, Puck Mobile Home, Always-On Boxes & Mac Satellites

Open **Bots → Cloud** from your phone or desktop for one unified control room:

- **Puck ("What Needs Me?") & Voice:** Summarizes open approvals, staged previews ready to promote, active tasks, live portals, running Boxes, and online satellites across all Bots. Tap **Brief me** to hear the summary aloud, or **Voice** in Puck or any Bot composer to dictate instructions hands-free.
- **Live Portals + Tap-to-Comment (`/portal/{id}/`):** Expose any listening dev server port on your cloud host over authenticated Tailscale HTTPS (strictly restricted to loopback and local Docker bridge targets). Proxied HTML pages automatically include a floating **Comment** pill — tap any element on your phone to send its CSS selector, text snippet, viewport size, and comment straight back to the owning Bot.
- **1-Click Always-On Boxes (`/box/{slug}/`):** Host persistent internal tools (wikis, dashboards, APIs) on your cloud server backed by `systemd --user` (`Restart=always`, `PORT` + `HOST=127.0.0.1` injected automatically) with live HTTP health probes, log inspection, and **Edit by Chat** routed straight to the attached Bot.
- **Mac Mini / Remote Satellites (`orbd-runner`):** `recode cloud init-systemd` writes `orbd-runnerd.service` bound strictly to your private Tailscale IP (`:7700`). Mint a one-time enrollment token from **Cloud → + Enroll Mac Mini** (or `recode cloud satellite token --name mac-mini`) and run `scripts/mac-satellite.sh` on your Mac to install a persistent macOS LaunchAgent for `swift`/`xcodebuild` jobs.

## CLI Reference

```bash
recode cloud serve --project /srv/app --port 7842 --allow-origin https://box.tail.ts.net
recode cloud status [--json]
recode cloud init-systemd --project /srv/app --allow-origin https://box.tail.ts.net [--runnerd-bind 100.x.y.z:7700]
recode cloud satellite token --name mac-mini
recode cloud satellite list
```

## Limits

- **Single-operator private access, not multi-tenant SaaS.** `recode cloud serve` uses a single persistent `0600` bearer token and an explicit HTTPS origin allowlist designed for private Tailscale (`tailscale serve`) access. Do not expose it directly on the public internet without an authenticated proxy and per-user auth.
- **Linux Docker + nftables required for `orbd`.** The `orbd` worker backend requires a Linux host with Docker, nftables, and bridge netfilter (`orbd/docs/security-limitations.md`); containers are not full VMs. On macOS or hosts without Docker, use the `local` worktree + sandbox jail backend.
- **API keys required inside `orbd` Orbs.** Hardened `orbd` workers run through API-key model gateways (Anthropic API / OpenRouter) rather than local interactive CLI OAuth logins. To reuse local `claude`/`codex`/`opencode` CLI subscriptions, select the `local` worker backend.
- **Code rollback does not reverse external state.** Automatic or manual rollback restores the previous deployment artifact only; database migrations, external webhooks, or onchain transactions are not undone. Always list migration, payment, auth, and chain paths in `protected_globs` so edits touching them stay PR-only.
- **HTTP health checks are smoke checks, not exhaustive verification.** A 2xx response on `health_path` confirms the deployed service responds; it does not replace unit/integration tests (`verify_command`) or visual review of staged previews (`staged_promote`).


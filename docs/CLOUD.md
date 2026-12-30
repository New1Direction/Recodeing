# Recodeing Cloud: Phone → Isolated Cloud Workers → Verified Production

Run Recodeing's persistent **Bots** controller and **ImOrb (`orbd`)** together on one Linux cloud VM behind Tailscale HTTPS. Send work from your phone or laptop, close your laptop, get alerted when a staged preview is ready or live in production, and ship without PR ceremony—with protected paths automatically downgraded to PR-only.

## Architecture

1. **Single front door (phone + desktop):** `recode cloud serve` runs the responsive Bots UI and deterministic reconcile loop continuously with a persistent `0600` bearer token and an explicit Tailscale HTTPS origin allowlist (`--allow-origin https://<box>.<tailnet>.ts.net`).
2. **Dual worker backends (selectable per bot in Settings → Cloud):**
   - **Local jail (`local`):** Runs host `recode -x` workers inside isolated Git worktrees + sandbox jail, reusing your existing local CLIs/subscriptions (`claude`, `codex`, `opencode`).
   - **ImOrb Docker (`orbd`):** Runs workers inside colocated Linux Docker + nftables Orbs with USD spend caps ([below](#spend-caps)), explicit HTTPS egress allowlists, independent fresh-sandbox verification, and authenticated Portal preview links. Uses deterministic `submission_key` (`root_goal_id`) reattachment so controller restarts never double-start or double-bill.
3. **3-tier No-PR Release Controller:**
   - **`pr_only`** (default): Existing push-branch + open-PR flow.
   - **`staged_promote`:** Serialized release queue integrates onto current base head (re-running `verify_command` if base moved), looks at the files of that commit for credentials ([how](SAFETY.md#before-anything-is-pushed); anything else in the release's folder is removed), builds an immutable staged production deploy (`vercel deploy --prod --skip-domain --yes`), verifies staged HTTP health, and pings your phone for **1-tap Promote to Prod**.
   - **`auto_deploy`:** Same serialized integration + staged health verification, automatically promotes to production, probes live production health, and triggers an **ownership-checked automatic rollback** to `previous_deployment_id` if live health fails (refusing to roll back if a newer deployment already owns production).
   - **Protected path globs (`protected_globs`):** Any change touching sensitive paths (for example `migrations/**`, `solana/**`, `contracts/**`, `auth/**`, `payments/**`) is deterministically downgraded to `pr_only` even when the bot is set to `auto_deploy` or `staged_promote`.
4. **Phone push alerts:** Durable, deduplicated outbox (`bot_notifications`) sending alerts via `ntfy`, Discord, Slack, or generic JSON webhook when a staged preview is ready to promote, a release goes live, or a release fails/rolls back.

## A release and your checkout

A release moves the base branch forward to its commit, first on `origin` and then on this computer. When you have
that branch checked out, in the project or in a worktree of it, that folder goes along, so you go on from the release.
Before anything is pushed the bot looks whether it can. When something is in the way (`bots_base_in_use`), the release
waits in **Needs you** and says what:

| What is there | What to do |
| --- | --- |
| Changes that are not committed, also in files that the release does not touch | `git stash`, and `git stash pop` after the release |
| New files with the names of files that the release adds, also ignored ones | Move them away |
| A rebase of the branch that waits to be finished | `git rebase --abort` |
| The branch is checked out in several folders | Go to another branch in all but one |
| The release moves a submodule, and its folder is filled | `git switch --detach`; after the release go back and run `git submodule update` |

Then approve, and the same staged build goes on. With `auto_deploy` it asks you in this case too. New files that the
release does not have do not matter.

**Limits:** a commit of yours on the base branch ends a release that waits, as it does not fit on the branch any more. A
push takes time. When you change a file of the release meanwhile, your change stays, the release is on `origin`, and the
branch on this computer stays where it was; the item says so. The hooks of your repository run as for `git merge`
(`post-merge`).

## Spend caps

Two caps in **Settings → Cloud** hold for a bot's workers on either backend. They keep their old
names, `orbd.max_micro_usd_per_task` and `orbd.max_micro_usd_per_day`. A project added with **Add a project** gets
the cap per task you choose there, $5 if you choose none.

| Cap | How it is kept |
| --- | --- |
| Per task attempt | `orbd` gets it as `--max-usd`. A local worker gets it as its [spend ceiling](REFERENCE.md#a-ceiling-from-outside), so a request that could pass it is not sent. A lower `RECODE_MAX_COST_MICRO_USD` in the environment of the dashboard takes its place for both |
| Per UTC day | A worker starts only when its own cap still fits under what the day's workers count for |

A worker that ended counts at its cost, also when it failed. A live one, and one that ended without
its whole cost being known (cancelled, timed out, lost, or a model with no price), counts at the cap
it started with. So does a start that failed after it may have reached `orbd`. A worker that ran past
midnight counts in full on both days, because what it spent before and after is not known apart. A
model call that `orbd` lost counts at the most it could have cost, so the cost shown for such a run
is an upper bound. With only a daily cap, each worker gets a cap of $2, or the whole daily cap when
that is lower.

A run that `orbd` took just before the dashboard stopped is found again by its key and goes on. When
`orbd` has no such run after six minutes, the run counts as lost, at its cap, and its task fails.

**Limits.** The lead agent's runs are not under either cap; its requests count toward the bot's
request limits. A local worker keeps its cap only with a `recode` newer than v1.31.0, which is the
one that runs the bot. A local model needs a [declared price](REFERENCE.md#spend-ceiling), or a
capped worker stops with `spend_unpriced`. On the ChatGPT plan, Claude Code and Gemini CLI a
request's worst case is the model's longest reply, so a small cap can refuse the first request:
raise the cap, or clear it for a bot that uses only your plan. A run that started without a cap,
before you set one or before this version, has no upper bound: while it is live, and for the rest
of the UTC day it ended in if its cost stays unknown, a bot with a daily cap starts no more workers.
The bot asks you about it. A higher cap does not help then: wait, or remove the daily cap.

## Cloud Setup (Ubuntu/Debian + Tailscale)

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

## Preview links, What needs me, always-on apps and build Macs

Open **Bots → Cloud** from your phone or desktop for one unified control room:

- **What needs me & Voice:** Summarizes open approvals, staged previews ready to promote, active tasks, open preview links, running always-on apps and online build Macs across all Bots. Tap **Brief me** to hear the summary aloud, or **Voice** on Home or in any Bot composer to dictate instructions hands-free.
- **Preview links + tap to comment (`/portal/{id}/`):** Expose any listening dev server port on your cloud host over authenticated Tailscale HTTPS (strictly restricted to loopback and local Docker bridge targets). Proxied HTML pages automatically include a floating **Comment** pill — tap any element on your phone to send its CSS selector, text snippet, viewport size, and comment straight back to the owning Bot.
- **Always-on apps (`/box/{slug}/`):** Host persistent internal tools (wikis, dashboards, APIs) on your cloud server backed by `systemd --user` (`Restart=always`, `PORT` + `HOST=127.0.0.1` injected automatically) with live HTTP health probes, log inspection, and **Edit by Chat** routed straight to the attached Bot.
- **Build Macs (`orbd-runner`):** `recode cloud init-systemd` writes `orbd-runnerd.service` bound strictly to your private Tailscale IP (`:7700`). Mint a one-time enrollment token from **Cloud → Connect a Mac mini for builds** (or `recode cloud satellite token --name mac-mini`) and run `scripts/mac-satellite.sh` on your Mac to install a persistent macOS LaunchAgent for `swift`/`xcodebuild` jobs.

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


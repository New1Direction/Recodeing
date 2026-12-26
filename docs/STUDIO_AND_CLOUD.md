# App Studio, remote agents, Multiplayer & Phone Remote

Recodeing pairs its local CLI and OS sandbox with a calm visual **Studio** inside both the native macOS app (`Recodeing.app`) and the browser dashboard (`recode desktop`). Everything secondary lives inside the top-bar **✦ Studio** menu (or **`⌘K`**), so your workspace stays uncluttered until you open a tool.

![Recodeing v1.9 App Studio, remote agents, Multiplayer Rooms, and QR Phone Pairing architecture.](assets/studio-and-cloud.svg)

![Recodeing v1.9 App Studio running a multi-file coding turn alongside Live Split App Preview and RecodeDB.](assets/hero-studio-v19.png)

![The remote agents window, with dirty-tree teleportation, beside QR Phone Pairing.](assets/cloud-orbs-and-phone.png)

---

## 1. Zero-Repo App Studio & Built-In Full-Stack Database

You do not need an existing Git repository, Postgres server, or API keys to build a working full-stack application:

1. Click **✨ New App** in the top bar (or press **`⌘K`** → *New App*).
2. Describe what you want to build. Recodeing scaffolds a clean project in `~/RecodeingApps/<slug>`, initializes Git automatically, and opens **Live Split App Preview** beside the chat.
3. **🎯 Tap to Edit:** Click **Tap to Edit** above the preview and click any button, card, or heading to attach its exact DOM selector and text to your next prompt.
4. **Closed-Loop Runtime Auto-Fix:** Uncaught JavaScript exceptions, `console.error` calls, and failed `fetch` requests inside the preview surface an **Auto-Fix Runtime Errors** banner and feed directly into headless Chrome visual audits.

### Persist data with `/recode-app-sdk.js`

Every app served in `/app-preview/` or `/published/{slug}/` automatically loads `window.RecodeDB` — a zero-setup JSON document + key-value database with real-time Server-Sent Events (`EventSource`) sync across tabs and devices:

```js
// Store and query documents in a named collection
const task = await RecodeDB.collection("tasks").insert({
  title: "Ship v1.9 docs",
  done: false,
});
await RecodeDB.collection("tasks").update(task.id, { done: true });
const allTasks = await RecodeDB.collection("tasks").list();

// Store simple key-value state
await RecodeDB.kv.set("theme", "midnight");

// Subscribe to live changes across browser tabs and paired phones
RecodeDB.subscribe((event) => {
  console.log("Database updated:", event);
});
```

Open the **Data** tab in the preview toolbar at any time to inspect collections and keys stored in your app database.

### Zero-Install Browser Studio: Real Local Folders & Live BYOK

Inside standalone [**Browser Studio**](https://new1direction.github.io/Recodeing/app/), click the **`📂 Open Local Folder · 🔑 Connect AI`** pill in the bottom-right corner to:

- **Mount a real folder on your laptop (`readwrite`):** Uses the browser File System Access API (`window.showDirectoryPicker({ mode: "readwrite" })`) in Chrome, Edge, or Arc so file edits and **✨ New App** creations write directly back to disk with zero CLI installed.
- **Connect your own live model (`sessionStorage` only):** Connect **Google Gemini**, **OpenRouter**, **Anthropic**, **OpenAI**, or **Local Ollama (`http://127.0.0.1:11434`)** directly from your browser tab—keys stay in `sessionStorage` and never transit a Recodeing proxy.

---

## 2. Visual Intake: Screen Snap, URL Blueprint & 2x Bake-Off

- **📸 Snap Screen & Draw-Over (`⌘⇧S` or macOS `◉` Menu Bar Orb):** Capture an interactive macOS screen region (`screencapture -i`) or snapshot the current preview into an HTML5 annotation canvas. Draw arrows, boxes, and callout labels before sending the image straight into chat.
- **🌐 URL Blueprint Cloner:** Paste any public `https://` URL in Visual Intake to extract its structural palette, typography, headings, and layout landmarks as a clean design brief.
- **⚡ 2x Parallel Bake-Off (`✦ Studio` → *2x Parallel Bake-Off*):** Spawn two isolated Git worktrees side by side to compare two models (for example Claude Opus vs. Gemini) or two UI directions with live side-by-side preview iframes, then promote the winner in one click.

---

## 3. Remote agents, Dirty-Tree Teleport & Webhooks

When you want tasks to keep running after you close your laptop:

- **☁️ Launch remote agents (`✦ Studio` → *Remote agents*, or Home → *Remote agent*):** Start an isolated agent for each task on **Fly.io Machines**, **remote SSH Docker hosts**, or **local Docker / worktrees** (`packaging/orb/Dockerfile`).
- **Zero-Mutation Dirty-Tree Teleportation:** Sync uncommitted tracked *and* untracked files into a remote agent (and pull its branch back) via a temporary-index Git bundle (`POST /api/orbs/{id}/sync`). Your working tree, staging index, and `HEAD` are never mutated during export.
- **GitHub, Linear & Webhook Triggers:** Add a trigger in the **Triggers** tab of **Remote agents**. Each trigger gets a webhook URL that carries a secret token, and a GitHub, Linear, or CI webhook sent to that URL starts its own remote agent. **Poll Now** on a GitHub trigger lists open issues with the trigger's label through `gh` and starts an agent for each new one. **Limits:** the token in the URL is all that is compared, so anyone who has the URL can start an agent; the request's signature is not checked. Only [Bots](BOTS.md) check a webhook's signature. **Poll Now** reads nothing from Linear.

For a dedicated 24/7 self-hosted Linux server behind Tailscale HTTPS with persistent background Bots, see [Self-Hosted Cloud Server](CLOUD.md).

---

## 4. Live Multiplayer, Librarian & 5-Chapter File Tour

- **👥 Live Multiplayer Rooms (`✦ Studio` → *Live Multiplayer Room*):** Generate a capability link (`/shared/{token}`) with read-only or comment permissions. Teammates see live SSE turn progress, presence avatars, and can leave `file:line` review notes that route straight back to your session — revocable in one click.
- **📚 External-Repo Librarian (`/librarian owner/repo question`):** Type `/librarian tokio-rs/axum how does Router::merge work?` in chat. Recodeing shallow-clones the upstream repository (`--filter=blob:none --no-checkout`) into an isolated read-only cache and answers with exact `file:line` citations.
- **🧭 5-Chapter Commit-Range File Tour (`✦ Studio` → *5-Chapter File Tour*):** Instead of reading diffs alphabetically, review any working tree or commit range in architectural order:
  1. *Entrypoints & Contracts*
  2. *Core Logic*
  3. *UI & Wiring*
  4. *Tests & Proofs*
  5. *Config & Build*

  Clicking any `file:line` badge jumps directly to that line in Cursor, VS Code, Zed, or Xcode, while external editor saves hot-reload the live preview automatically.

---

## 5. Proofs, Behavioral Pins & 1-Click Ship

- **🧾 Proof-Carrying Work Receipts, 1-Click Per-Turn Undo/Redo & Inline E2E Videos:** Completed turns summarize verified file edits, test/E2E exit codes, and metered spend, with a 1-click **`↩ Undo Turn` / `↪ Redo Turn`** button backed by content-addressed per-turn file + `.recode/app-db.json` checkpoints (`/api/undo*`, stored outside your project directory so `git status` stays untouched and non-Git `~/RecodeingApps/` folders undo cleanly). The agent also includes a built-in loopback-only `verify_ui` tool for headless Chromium desktop/mobile visual & console self-verification into `.recode/captures/`. Playwright, Cypress, Maestro, Vitest, Pytest, and `.recode/captures/` videos play inline in chat with HTTP `206` byte-range scrubbing, single-frame stepping, and **Grab frame to chat**.
- **🔌 1-Click Integrations Catalog (`✦ Studio` → *1-Click Integrations (MCP)*):** Install, pause, or remove verified MCP servers (`github`, `playwright`, `postgres`, `sqlite`, `linear`, `sentry`, `stripe`, `recode-tui`) in one click while keeping API tokens inside the owner-only (`0600`) `mcp-secrets.json` lockbox—never in `settings.json`.
- **📌 1-Click Behavioral Pins (`✦ Studio` → *Behavioral Pins*):** Pin critical DOM landmarks or shell assertions on any Work Receipt so future edits continuously verify zero regressions.
- **🧠 Verified Project Lessons (`✦ Studio` → *Project Lessons & Bounce*):** Save verified repository facts (`.recode/lessons.json`) that survive automatic context compaction.
- **🚀 1-Click Ship, Public URL Hosting & Shared Cloud `RecodeDB` (`🚀 Ship` button in the top bar):** Runs a preflight secret scan across changed files, publishes a capability-shared web app (`/published/{slug}/` + `.tar.gz`), deploys a live public `https://` URL via **GitHub Pages** (`gh`), **Cloudflare Pages** (`wrangler`), or **Vercel** (`vercel`), and optionally wires **Shared Multi-User Cloud `RecodeDB`** (either 1-click auto-provisioned **Cloudflare Worker KV** via `wrangler` or **BYO Supabase / REST URL**—zero app code changes and zero platform markup).
- **⬆️ 1-Click Self-Update & Hot-Relaunch (`⬆ Update to vX.Y.Z` top-bar pill & `✦ Studio` → *Check for Updates*):** Whenever a newer GitHub Release is available, an emerald **⬆ Update to vX.Y.Z** pill appears in the Studio top bar (and in macOS **Recodeing → Check for Updates…** and the `◉` Menu Bar Orb). One click downloads and SHA-256-verifies the official CLI and `Recodeing.app` bundles (`/api/update/apply`) and automatically relaunches `Recodeing.app` or hot-restarts `recode dashboard` on the same port and session token (`/api/update/relaunch`). When `recode update` finds that it was installed by Homebrew, it runs `brew upgrade recode` and then updates `Recodeing.app`. The Homebrew formula in this repository is not published yet, so no install takes that path today.
- **🧩 VS Code, Cursor & Windsurf Studio Extension (`integrations/vscode`):** Install `recodeing-1.31.0.vsix` (`python3 scripts/package_vscode.py`) for an in-editor Activity Bar Studio panel, **Fix Active Problems** (compiler/linter diagnostics repair), **5-Chapter File Tour**, **Run Task in a Background Worktree**, **Generate PR Proof Receipt**, and **⬆ 1-Click Update Recodeing**.
- **⚡ Live Dev-Server Proxy, Server Logs & Auto-Attach (`/api/dev-servers`, `/api/dev-servers/logs`, `/dev-proxy/{port}/*`):** Live App Preview automatically detects running Vite (`:5173`), Next.js (`:3000`), Astro (`:4321`), FastAPI (`:8000`), or custom localhost servers (and offers 1-click **Start Dev** with redacted live `stdout`/`stderr` **Logs** + **Fix Server Error in Chat**), proxying them same-origin with **Tap to Edit**, **Runtime Error Telemetry**, and **Phone Bridge** support.
- **🎬 Interactive Multi-Step `verify_ui` & Executable Plan Cards:** `verify_ui` executes real multi-step browser journeys (`click`, `fill`, `press`, `wait_for`, `assert_text`, `screenshot`) over local Chrome DevTools Protocol into `.recode/captures/` (PNG + `.mp4` inline proof), while **Plan** mode replies render interactive **Executable Plan** cards with checkboxes, inline step edits, and 1-click **Approve & Build**.
- **🔌 1-Click Model Readiness, Home Quick Connect & `Builder | Dev` Mode (`Home`, `Publish`, & `Models`):** Toggle between everyday **Builder** mode (Chat, Preview App, Phone QR, Publish, **Records & CSV** customer submission export, and 3 pre-built working business apps) and **Dev** mode anytime. Publish exports a local snapshot (`.tar.gz`) or deploys with your own `gh`, `wrangler` or `vercel` CLI; the hosted trial gateway and its one-click publish were removed.
- **✂️ Surgical Hunk Stage, Single-Line Undo & Zero-Turn `@file:line` / `@diff` / `@git` Mentions:** Stage or revert individual diff hunks, undo a single `+`/`-` line with content verification, click **Ask @line** to quote `@file:line` into Chat (expanded zero-turn alongside `@path:start-end`, `@diff`, and `@git`), and paste multi-line stack traces as clean removable chips.

---

## 6. QR Phone Pairing (`📱 Pair Phone`)

Test your live app on physical iPhone or Android hardware — or steer your Mac from the couch — without setting up a cloud server first:

1. Open **✦ Studio** → **QR Phone Pairing**.
2. Recodeing generates a crisp local ISO 18004 SVG QR code (no external QR service is contacted) for **Tailscale MagicDNS** (if running) or **Same Wi-Fi (LAN)**.
3. Point your phone camera at the QR code. The **single-use 5-minute pairing ticket** is consumed immediately and exchanged for a per-device `HttpOnly` cookie (`recode_phone_session`), opening **Pocket Remote** (`/mobile`).
4. From your phone you can tap **⚡ Open Live App on Phone** (testing real touch viewports and live `/recode-app-sdk.js` sync), run **📌 Behavioral Pins**, send prompts straight into your Mac chat, or launch a background **☁️ remote agent**.
5. Click **Revoke** beside any device — or **Stop Bridge & Revoke All** — to close the ephemeral bridge listener immediately (`0` open LAN ports by default).

---

## 7. Walk Away races: the tests decide

A race gives one task to two agents, each in a folder and on a branch of its own. When an agent is done,
Recodeing runs the project's tests on what it made: `cargo test`, `go test ./...`, `pytest -q` or `npm test`,
whichever fits the project. If the agent took that setup away, the project's own command is used.

| What an arm did | Can it win? |
| --- | --- |
| Its tests passed | Yes. The best score among these wins |
| Nothing says whether it works | Only if no arm passed, and it is then marked **Winner, untested** |
| Its tests failed, it changed nothing, or it did not finish | No |

The score comes from the tests, cost and time. Nobody wins while an arm is still running, and you can pick
any arm yourself, also before that. The tests run in the [sandbox](SAFETY.md): no network, and no writes
outside the arm's folder and the temp folder. Files they leave behind are removed, except those git ignores.

**Limits:** without the sandbox the tests do not run, and an arm counts as untested. So does one whose tests
take over 10 minutes, need a program that is not installed, or seem to need something the sandbox refuses.
An arm can change the tests themselves, which its diff shows. A project whose tests failed before the race has
no winner unless an arm fixes them. Runs outside a race are not tested, and their card says so.

## What a run may spend

Each remote agent and each Walk Away run has a limit in dollars, $5 when you give none.

| Who works | How the limit is kept |
| --- | --- |
| A remote agent on this computer, over SSH or on Fly.io | It is started with `recode --max-cost`, and sends no request that could pass the limit |
| Walk Away with Recodeing | The same |
| Walk Away with Claude Code | It is started with `--max-budget-usd`, and stops itself |
| Walk Away with OpenCode | It says what each step cost, and is stopped after the step that passes the limit |
| Walk Away with Codex | **It is not.** Codex says what it used only when it is done. The run says so at the start |

**Limits:** a `recode` on the other machine that is too old to know `--max-cost` does not start. A hosted fleet
is given the limit, and it is up to its server to keep it. Codex's tokens are priced from Recodeing's table, so
with a ChatGPT plan the amount is what the API would have cost. A cost that nobody can know, as when a run was
stopped or failed before it said one, is shown as unknown.

## Limits

- **Labs switch:** Phone pairing, shared rooms, jam links and preview links are off until you turn them on. Open **Labs** in the dashboard and turn on **Labs features**, or start with `RECODE_LABS=1`. While the switch is off their routes answer `403 labs_off` and their buttons are hidden. The choice is saved in `labs.json` in Recodeing's data folder; `RECODE_LABS=1` or `RECODE_LABS=0` sets it for one run, and the page then cannot change it. The switch covers routes by path, so it is not a sandbox: it keeps these features from running by accident, and each one keeps the limit listed on the Labs page once it is on.
- **Previews run on their own origin:** Live Preview, the dev-server proxy and bake-off previews are served on `http://localhost:PORT`, while the dashboard is on `http://127.0.0.1:PORT`. A browser treats those as different origins, so a script in the app being previewed cannot read the dashboard's session token or call its API. This rests on the browser's same-origin rule and is not authentication: a program on the same machine can still fetch the previewed files. `localhost` must reach the dashboard's listener, and previews do not load when the dashboard is opened under another host name (for example through `recode cloud serve`). Published apps (`/published/{slug}/`) and preview links are still served on the dashboard's origin.
- **Loopback-first Phone Bridge:** `recode dashboard` listens only on `127.0.0.1` until you explicitly open **Pair Phone**. The Phone Bridge expires automatically after 60 minutes (or when stopped) and requires Tailscale or same-LAN client isolation off (guest Wi-Fi networks that block peer-to-peer traffic should use Tailscale).
- **Single-node local, portable static & BYO Cloud App DB:** `/recode-app-sdk.js` stores up to 32 collections (500 documents each, 32 KiB per document) and 200 KV keys in local JSON storage (`0600`) when served by Recodeing, falls back to per-browser `localStorage` + `BroadcastChannel` on static hosts by default, and supports shared multi-user persistence when configured with a Cloudflare Worker KV or Supabase PostgREST endpoint (`globalThis.__RECODE_CLOUD_DB__`). Never embed a privileged Supabase `service_role` secret in client bundles—use only a public `anon` key with Row-Level Security (RLS) policies.
- **Browser Studio File System Access & CORS boundaries:** Direct local-disk read/write mounting requires a browser supporting `window.showDirectoryPicker` (Chromium-based browsers; Safari/Firefox use OPFS + `.zip` export), and Local Ollama browser calls require `OLLAMA_ORIGINS=*` when invoked from an HTTPS origin.
- **Host CLI prerequisites for remote targets:** Remote agents on Fly.io or an SSH Docker host, 1-click public URL deploys, and automated GitHub PR creation use your local `flyctl`, `ssh`, `docker`, `gh`, `wrangler`, or `vercel` binaries and logged-in credentials when selected.
- **SSRF & read-only boundaries:** URL Blueprint intake refuses loopback, RFC1918 private-network, and link-local addresses and parses HTML/CSS tokens without executing third-party scripts. External-Repo Librarian clones public HTTPS repositories read-only (up to 50 sparse-checkout files) and runs no shell commands.

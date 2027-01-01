# App Studio, remote agents, Multiplayer & Phone Remote

Recodeing pairs its local CLI and OS sandbox with a calm visual **Studio** inside both the native macOS app (`Recodeing.app`) and the browser dashboard (`recode desktop`). Everything secondary is in the **More** menu of the top bar (or **`⌘K`**), so your workspace stays uncluttered until you open a tool.

![Recodeing v1.9 App Studio, remote agents, Multiplayer Rooms, and QR Phone Pairing architecture.](assets/studio-and-cloud.svg)

![Recodeing v1.9 App Studio running a multi-file coding turn alongside Live Split App Preview and RecodeDB.](assets/hero-studio-v19.png)

![The remote agents window, with dirty-tree teleportation, beside Connect a phone.](assets/cloud-orbs-and-phone.png)

---

## 1. Zero-Repo App Studio & Built-In Full-Stack Database

You do not need an existing Git repository, Postgres server, or API keys to build a working full-stack application:

1. Press **New app** in the top bar (or press **`⌘K`** and choose *New app*).
2. Describe what you want to build. Recodeing scaffolds a clean project in `~/RecodeingApps/<slug>`, initializes Git automatically, and opens a live preview of the app beside the chat.
3. **Change a part:** Press **Change a part** above the preview and click any button, card, or heading. Its exact DOM selector and text go into the message box, where you write what should change.
4. **Errors:** Uncaught JavaScript exceptions, `console.error` calls, and failed `fetch` requests inside the preview are listed under it, with **Fix** for one and **Fix all**, and feed directly into headless Chrome visual audits.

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

Press **Data** above the preview at any time to look at the collections and keys in your app's database, and to download them.

### The browser version: a folder of your computer, and a model with your key

In the [browser version](https://new1direction.github.io/Recodeing/app/), press **Folder and model** in the bottom-right corner to:

- **Open a folder of your computer:** Uses the browser File System Access API (`window.showDirectoryPicker({ mode: "readwrite" })`) in Chrome, Edge, or Arc, so what you change and what **New app** makes is written into the folder at once. Up to 200 text files are opened, each up to 256 KB. A file that could not be written is named on the button and in the sheet.
- **Connect a model (`sessionStorage` only):** **Google Gemini**, **OpenRouter**, **Anthropic**, **OpenAI**, or **Ollama on this computer (`http://127.0.0.1:11434`)**, directly from your browser tab. The key stays in `sessionStorage` and never goes through a Recodeing proxy. The company charges you for what you use.

Remote agents, phones, shared rooms, two versions side by side, publishing, reading other pages and checks that run a
command need Recodeing on your computer. The browser version says so when you ask for one of them. Without a model it
answers with what you can do there, and makes an example of a change in its sample project only.

---

## 2. Draw on a screenshot, take the look of a page & 2x Bake-Off

- **Draw on a screenshot (`⌘⇧S` or macOS `◉` Menu Bar Orb):** Capture an interactive macOS screen region (`screencapture -i`), take a picture of the preview, or choose a file. Draw arrows, boxes, and numbers on it, write what should change, and add the picture to the message.
- **Take the look of a page:** Paste any public `https://` URL under **New app** and press **Take its look**: its palette, typography, headings, and layout landmarks become a short design brief for the app.
- **⚡ 2x Parallel Bake-Off (`✦ Studio` → *2x Parallel Bake-Off*):** Spawn two isolated Git worktrees side by side to compare two models (for example Claude Opus vs. Gemini) or two UI directions with live side-by-side preview iframes, then keep the winner in one click. Only [what it changed](DASHBOARD.md#keep-a-variant-of-a-bake-off) comes into your project, after a checkpoint, and a file that you changed since is not replaced without asking.

---

## 3. Remote agents, Dirty-Tree Teleport & Webhooks

When you want tasks to keep running after you close your laptop:

- **☁️ Launch remote agents (`✦ Studio` → *Remote agents*, or Home → *Remote agent*):** Start an isolated agent for each task on **Fly.io Machines**, **remote SSH Docker hosts**, or in a **Git worktree on this computer** (image: `packaging/orb/Dockerfile`).
- **Zero-Mutation Dirty-Tree Teleportation:** Sync uncommitted tracked *and* untracked files into a remote agent (and pull its branch back) via a temporary-index Git bundle (`POST /api/orbs/{id}/sync`). Your working tree, staging index, and `HEAD` are never mutated during export. What cannot be packed is named in the agent's log. A branch that comes back is only ever moved forward: commits that you added to it stay, and work that does not follow from them gets a branch with a number, which you are told.
- **GitHub, Linear & Webhook Triggers:** Add a trigger in the **Triggers** tab of **Remote agents**. Each trigger gets a webhook URL that carries a secret token, and a GitHub, Linear, or CI webhook sent to that URL starts its own remote agent. **Poll Now** on a GitHub trigger lists open issues with the trigger's label through `gh` and starts an agent for each new one, five at a time, and says how many wait. An issue has one agent per trigger, however often its event is sent and whether it was sent or polled; one whose agent could not be started can be sent or polled again. The label or assignee is compared when the event says them. An event for an issue that is closed, done or canceled starts nothing, and neither does one of Linear's about a project, a comment or a cycle. **Limits:** the token in the URL is all that is compared, so anyone who has the URL can start an agent; the request's signature is not checked. Only [Bots](BOTS.md) check a webhook's signature. **Poll Now** reads nothing from Linear, and says so.
- **What a remote agent's state means:** `PROVISIONING`: nothing runs yet. `RUNNING`: it was started. `COMPLETED`: it ended well. `READY_FOR_REVIEW`: a local one ended with an error, and its branch may hold work. `FAILED`: it was not started or ended with an error. `NEEDS_CONFIG`: it was not started, because something under **Connect** is missing. `STOPPED`: you stopped it and it has ended. `UNKNOWN`: it was started, and whether it still runs and spends, up to its cap, is not known: the connection ended, the dashboard closed, or it could not be stopped from here. Its log says where to look. When a dashboard closes, the next one finds out what became of each agent: one that had not begun is `FAILED`, and its issue can have another; one on this computer goes on, and its work is put on its branch once it has ended.

**Limits:**

- Recodeing cannot stop a Fly.io machine or an agent on a hosted fleet, and does not hear when one ends: those stay `RUNNING`. End them there. An agent on an SSH Docker host is stopped with `docker stop` on the host it was started on, has 40 seconds to end and to have its work saved, and the work comes back. One that version 1.31.0 or earlier started there cannot be stopped from here: neither the host nor the container's name was noted. When the connection to that host ends first, the agent goes on, and **Pull & Tour Branch** fetches its work once it is done.
- Nothing comes back from Fly.io or a hosted fleet by itself: the branch there is lost with the machine unless the agent sent it somewhere.
- The packed project is sent as it is: up to 48 KB to Fly.io, 512 KB to a hosted fleet, any size to an SSH Docker host. A larger one starts nothing.
- A shallow clone starts nothing on another machine: run `git fetch --unshallow` in it first. A repository inside the project, a submodule too, arrives as an empty folder, and files kept by Git LFS arrive as their pointers.
- On an SSH Docker host the project and what comes back are in `~/recode-orbs`, which only you can open there. Nothing removes what came back.
- What an agent changes in a submodule does not come back, and the log says so.
- When an agent makes a repository in a subfolder, as programs that set up a new app do, its files come back from an SSH Docker host and its history does not. On this computer it stays in the agent's folder only, and the log says so.
- A hosted fleet that answers with an error of its own (5xx), or not in time, may have the task: the agent is `UNKNOWN` then, and the task is not sent again.
- Recodeing sends no model key to a remote machine. The image or the service needs its own.
- On Fly.io and SSH Docker the agent needs an image that has `git` and `recode` (`packaging/orb/Dockerfile`), set under **Connect**. The usual `debian:bookworm-slim` has neither, and nothing is started with it. On an SSH Docker host any other image is looked at before the agent starts. Fly.io, SSH Docker and hosted fleets are tested only with the commands they would run, not with a real service.
- The list keeps the newest 64 agents. An older one goes on, and cannot be stopped from here.

For a dedicated 24/7 self-hosted Linux server behind Tailscale HTTPS with persistent background Bots, see [Self-Hosted Cloud Server](CLOUD.md).

---

## 4. Live Multiplayer, Librarian & Step by step

- **👥 Live Multiplayer Rooms (`✦ Studio` → *Live Multiplayer Room*):** Generate a capability link (`/shared/{token}`) with read-only or comment permissions. Teammates see live SSE turn progress, presence avatars, and can leave `file:line` review notes that route straight back to your session — revocable in one click.
- **📚 External-Repo Librarian (`/librarian owner/repo question`):** Type `/librarian tokio-rs/axum how does Router::merge work?` in chat. Recodeing shallow-clones the upstream repository (`--filter=blob:none --no-checkout`) into an isolated read-only cache and answers with exact `file:line` citations.
- **Step by step** (a page of **Changes**, also in the **More** menu): Go through your uncommitted changes, or those of any commits, one file at a time, in the order in which they build on each other:
  1. *Data and settings*
  2. *The main code*
  3. *How it is called*
  4. *What people see*
  5. *Tests and documents*

  **Open in editor** opens the file in Cursor, Zed or VS Code, at the first line that changed. When you save there, the live preview loads again by itself.

---

## 5. Proofs, Standing checks & Publish

- **🧾 Proof-Carrying Work Receipts, 1-Click Per-Turn Undo/Redo & Inline E2E Videos:** Completed turns summarize verified file edits, test/E2E exit codes, and metered spend, with a 1-click **`↩ Undo Turn` / `↪ Redo Turn`** button backed by content-addressed per-turn file checkpoints (`/api/undo*`, not of an app's saved data; stored outside your project directory so `git status` stays untouched and non-Git `~/RecodeingApps/` folders undo cleanly). The agent also includes a built-in loopback-only `verify_ui` tool for headless Chromium desktop/mobile visual & console self-verification into `.recode/captures/`. Playwright, Cypress, Maestro, Vitest, Pytest, and `.recode/captures/` videos play inline in chat with HTTP `206` byte-range scrubbing, single-frame stepping, and **Add this frame to the message**.
- **Connected tools** (in the **More** menu): Install, pause, or remove verified MCP servers (`github`, `playwright`, `postgres`, `sqlite`, `linear`, `sentry`, `stripe`, `recode-tui`) in one click while keeping API tokens inside the owner-only (`0600`) `mcp-secrets.json` lockbox—never in `settings.json`.
- **Standing checks** (in the **More** menu): Say what should stay true: a page keeps its text, or a command runs without an error. Recodeing looks again after later changes and shows each check as *Holds* or *Broken*.
- **🧠 Verified Project Lessons (`✦ Studio` → *Project Lessons & Bounce*):** Save verified repository facts (`.recode/lessons.json`) that survive automatic context compaction.
- **Publish: a public address, a pull request & Shared Cloud `RecodeDB`** (**Publish** in the top bar): Scans every file that would be sent for credentials (the web app's, the uncommitted ones and those of commits not pushed yet), [checks a push again](SAFETY.md#before-anything-is-pushed) right before it, names the files it does not publish, publishes a capability-shared web app (`/published/{slug}/` + `.tar.gz`), deploys a live public `https://` URL via **GitHub Pages** (`gh`), **Cloudflare Pages** (`wrangler`), or **Vercel** (`vercel`), and optionally wires **Shared Multi-User Cloud `RecodeDB`** (either 1-click auto-provisioned **Cloudflare Worker KV** via `wrangler` or **BYO Supabase / REST URL**—zero app code changes and zero platform markup).
- **⬆️ 1-Click Self-Update & Hot-Relaunch (`⬆ Update to vX.Y.Z` top-bar pill & `✦ Studio` → *Check for Updates*):** Whenever a newer GitHub Release is available, an emerald **⬆ Update to vX.Y.Z** pill appears in the Studio top bar (and in macOS **Recodeing → Check for Updates…** and the `◉` Menu Bar Orb). One click downloads and SHA-256-verifies the official CLI and `Recodeing.app` bundles (`/api/update/apply`) and automatically relaunches `Recodeing.app` or hot-restarts `recode dashboard` on the same port and session token (`/api/update/relaunch`). When `recode update` finds that it was installed by Homebrew, it runs `brew upgrade recode` and then updates `Recodeing.app`.
- **🧩 VS Code, Cursor & Windsurf Studio Extension (`integrations/vscode`):** Install `recodeing-1.39.0.vsix` (`python3 scripts/package_vscode.py`) for an in-editor Activity Bar Studio panel, **Fix Active Problems** (compiler/linter diagnostics repair), **5-Chapter File Tour** (the walk that the page calls *Step by step*), **Run Task in a Background Worktree**, **Generate PR Proof Receipt**, and **⬆ 1-Click Update Recodeing**.
- **⚡ Live Dev-Server Proxy, Server Logs & Auto-Attach (`/api/dev-servers`, `/api/dev-servers/logs`, `/dev-proxy/{port}/*`):** Live App Preview automatically detects running Vite (`:5173`), Next.js (`:3000`), Astro (`:4321`), FastAPI (`:8000`), or custom localhost servers (and offers **Start the app** with redacted live `stdout`/`stderr` under **Output**, and **Fix** for an error in it), proxying them same-origin with **Change a part**, the list of errors, and **Connect a phone** support.
- **🎬 Interactive Multi-Step `verify_ui` & Executable Plan Cards:** `verify_ui` executes real multi-step browser journeys (`click`, `fill`, `press`, `wait_for`, `assert_text`, `screenshot`) over local Chrome DevTools Protocol into `.recode/captures/` (PNG + `.mp4` inline proof), while **Plan** mode replies end with a card, **The plan**, with checkboxes, steps you can change, and **Build these steps**.
- **🔌 1-Click Model Readiness, Home Quick Connect & `Builder | Dev` Mode (`Home`, `Publish`, & `Models`):** Toggle between everyday **Builder** mode (Chat, Preview App, Phone QR, Publish, **Records & CSV** customer submission export, and 3 pre-built working business apps) and **Dev** mode anytime. Publish exports a local snapshot (`.tar.gz`) or deploys with your own `gh`, `wrangler` or `vercel` CLI; the hosted trial gateway and its one-click publish were removed.
- **✂️ Surgical Hunk Stage, Single-Line Undo & Zero-Turn `@file:line` / `@diff` / `@git` Mentions:** Stage or revert individual diff hunks, undo a single `+`/`-` line with content verification, click **Ask @line** to quote `@file:line` into Chat (expanded zero-turn alongside `@path:start-end`, `@diff`, and `@git`), and paste multi-line stack traces as clean removable chips.

### What Ship does not commit

Ship commits everything in the project that `.gitignore` does not name. Where that would be wrong, it stops before
anything is changed, and the answer has one of these codes:

| Code | What is there | What to do |
| --- | --- | --- |
| `git_operation_unfinished` | A merge, rebase, cherry-pick or revert waits to be finished | Finish or stop it in a terminal; `git status` says how |
| `unmerged_files` | Files with the marks of a conflict, for example after `git stash pop` | Edit them and mark each with `git add` |
| `repository_inside` | A folder with a Git repository of its own that is no submodule. Git would commit a link to it and none of its files | Move its `.git` folder away to ship the files, name the folder in `.gitignore` to leave it out, or add it with `git submodule add` |
| `inside_repository` | The project has no repository of its own and is a part of one that begins in a folder further up | Open that folder, which the answer names, and ship there |
| `commit_unknown` | Git was stopped, and there is a new commit all the same | Look with `git log -1`, and ship again |

The **Commit** button in the Changes panel and `recode ci fix --push` go by the same rules. With the button you can also
end a merge, or a single cherry-pick or revert, once every conflict in it is solved. The repair looks before the model is
paid.

Two things are left out, and Ship goes on. The worktrees of threads and Walk Away runs (`.recode/worktrees/`) never go in,
as their work is on branches of its own. Of a submodule only the commit goes in that it is at: when it has changes that
are not committed in its own folder, the answer names it.

**Limits:** whether the commit of a submodule was pushed from its own folder is not checked, unless your Git is set to
(`push.recurseSubmodules`). A merge or a repository that another program starts while Ship works is not seen. A Git command that takes longer than ten minutes, as when a hook hangs, is stopped.

---

## 6. Connect a phone

Test your live app on physical iPhone or Android hardware — or steer your Mac from the couch — without setting up a cloud server first:

1. Open **More** → **Connect a phone** and press **Make a code**.
2. Recodeing generates a crisp local ISO 18004 SVG QR code (no external QR service is contacted) for **Tailscale MagicDNS** (if running) or **Same Wi-Fi (LAN)**.
3. Point your phone camera at the QR code. The **single-use 5-minute pairing ticket** is consumed immediately and exchanged for a per-device `HttpOnly` cookie (`recode_phone_session`), opening **Pocket Remote** (`/mobile`).
4. From your phone you can open the app (testing real touch viewports and live `/recode-app-sdk.js` sync), run the standing checks, send a task straight into the chat on your computer, or start a **remote agent**.
5. Press **Disconnect** beside a phone to end only that one, or **Turn off** to disconnect every phone and close the ephemeral bridge listener immediately (`0` open LAN ports by default).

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

## How a Walk Away run ends

When a Walk Away run is discarded, is stopped at its limit or loses its dashboard, its agent and the commands that the agent started
are asked to stop, and what is still there after three seconds is killed. The folder of a discarded run is
removed after that. If that fails, the run stays on the list and says why. Not found, and so not ended, is a process
in a session of its own whose parent has already ended, such as a server that a command left in the background.
When the computer has no room for another process, the agent is halted until there is. If the dashboard is killed
in the meantime, the agent is killed too, but not commands in a session of their own.

The page starts `claude`, `codex` and `opencode`. The API also starts `recode`: send `"provider": "recode"` to
`/api/walkaway/launch`. Any other name is refused. Without a `model`, each agent works with its own.

Several dashboards on one computer share the saved runs, and only the one that started a run or went on with it
can stop, discard or change it while it is at work. The others show it as it was saved last. They do not list
runs that were started after them. A dashboard of v1.31.0 or earlier does not take part in this, so do not run
one beside a newer one.

## What a Walk Away run may do

A run with Recodeing gets the level that you chose on the page, or the one that is chosen when it starts if that is
stricter: the sandbox, the block on pushes and the one on reading secrets hold for it as they do for a thread. The run
prints what it was started with. It gets the sandbox that the chat gets, so with `booth.mode` set to `auto` it runs no
command where there is none. A run that goes on after its limit gets the level that is on the page then. When something
was refused because there was nobody to ask, the run says so at its end. It counts as failed if it changed nothing since
it was started or went on, and in a race also if no test can say whether its work is right. At **Guarded (Ask)** it can
read and answer, and changes nothing, as there is nobody to ask. Claude Code, Codex and OpenCode keep their own rules
there; the level on the page does not reach them.

## What a run may spend

Each remote agent and each Walk Away run has a limit in dollars, $5 when you give none.

| Who works | How the limit is kept |
| --- | --- |
| A remote agent over SSH or on Fly.io, and Walk Away with Recodeing | It is started with `recode --max-cost`, and sends no request that could pass the limit |
| A remote agent on this computer | The same, with the limit in [`RECODE_MAX_COST_MICRO_USD`](REFERENCE.md#a-ceiling-from-outside) |
| Walk Away with Claude Code | It is started with `--max-budget-usd`, and stops itself |
| Walk Away with OpenCode | It says what each step cost, and is stopped after the step that passes the limit |
| Walk Away with Codex | **It is not.** Codex says what it used only when it is done. The run says so at the start |

When the dashboard itself was started with `RECODE_MAX_COST_MICRO_USD`, no such run gets a higher limit.
A Walk Away run needs one cent of its limit to begin.

**Limits:** a `recode` that is too old to know `--max-cost` does not start, on another machine or as the first `recode` on
your `PATH`, which Walk Away uses. OpenCode says $0 for a model whose price it does not know and for one that a plan pays
for; that counts as unknown, so the limit cannot stop such a run. A hosted fleet
is given the limit, and it is up to its server to keep it. Codex's tokens are priced from Recodeing's table, so
with a ChatGPT plan the amount is what the API would have cost. A cost that nobody can know, as when a run was
stopped or failed before it said one, is shown as unknown, and such a Walk Away run cannot go on after its limit.
What a request of OpenCode cost that was under way when it was stopped is not known either. A run that was at work
when the dashboard stopped has failed and cannot go on. Its work stays in its folder.

## Limits

- **Labs switch:** Phone pairing, shared rooms, jam links and preview links are off until you turn them on. Open **Labs** in the dashboard and turn on **Labs features**, or start with `RECODE_LABS=1`. While the switch is off their routes answer `403 labs_off` and their buttons are hidden. The choice is saved in `labs.json` in Recodeing's data folder; `RECODE_LABS=1` or `RECODE_LABS=0` sets it for one run, and the page then cannot change it. A build without the part `labs` has none of them, and neither remote agents nor Walk Away ([smaller builds](REFERENCE.md#smaller-builds)). The switch covers routes by path, so it is not a sandbox: it keeps these features from running by accident, and each one keeps the limit listed on the Labs page once it is on.
- **Previews run on their own origin:** Live Preview, the dev-server proxy and bake-off previews are served on `http://localhost:PORT`, while the dashboard is on `http://127.0.0.1:PORT`. A browser treats those as different origins, so a script in the app being previewed cannot read the dashboard's session token or call its API. This rests on the browser's same-origin rule and is not authentication: a program on the same machine can still fetch the previewed files. A preview gives only files that are in the project, none whose name says that it holds a secret, and none over 12 MB. `localhost` must reach the dashboard's listener, and previews do not load when the dashboard is opened under another host name (for example through `recode cloud serve`). Published apps (`/published/{slug}/`) and preview links are still served on the dashboard's origin.
- **Loopback-first Phone Bridge:** `recode dashboard` listens only on `127.0.0.1` until you make a code under **Connect a phone**. The Phone Bridge expires automatically after 60 minutes (or when stopped) and requires Tailscale or same-LAN client isolation off (guest Wi-Fi networks that block peer-to-peer traffic should use Tailscale).
- **Single-node local, portable static & BYO Cloud App DB:** `/recode-app-sdk.js` stores up to 32 collections (500 documents each, 32 KiB per document) and 200 KV keys in local JSON storage (`0600`) when served by Recodeing, falls back to per-browser `localStorage` + `BroadcastChannel` on static hosts by default, and supports shared multi-user persistence when configured with a Cloudflare Worker KV or Supabase PostgREST endpoint (`globalThis.__RECODE_CLOUD_DB__`). Never embed a privileged Supabase `service_role` secret in client bundles—use only a public `anon` key with Row-Level Security (RLS) policies. Recodeing refuses a key that says itself that it is a secret one. On GitHub Pages it asks once about every other key that does not say itself that it is public ([how](SAFETY.md#keys-in-an-app-that-you-publish)).
- **Browser version, File System Access & CORS boundaries:** Direct local-disk read/write mounting requires a browser supporting `window.showDirectoryPicker` (Chromium-based browsers; Safari/Firefox use OPFS + `.zip` export), and Local Ollama browser calls require `OLLAMA_ORIGINS=*` when invoked from an HTTPS origin.
- **Host CLI prerequisites for remote targets:** Remote agents on Fly.io or an SSH Docker host, 1-click public URL deploys, and automated GitHub PR creation use your local `flyctl`, `ssh`, `docker`, `gh`, `wrangler`, or `vercel` binaries and logged-in credentials when selected.
- **SSRF & read-only boundaries:** Taking the look of a page refuses loopback, RFC1918 private-network, and link-local addresses and parses HTML/CSS tokens without executing third-party scripts. External-Repo Librarian clones public HTTPS repositories read-only (up to 50 sparse-checkout files) and runs no shell commands.

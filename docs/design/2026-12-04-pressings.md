# Pressings: design

Status: proposed on 2026-12-04, waiting for the owner's approval. Nothing here is built.

## What it is and why

Pressings is Recodeing's own version of Claude's artifacts: pages an agent makes and publishes (a
report, a dashboard, a deck, a mock-up, a small tool), kept with every version, browsed in a
gallery, and opened from any of the owner's devices.

Claude's artifacts work only with Claude, live on claude.ai, and run on Anthropic's models.
Recodeing is meant to be the owner's daily driver for any agent and any model. So publishing has
to work from any agent (Recodeing's own, Claude Code, Codex, Amp, or anything that speaks MCP),
and the pages have to belong to the owner: kept on their Mac, and reachable from their phone and
other computers over their own Tailscale network.

The owner's product principle applies throughout: tools help the person decide exactly. The agent
makes pages. The person decides which version people see, who can see it, what gets deleted, and
what the agent should change next, by pointing at the exact element.

## Decided by the owner (2026-12-04)

- **Name:** Pressings, the name `docs/NAMES.md` already reserves for artifacts. Not Easel, and no
  other product's name.
- **Where pages live:** on this Mac. They stay reachable after the owner quits Recodeing, while
  the Mac is awake: a small background program keeps serving them, and the owner can stop it.
  Other devices cannot open them while the Mac sleeps.
- **Agents start only from the Mac.** On the phone the owner can read pages and leave comments.
  Comments wait until the owner sends them to an agent from Recodeing on the Mac. Nothing on the
  network can start agent work.
- **Tailscale:** Recodeing uses the Tailscale app, which the owner installs and signs in to once.
  Tailscale is not embedded in Recodeing.
- **Scope:** everything Claude's artifacts do (listed below), built in slices.
- **Gallery:** laid out like the owner's screenshot.
  - A sidebar with New, All, and one entry per kind with counts, then Recent and a cover image.
  - A grid of cards, each with a picture of the page, its title, and "kind · when · who can see it".

## Goals

1. Any agent can publish, edit, read and list pressings, through three routes:
   - Recodeing's agent, through built-in tools;
   - any MCP client, through `recode press mcp` (stdio);
   - people and scripts, through `recode press` commands.
2. Every publish is a new version that never changes.
   - A republish names the version it replaces, and is refused if someone else published first.
   - A small text edit applies exactly, or not at all.
3. A gallery, both in the Recodeing app and on the tailnet.
4. Pages open on any of the owner's devices over Tailscale. The only setup is installing and
   signing in to the Tailscale app, then one yes in Recodeing.
5. Everything Claude's artifacts do, slice by slice (see Slices).

## Non-goals

- **Public links for anyone on the internet.** Tailscale Funnel, which would provide them, does not
  work with Tailscale's Mac apps; Tailscale documents it only for its open-source build
  (tailscale.com/docs/concepts/macos-variants).
- **An always-on server.** Not chosen for now. A later slice could keep a copy on a server.
- **Several people editing one doc or sheet at once,** as Claude's Docs and Sheets types allow.
  This is decided when slice 6 starts.
- **Copying the look** of Claude's or Easel's gallery. The gallery follows Recodeing's themes.

## Anti-goals: a failure even if it works

- The dashboard reachable from the tailnet (it runs agents, a shell and file edits), or a page
  able to reach the dashboard's token or API.
- Recodeing changing or clearing Tailscale settings the owner made for other things.
- An agent sharing a page, or deleting one, without the person doing it. Claude's artifact tools
  cannot change sharing either.
- A page silently spending the owner's model credit on someone else's behalf.
- Pages that work only in Recodeing's format.
  - A page written for Claude's artifacts should render here unchanged.
  - If it uses an ability Pressings doesn't have yet, it is told so. It never gets a fake
    success.

## What Pressings has to match

This is the feature set of Claude's artifacts on 2026-12-04, taken from its page guide and its
capability list (runtime contract 0.2.102).

- **Pages**
  - One HTML document of up to 16 MiB, or a set of files that load each other by relative path.
    A single publish takes up to 256 files, 32 MiB each.
  - A content security policy allows inline code plus a fixed list of library hosts: cdnjs,
    jsDelivr, unpkg, Tailwind, jQuery, Plotly and Google Fonts. Every other network call is
    blocked.
  - The page runs in a sandboxed frame.
- **Versions**
  - Publish one document, or publish from files.
  - Small text edits: each old text must occur exactly once, and an edit applies fully or not
    at all.
  - Read a page in parts.
  - A conflict on a stale base version.
  - Version labels.
- **Gallery**
  - Thumbnails: a screenshot, or a `thumb.png` the page names.
  - Pins, title and icon.
  - Delete, which the person confirms.
- **Sharing**
  - Levels: owner only, named people, the organisation, or a public link.
  - A shared version that viewers stay on until the owner moves it forward.
- **Comments,** including comments sent to the agent.
- **Kinds** (Claude calls them types): Data (dashboards), Design, Design System, Docs, Sheets,
  Slides, Whiteboard.
- **Page abilities:**

  | Ability | What it does |
  | --- | --- |
  | `artifact` | Remembered state |
  | `assets` | Uploads |
  | `comments` | Comments |
  | `db` | A database |
  | `desktop` | Install the page as a desktop app |
  | `dictation` | Dictation |
  | `downloads` | Downloads |
  | `files` | Project files |
  | `mcp` | Connectors |
  | `room` | Who is on the page right now |
  | `sample` | Ask the model |
  | `tts` | Speech |
  | `user` | Who is viewing |

## How it fits Recodeing today

From a survey of the code on 2026-12-04.

- **The dashboard can't go on a network.**
  - The dashboard server (axum 0.8) listens only on 127.0.0.1 and checks Host and Origin
    exactly.
  - It keeps its token in the page's sessionStorage.
  - Every response forbids framing.
  - `docs/DASHBOARD.md` says not to expose it to a network.
- **AI-written HTML already has a safe precedent: HTML wallpapers.**
  - They are served with CSP `sandbox allow-scripts`, without `allow-same-origin`, so the page
    has an opaque origin and cannot read the token.
  - They also get `connect-src 'none'`.
  - The dashboard frames them through tickets: a random path for each launch, Host-checked, gone
    when the dashboard exits. Pressings' content URLs last, which is a different model.
  - Messages go one way only: the dashboard posts `recode:state` to the frame and never listens
    back (`ui/wallpaper.js:108`). Nothing yet handles requests from an untrusted frame; page
    abilities (slices 4 and 5) need that built.
  - See `crates/recode-server/src/wallpaper_api.rs` and `docs/WALLPAPERS.md`.
- **The dashboard's own CSP has `frame-src 'self'`** (`crates/recode-server/src/lib.rs:899`). The
  Pressings view can frame the pressings server only once that CSP names its origin too.
- **The agent runs in a child `recode` process,** so a built-in tool cannot call into the
  server. Shared state has to go through disk or SQLite.
- **Storage is SQLite** (rusqlite, bundled) with append-only migrations. Bots keeps its own
  database file (`<data>/bots/bots.db`) so that `recode.db` keeps its schema version.
- **Recodeing is an MCP client only:** rmcp 3.9, without the `server` feature.
- **Built-in tools** are `ToolSpec::builtin` values that recode-agent dispatches by name. Tool
  names are snake_case verbs.
- **The front end** is plain JavaScript embedded in the binary.
  - A new view loads lazily, as Climb does.
  - Each file loaded at start must stay under 20 kB (`.agents/uphill/rules.md`).
- **The Mac app** (WKWebView) opens other origins in the browser when they load full-window.
  Frames are allowed.
- **Sharing levels** already exist as `takes.share` (`private | studio | link`), unused, in
  recode-store.

## Approaches considered

1. **Serve pressings from the dashboard server and put it on the tailnet.** Rejected: it puts
   agent control on the network (anti-goal).
2. **A separate pressings server in its own small process, shared on the tailnet with
   `tailscale serve`.** Chosen.
   - Only pressings routes exist on it.
   - Pages are sandboxed the way wallpapers are.
3. **Tailscale embedded in Recodeing (libtailscale).** The owner chose the app instead, which
   keeps Go out of the build.

**Where on the tailnet.** A path under the machine's main address
(`https://<mac>.<tailnet>.ts.net/pressings/`) was considered and dropped. Everything mounted on
port 443 shares one origin, so an app the owner serves at another path there could call the
gallery with the viewer's identity. Pressings takes an HTTPS port of its own instead (8443 unless
that is taken), which gives the gallery an origin of its own.

**Page isolation.** Page content is not given a further origin of its own. The CSP sandbox gives
each page an opaque origin, which is what wallpapers rely on today.

## Design

### Parts

- **`recode-press` crate:** the store and its rules.
  - It holds pressings, versions, files, edits, shares, comments and page data.
  - The server, the CLI, the MCP server and the agent tools all go through it, so all four apply
    the same rules.
- **Pressings server:** its own small process, `recode press serve`, listening on 127.0.0.1 at a
  port saved in settings. It serves the gallery, its API and page content, and nothing else.
  - One per Mac: a lock file in `<data>/pressings/` keeps a second copy from starting.
  - The Mac app and every `recode dashboard` start it if it isn't running. It keeps running
    after they quit.
  - "Stop serving", in the gallery and in the Recodeing menu, stops it and removes its Tailscale
    share.
  - After a reboot, pages come back once Recodeing has been opened. Starting it at login is a
    later option.
  - Because the port is fixed, every dashboard can frame the same gallery. Each one's CSP names
    `http://127.0.0.1:<saved port>` in `frame-src`.
- **Tailscale link:** finds the Tailscale app, shares the pressings server on the tailnet, and
  reports status.
- **Gallery:** a front end the pressings server serves.
  - The dashboard gets a "Pressings" rail button whose view frames the gallery.
  - The gallery code stays out of `dashboard.js`.
- **Publishing:** the built-in agent tools, `recode press mcp`, and the `recode press` commands.

### Storage

- **A database of its own:** `<data>/pressings/pressings.db`, application id `RPRS`, with
  append-only migrations like recode-store.
  - `recode.db` keeps its version.
  - Pressings can be backed up or removed on its own.
- **File contents** are stored once each, by SHA-256, under `<data>/pressings/blobs/`, so versions
  share the files they didn't change.
- **A version** is a list of (path, hash, size, media type), plus title, label, author and time.
  The author says which agent or person published it.
- **Rows:**
  - pressing: id, title, icon word, kind, created, owner;
  - version: never changed after it is written;
  - live version: the newest;
  - shared version: what people other than the owner see;
  - shares, comments, pins, page data.
- **Several processes write:** the CLI, the MCP server, the agent and the server. So SQLite runs
  in WAL mode with a busy timeout. The server notices outside writes (for example through
  SQLite's `data_version`) and pushes them to open galleries.
- **Ids** are 128-bit random values, so nobody can guess a URL.

### Versions and edits

- **Publish**
  - `publish` without an id creates a private pressing.
  - With an id, it needs `base_version`. If that is not the live version, the publish is refused,
    and the refusal names the live version.
- **Edit:** `edit` takes a list of (old, new) text replacements and applies them in order to one
  text file.
  - Each old text must occur exactly once in the file as it stands at that point.
  - If any one misses, nothing is published.
- **Limits** are the same as Claude's:
  - 16 MiB for one page;
  - 256 files per publish, 32 MiB a file, 64 MiB per publish.
  - `index.html` must read as HTML.
- **Restore** publishes an older version's files as a new version. History is never rewritten.
- **Delete**
  - The pressing is hidden first, and can be restored for 30 days. After that, files no
    remaining version uses are removed.
  - An agent can ask for a delete, but the person confirms it in the gallery.

### The contract agents use (`recode-pressing@v1`, written up in `spec/`)

The agent tools, the MCP tools and the CLI offer the same operations:

| Tool | What it does |
| --- | --- |
| `publish_pressing` | Create, or republish with `id` and `base_version`. Takes a title, an icon word, a kind, a label, and either one document or files. |
| `edit_pressing` | Apply text edits to the live version: `id`, `base_version`, `edits`, optional `path`. |
| `read_pressing` | Read a file of a version, in parts. |
| `list_pressings` | List by kind or by words in the title. |
| `get_pressing` | Details: versions, labels, who it is shared with, its URLs. |
| `delete_pressing` | Ask for a delete, which the person confirms. |
| `list_pressing_comments` | Comments on a pressing, each with its version and element, so any agent (not only Recodeing's) can act on them. Slice 3. |
| `pressing_guide` | The rules a page must follow: what it may load, and how the frame behaves. |

- Every result carries the id, the version and the page's URLs: local, and tailnet when sharing
  is on.
- The tools deliberately mirror the shape of Claude's artifact tools, so an agent that knows
  those knows these.
- `pressing_guide` is generated from the same allow-list the server enforces, so the two cannot
  drift apart.
- `docs/NAMES.md` gets updated: the planned noun `pressing` becomes these verb names, because
  model-facing tool names are snake_case verbs.

### Page content and safety

- **How content is served.** Page files are served at `/p/<id>/v/<version>/<path>` with:
  - CSP `sandbox allow-scripts allow-popups allow-popups-to-escape-sandbox`, without
    `allow-same-origin`, so plain links open outside the page;
  - script, style and font sources from the same allow-list as Claude's, images from `data:`,
    `blob:` and the page's own files;
  - no requests to other hosts;
  - `frame-ancestors` limited to the gallery's own origins;
  - `nosniff`;
  - no cookies set anywhere by the pressings server.
- **What the opaque origin blocks.** The page cannot read the gallery's storage, and it cannot use
  the gallery's API:
  - every API request needs a custom header and the exact gallery Origin;
  - an opaque origin can send neither.
- **The page's own files.** A page can still load them by relative path. Whether `fetch()` of a
  page's own JSON or CSV works under the sandbox has to be checked in WebKit and Chromium; adjust
  the CSP or add CORS for that path only.
- **Root-absolute paths.** A page that loads `/app.js` instead of `app.js` breaks under
  `/p/<id>/v/<version>/`. Claude's artifacts have the same rule, and `pressing_guide` says so.
- **What "renders unchanged" means in slice 1:** plain pages, meaning the same library hosts,
  relative files and `data-theme`. Pages that use abilities come with slices 4 and 5.
- **Page abilities** come in later slices. They go through postMessage to the gallery frame.
  - The gallery checks what the page has declared and what the viewer is allowed, then calls the
    API.
  - Pages call `pressing.use(name)`.
  - Whether `claude.use` becomes an alias for compatible abilities is decided when slice 4
    starts. Recodeing's contract is written from its own design; no text from Claude's
    documentation is copied into this public repo.
- **Theme.** The gallery sets `data-theme` on the page, as Claude's viewer does.

### Who can open what

- **On this Mac:** the owner.
  - The local gallery needs a token. It is kept on disk (mode `0600`), and the dashboard hands it
    to the gallery frame through its own authenticated API.
  - The token never appears in a link an agent prints, so it never reaches a transcript or a
    model provider.
- **The links agents print:**
  - with Tailscale sharing on: the tailnet link, which opens in any browser on any of the
    owner's devices, this Mac included;
  - with it off: the local link to the page itself. Content URLs are unguessable, and on
    127.0.0.1 they need no token.
- **On the tailnet:**
  - Tailscale Serve adds `Tailscale-User-Login` (plus name and picture) to each request, and
    removes any copy the client sent (tailscale.com/kb/1312/serve).
  - The owner is the Mac's own Tailscale login (`tailscale whoami`).
  - Anyone else sees only pressings shared with their login, and only at the shared version.
- **No identity, no access.** Requests from tagged devices, or without identity headers, get
  nothing.
- **Writes from the tailnet need two things:** the exact gallery Origin, and a per-session token
  header. Tailscale adds the viewer's identity to every request from their device, so without
  these checks another website open on that device could post as them.
- **Sharing levels:**
  - private (the default);
  - named tailnet logins;
  - everyone on the tailnet ("studio", matching `takes.share`).

  There is no public link.
- **Only the person changes sharing,** in the gallery. Agents cannot.
- **What this protects against.**
  - Covered: agents acting through their tools, and other websites open on a device.
  - Not covered: software that runs as the owner with a shell. Same as the dashboard
    (`docs/DASHBOARD.md`). Such software can write `pressings.db` directly, or send forged
    identity headers to 127.0.0.1.
  - So sharing and confirming a delete exist only in the gallery. They are not in the agent
    tools, the MCP server or the CLI.

### Tailscale link

- **Finding the CLI,** in this order:
  - an environment override;
  - `/Applications/Tailscale.app/Contents/MacOS/Tailscale`, run with `TAILSCALE_BE_CLI=1`;
  - `/usr/local/bin/tailscale`;
  - `PATH`.
- **Status.** Read `tailscale status --json`. Its field names are undocumented and "subject to
  change", so parse it defensively and check it on the owner's Mac first.
- **Sharing.**
  - Command: `tailscale serve --bg --https=8443 http://127.0.0.1:<port>`. The port is 8443 by
    default and can be changed in settings.
  - First read `tailscale serve status --json`. If that HTTPS port already serves something else,
    leave it alone and say so.
  - Never run `serve reset`.
  - Turning Pressings sharing off runs the matching `off` command for that one port.
- **A port that stays put.** The pressings server keeps the same port across restarts (saved in
  settings). A Serve mount made with `--bg` survives reboots, so it has to keep pointing at the
  right port.
- **The first share needs one yes from the owner.** It puts something on their network. After
  that, Recodeing reconnects by itself every time it starts.
- **HTTPS certificates** must be on for the tailnet.
  - The first time, Serve may print a consent link. The gallery shows it to the owner as a
    button.
  - Next to it, the gallery warns that turning certificates on publishes the machine's tailnet
    name in public certificate logs.
- **Status in the gallery:** one of
  - not installed;
  - not signed in;
  - HTTPS off (with the consent link);
  - sharing at `https://<mac>.<tailnet>.ts.net:8443/`;
  - stopped.

### Gallery

- **Layout,** from the owner's screenshot:
  - a sidebar with New, then All and each kind with counts (Pages, then the others as each kind
    ships), Recent, Cover (pick the header image from the wallpaper images), and the signed-in
    person at the bottom;
  - a header image;
  - a grid of cards, each with a picture, the title, and "kind · 7 min ago · private".
- **New** offers two things:
  - "Ask an agent", which opens a new take with the request;
  - "Upload files".
- **Agent actions are on the Mac only.** "Ask an agent" and "Send to agent" appear only in the
  gallery framed by the dashboard on the Mac.
  - The gallery hands them to the dashboard by postMessage, and the dashboard checks the message
    came from its own gallery frame.
  - The pressings server never starts or steers an agent.
  - On the tailnet, the gallery can read, comment and (for the owner) share.
- **The page view:**
  - the page in a frame;
  - a version list showing who made each version and when;
  - a diff between any two versions;
  - "Make this the shared version";
  - Share, Comment, Open in a new window, and Delete.
- **Pictures:**
  - a `thumb.png` the page names, if it names one;
  - otherwise the Mac app snapshots the page in an offscreen WKWebView after each publish;
  - otherwise, without the app, a title card.
- **Footprint:** the gallery uses Recodeing's appearance tokens. It loads lazily, and every file
  stays under 20 kB.

### Comments and pointing at things (slice 3)

- **Comments** go on the whole page or on one element. The person picks the element the way live
  UI picks one, and Recodeing records the selector, the element's text, and the version.
- **"Send to agent"** starts or continues a take with the exact target:
  - the pressing id and version;
  - the element's selector and current HTML;
  - the comment.

  The agent answers with a new version, and the comment links to it.

### Page abilities (slices 4 and 5)

Each page declares the abilities it uses. The declaration is stored with the pressing, as with
Claude's `declare_capabilities`. The person sees what a page may do and can switch any ability off.

| Ability | How it works |
| --- | --- |
| `artifact`, `db` | Rows in `pressings.db` for each page, per viewer or shared, with size caps. |
| `assets` | Uploads, stored as files. |
| `downloads` | The gallery offers the file, because the sandbox blocks the page's own downloads. |
| `user` | The viewer's Tailscale login and name. |
| `room` | Who has the page open now, and messages between them, over the gallery's WebSocket. |
| `sample` | A model call through Recodeing's own providers. See below. |
| `tts`, `dictation` | macOS speech or a provider; decided in slice 5. |
| `files` | Read-only access to a Recodeing project the person names. |
| `mcp` | Calls to the person's MCP servers through Recodeing's MCP hub, under its existing approval rules. |
| `desktop` | The Mac app opens a pressing in its own window with its own Dock icon; how is decided in slice 5. |

For `sample`, the person picks which model a page may use and sets a spending cap. It is off for
viewers other than the owner unless turned on for that page.

### Kinds (slice 6)

Each kind is a ready-made viewer that ships with Recodeing and shows content files the agent
writes:

| Kind | What it shows |
| --- | --- |
| Slides | A deck, with present mode and PDF export. |
| Doc | Markdown with comments, and export. |
| Sheet | A grid with formulas, and `.xlsx` export. |
| Design | A canvas of artboards. |
| Whiteboard | Blocks, arrows and sticky notes, with live cursors through `room`. |
| Data | A dashboard of charts drawn from data files, each with its source. |
| Design System | Tokens and components, with previews. |

A plain page is the "Page" kind.

## Slices

Each slice gets its own plan and pull request, and is released only on the owner's word.

1. **Publish and view (local).**
   - The recode-press store, with versions, edits and restore.
   - The agent tools, the `recode press` commands and `recode press mcp`.
   - `recode press serve` (one per Mac, keeps running after Recodeing quits) with sandboxed
     content.
   - The gallery: All, kinds, Recent, and cards with title cards; plus the dashboard rail button.
   - `docs/PRESSINGS.md` with Limits, and `spec/recode-pressing-v1.md`.

   Done when Claude Code, Codex and Recodeing's agent can each publish a page that opens in the
   gallery.
2. **Tailscale.**
   - The Tailscale link, owner identity, and the status line.
   - The first-share yes, and the certificate-log warning.

   Done when the owner opens a page on their phone.
3. **Share, comment, pictures.**
   - Sharing with tailnet logins and with the whole tailnet, plus the shared version.
   - Comments on elements, and "send to agent".
   - Thumbnails, pins, the cover image, and the version diff.
4. **Page abilities, part 1:** `artifact`, `db`, `assets`, `downloads`, `user`, `room`.
5. **Page abilities, part 2:** `sample`, `tts`, `dictation`, `files`, `mcp`, `desktop`.
6. **Kinds:** Slides, Doc, Sheet, Design, Whiteboard, Data, Design System. Each kind may get a
   plan of its own.

## Testing

- **recode-press:** unit tests plus Hegel properties. `hegeltest` 0.54 runs inside the test
  process, with no server and no downloads; checked in its source on 2026-12-04. Older versions
  started a Python server, and docs for those still turn up in searches. The properties:
  - an edit either applies with every old text found exactly once, or changes nothing;
  - with publishes from two writers in any order, no version is lost and every stale base is
    refused;
  - a restored version equals the original byte for byte;
  - cleanup never removes a file that a remaining version uses.
- **Pressings server:** loopback integration tests covering:
  - the headers (CSP sandbox, `frame-ancestors`, no cookies);
  - the Origin and token checks;
  - every identity case: owner, shared person, stranger, tagged device, missing header, and a
    header the client sent itself;
  - that no dashboard route exists on this server.
- **Tailscale link:** tests run against a fake `tailscale` script that records its arguments and
  returns canned status JSON. They cover "the path is already used by something else" and "a
  consent link is needed". Tests never touch the real Tailscale or the network.
- **MCP:** an rmcp client test drives `recode press mcp` over stdio.
- **Gallery:**
  - node tests, like the existing `.test.cjs` files;
  - a WebKit check that a page cannot read the token but can load its own files.
- **Compatibility:** a page written for Claude's artifacts (CDN libraries, data files) renders the
  same here.

## Limits known now

- **Availability:** pages are reachable only while the Mac is awake and `recode press serve` is
  running. After a reboot, that means once Recodeing has been opened.
- **After a crash:** if the server crashes, the Tailscale share keeps pointing at its port until
  it starts again. Any program that took the port in the meantime would be reachable from the
  tailnet. On start, the server checks the share before serving.
- **No public links:** Tailscale Funnel doesn't work with Tailscale's Mac apps.
- **Your machine's name goes public:** turning on Tailscale HTTPS publishes the Mac's tailnet name
  in public certificate logs. Rename the machine first if the name contains yours.
- **Shared Macs:** on a Mac with several user accounts, another account could send forged identity
  headers to the pressings server on 127.0.0.1. Tailscale Serve strips them only for traffic
  arriving over the tailnet.
- **Tailscale's status format:** the field names in `tailscale status --json` are undocumented
  and may change.
- **Model costs:** abilities that call a model spend the owner's credit.

## Left to the builder

- The exact schema, routes and port choice.
- How the server notices writes from other processes.
- How thumbnails get snapshotted, and the CLI's flag names.
- Whether the sandbox lets a page `fetch()` its own files in WebKit. Check it, and adjust the CSP
  if it doesn't.

## Calls made in writing this (the owner can change them)

- The gallery is served by the pressings server and framed in the dashboard, rather than built
  into `dashboard.js`.
- Page content is isolated by the CSP sandbox, as wallpapers are, not by a second origin.
- The first Tailscale share needs one yes from the owner. After that it is automatic.
- Pressings gets its own HTTPS port on the tailnet (8443), not a path on the machine's main
  address.
- Protection covers agent tools and other websites, not software running as the owner with a
  shell, the same as the dashboard.
- Agents print the tailnet link when sharing is on. The local gallery token stays on disk and
  never appears in a link.
- "New" offers "Ask an agent" and "Upload files".
- The sharing levels are private, named people, and everyone on the tailnet.
- This design lives in `docs/design/`.

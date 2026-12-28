# Pressings

A pressing is a web page an agent publishes for you: a report, a chart, a small tool, a mock-up.
It lives on this Mac, keeps every version, and opens in the Pressings gallery inside Recodeing's
dashboard. Any agent can publish one. Recodeing's own agent has the tools built in, and Claude
Code, Codex or any other agent that speaks MCP gets them from `recode press mcp`.

The tools follow one contract, [recode-pressing@v1](../spec/recode-pressing-v1.md), so a page
looks and behaves the same whichever agent made it.

## Turning it on

There is nothing to turn on. `recode dashboard`, `recode desktop` and the Mac app start the
Pressings server when they open, and a **Pressings** button appears in the side rail.
`recode press mcp` starts it too, when another agent connects. The server keeps serving after
Recodeing quits, so links to your pages keep working.

To run it by hand: `recode press serve`. `recode press open` opens the gallery in your browser.

## Publishing

**From Recodeing.** Ask for a page: "Make a one-page report of this week's test failures and
publish it." The agent calls `publish_pressing`, and the result names the page's link. In the
gallery, **New → Ask an agent** puts a starting line in the message box for you to finish.

**From Claude Code:**

```sh
claude mcp add pressings -- recode press mcp
```

or, for one run, a config file passed with `claude --mcp-config pressings.json`:

```json
{ "mcpServers": { "pressings": { "command": "recode", "args": ["press", "mcp"] } } }
```

**From Codex,** in `~/.codex/config.toml`:

```toml
[mcp_servers.pressings]
command = "recode"
args = ["press", "mcp"]
```

**From the command line:**

```sh
recode press publish report.html --title "Weekly report"     # one page
recode press publish site/ --title "Prototype"               # a folder, index.html at its top
recode press publish site/ --id <id> --base-version 3        # a new version of a pressing
recode press list                                            # what there is
recode press read <id>                                       # a version's index.html
```

Each version records who made it: `Recodeing (<model>)` for Recodeing's agent, such as
`Recodeing (sonnet)`; the name the agent's MCP client sends for other agents, which is
`claude-code` for Claude Code and `codex-mcp-client` for Codex; and `you (command line)` or
`you (gallery)` for you. An agent may also give a version a label, which the gallery shows beside
it.

These three were checked on 4 December 2026 with Recodeing's agent on a Claude plan
(`--provider claude-agent --model sonnet`), Claude Code 2.1.335 and Codex 0.174.0. Each published a
page that opened in the gallery, in Chromium and in WebKit (the Mac app's engine). Claude Code
and Codex both speak MCP 2026-07-28, which sends the client's name with every request; older
clients send it once when they connect, and both work.

## The gallery

Inside Recodeing the gallery is one of the app's views: it takes the dashboard's theme, fonts and
panel material, and the wallpaper shows behind it. At the top are **New** (ask an agent, upload
files or a folder; hidden files such as `.DS_Store` are left out) and **Serving on this Mac**, which
holds **Stop serving**. Below them, **All**, each kind with its count and **Deleted** choose what
the grid shows, and the search box narrows it by title. Newest changes come first.

Each card shows a small picture of the page's live version, its title, its kind, when it last
changed and that it is private to this Mac. The picture is the page itself, drawn 960 pixels wide
and scaled down, with no scripts: its frame has an empty `sandbox`, so it cannot run code, submit a
form or open anything, and it takes no clicks.

Open a card to see the page with every version beside it. Pick a version to look at it, and
**Restore** to make it live again as a new version. **Open in a new tab** opens the page on its
own (in the Mac app, in your browser).

Agents cannot delete a page. `delete_pressing` only asks: the card shows the request with
**Delete** and **Keep**. A deleted page waits under **Deleted** for 30 days, where **Bring back**
restores it, and is then removed with its files.

## Panels on Home

Ask for a dashboard in Recodeing itself, such as "Add a panel showing what my agents are doing", or
click **New panel…** on Home. The agent publishes a page that says it is a panel, and Home offers it:

1. The offer says what the panel could read. **Add to Home** puts it there and allows exactly that.
   **Not now** stops the offer.
2. The panel gets new data every five seconds while Home is open, and stays there after a restart.
3. **Change…** starts a message to the agent about that panel. A new version shows by itself within a few
   seconds. If it asks to read more, it gets nothing new until you click **Allow**.
4. **Undo last change** makes the version before it live again. **Remove** takes the panel off Home; the
   page stays in Pressings.

| A panel can ask for | What it gets |
| --- | --- |
| `agents` | Your conversations: title or first words, project, model, state, tokens and cost |
| `costs` | Totals of tokens and cost, by model and by kind of work |
| `tools` | Which tools ran, how long they took and which failed |
| `corrections` | The mistakes you reported, in your words |

**Report a mistake** under a reply in Chat keeps a note of what was wrong. The notes stay on this computer,
200 for each project, with what looks like a credential taken out. A model reads
them only when you type [`/investigate-mistakes`](RIFFS.md#investigate-mistakes).

A panel is held more tightly than a page in the gallery, because it is given your data. It can load only its
own files: no other host, no new tab, no form. It cannot read the dashboard, and its frame cannot be sent to
another address. A value that nobody knows, such as the cost of a model without a price, reaches the panel as
unknown and not as 0.

**Limits:** `agents`, `costs` and `tools` cover every project on this computer; `corrections` are those of the
open project. `agents` holds the 50 latest conversations and `tools` the 50 latest calls. Whether numbers are drawn
correctly is up to the page the agent wrote. A panel cannot save anything, start an agent or change a setting.
Home holds 12 panels and looks for new ones in the 40 pages that changed last. A panel's scripts use this
computer's processor without a bound. Browsers have ways to the network that no page policy covers, such as WebRTC.
Checked in Chromium, not yet in WebKit, which the Mac app uses. There are no panels in the demo, on a
cloud dashboard or in the terminal.

## How it works

`recode press serve` is one small server per Mac. It listens on `127.0.0.1` on a port it keeps
between runs, and holds a lock so a second one does not start.

| Path | Holds |
| --- | --- |
| `<data>/pressings/pressings.db` | Pressings, versions and their files (SQLite) |
| `<data>/pressings/blobs/` | File contents, stored once each by SHA-256 |
| `<data>/pressings/gallery.token` | The gallery's key (mode 0600) |
| `<data>/pressings/port` | The port, kept between runs |
| `<data>/pressings/server.json` | The running server's port and process, while it runs |
| `<data>/pressings/serve.log` | The server's errors |

`<data>` is Recodeing's data folder: `~/.local/share/recode`, `$XDG_DATA_HOME/recode`, or
`$RECODE_HOME/data`.

Pages are served at `http://127.0.0.1:<port>/p/<id>/v/<version>/` with a
`Content-Security-Policy` that sandboxes them: a page runs its scripts in an origin of its own,
so it cannot read the gallery, its key or its API, and it keeps no cookies or storage. Besides
scripts, styles and fonts from a short list of well-known hosts, which `pressing_guide` names, it
may load only its own pressing's files. The contract has the whole policy.

Each page is limited to its own folder. Its scripts, style sheets, fonts, images, media, workers
and `fetch` may come from this server only under its own pressing's folder,
`http://127.0.0.1:<port>/p/<id>/` (any version of it), not from the server as a whole. A page that
knows another pressing's id still cannot load or run anything of that pressing's; the browser
blocks it. To use a file in two pressings, publish it in both. A path in the policy holds only
until a redirect, after which browsers match the host alone, so the server never answers a
request under `/p/` with a redirect: `/p/<id>/v/<n>` without its slash is a 404 that names the
right address.

In the gallery the page's frame is sandboxed as well: the page may run scripts and open new tabs,
nothing more. Whatever loads in that frame runs in an opaque origin, so a page that sends its frame
to the gallery's own address cannot reach the gallery's key or sign the gallery out. A link with
`target="_blank"` opens a new tab sandboxed the same way: no cookies or storage, so a site that
needs a sign-in may not work there. A link that would load another site in the page's place does
nothing. In the Recodeing Mac app a new tab opens in your default browser instead, as every link
from the app does, and there it is an ordinary tab.

The gallery and its API need the key, which reaches the gallery in the link's `#token=` part and
never in a URL the server sees. Every request must name the server's exact host; every change
must also come from the gallery's own origin.

## HTTP API

Every route needs `Authorization: Bearer <token>`. Routes that change something also need
`Origin: http://127.0.0.1:<port>`.

| Method and path | Does |
| --- | --- |
| `GET /api/pressings?q=&kind=&deleted=1` | Lists pressings, with counts per kind and the recent ones |
| `POST /api/pressings` | Publishes an upload from the gallery (author `you (gallery)`) |
| `GET /api/pressings/{id}` | One pressing with every version |
| `POST /api/pressings/{id}/restore` | Makes a version live again, as a new version |
| `POST /api/pressings/{id}/delete` | Confirms a delete |
| `POST /api/pressings/{id}/keep` | Turns down an agent's delete request |
| `POST /api/pressings/{id}/undelete` | Brings back a deleted pressing |
| `GET /api/wait?since=` | Waits up to 25 seconds for a change |
| `POST /api/stop` | Stops the server |

Without the token: `GET /healthz` answers `{"ok": true, "pid": …}`, and the pages under `/p/`
are served to anyone on this Mac who has the link.

## Stopping it, and removing it

Stop the server with **Stop serving** in the gallery, `recode press stop`, or **Stop Serving
Pressings** in the Mac app's Recodeing menu. Opening the dashboard starts it again; set
`RECODE_PRESS_AUTOSTART=0` to keep it from starting by itself.

To remove every pressing, stop the server and delete `<data>/pressings/`.

## Limits

- Local only. Links open only on this Mac; `url.tailnet` is always `null` until Tailscale
  support arrives in slice 2.
- The only kind is `page`.
- The demo (`recode dashboard --demo`, and the Mac app before it has a project and a model) has
  no Pressings; its view says so.
- A page cannot load any file of another pressing's, even with its id (see above). A link can
  still open another pressing's page in a new tab, where it runs under its own policy, in an
  origin of its own.
- `/p/<id>/v/<n>` without the final slash is not found rather than redirected (see above).
- Inside the gallery a page's links open only as new tabs, and those tabs are sandboxed: no
  cookies or storage, so a site that needs a sign-in may not work there. In the Mac app they open
  in your default browser as ordinary tabs.
- No sharing or comments yet (slice 3).
- A card's picture runs no scripts, so a page that builds itself with scripts shows only what its
  HTML holds before they run, which may be an empty page.
- Each card on screen loads its page to draw the picture, styles, fonts and images included, from
  the hosts a page may use. A heavy page costs as much to show as a card as it does opened.
- The gallery's panels use the dashboard's material without its blur: a page on another origin
  cannot blur the wallpaper behind it. Where the material leans on blur, the panels get the same
  heavier fill Recodeing uses in a browser that cannot blur.
- A change to the theme or material reaches an open gallery when the dashboard's theme, mode or
  font changes, or when the Pressings view is opened again.
- Pages have no abilities beyond the sandbox: no storage, no calls to agents or your connectors
  (slices 4 and 5). Only a panel on Home is given data.
- The gallery's key protects the gallery from other websites, not from software running as you.
  Anything that can run commands as you can read the key and act in the gallery as you.
- A page's files are served whole from memory, so a very large file takes memory while it loads.
- One read through `read_pressing` returns at most 256 KiB; a single longer line is cut.
- Republishing can grow a pressing past 256 files, because the limit counts one publish.
- A publish from files never reads Recodeing's data folder or files whose names look like they
  hold secrets (`.env`, `id_ed25519`, `*.pem` and the like). The check is by name and place, so a
  secret in an ordinary-looking file is not caught.
- An MCP client that sends no name is recorded as `an MCP client`. The name is whatever the
  client says; it is a label, not proof of who made the page.

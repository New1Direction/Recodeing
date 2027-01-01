# Live dashboard, Mac app, and editor launchers

The dashboard (`recode dashboard`) and the **Recodeing** Mac app (`Recodeing.app` / `recode open`) provide the full local graphical workspace on `127.0.0.1`. Alongside single-agent chat conversations (with questions, approvals, worktree threads, inline/code-block copy controls, and receipts), it includes **Multi-Agent Swarms** (`/swarm`), **Bots**, **Pressings**, **Files** IDE, **Browser** (Field), **Project scores** (Uphill score targets), **12 Looks**, and **24 live wallpapers**. Heavy panels such as **Swarms**, **Pressings**, and **Project scores** lazy-load on first use to keep startup fast.

![The Recodeing dashboard showing the workspace sidebar, looks/wallpaper surface, and structured turn view.](assets/live-dashboard.png)

*The local dashboard and Mac app share one strict-CSP UI (`Hot-reloadable` from any checkout via `--ui-dir` or Live UI).*

## Try it without an AI account

From the repository root, build the binary (or install a release with [`install.sh`](../install.sh)) and start the offline demo:

```sh
cargo build --locked
./target/debug/recode dashboard --demo
# Or open directly in a frameless standalone window:
./target/debug/recode desktop --demo
```

Open the private link printed in the terminal (or wait for `recode desktop` to open it automatically). Click **Try the demo**, send the suggested task,
and answer the database question. You can also explore **Files** (`⌘L` to send highlighted code to Chat, `⌘S` to save), **History** (spawn isolated Git Worktree threads and click **Diff** / **Open PR**), or try the zero-install [Browser OS](https://new1direction.github.io/Recodeing/app/) (`?mode=web`). The demo answer is scripted: this checks the interface, not model
quality. No AI provider is contacted. The demo uses a separate temporary project and deletes it
when the listener exits normally. Keep the launching terminal open; after the session ends, press
Ctrl-C there to stop the listener. Add `--exit-after-session` to stop the listener automatically
when the one browser session ends. Closing the terminal ends it like Ctrl-C does. If it is killed (`SIGKILL`), the
temporary directory stays behind. Starting another session requires running the command again.

The demo still requires a built `recode` binary; it is not an installer or a new-project wizard.
For a custom script, `recode dashboard --project /path/to/project --mock script.json` runs a
scripted mock in that project. A custom mock can request tool actions, subject to the gate rules.

For a real model, select your project, provider and model, and set the provider's credentials in
your environment:

```sh
./target/debug/recode dashboard --project /path/to/project \
  --provider openai --model YOUR_OPENAI_MODEL
```

`RECODE_MODEL` can supply the model instead of `--model`; the demo and `--mock` do not use it.
The default provider is Anthropic. Local OpenAI-compatible servers and OpenRouter are also
selectable; the chat adapter has scripted-server coverage, not real-service compatibility
verification. The link is local to the machine running the command. The terminal launcher does
not automatically open it.

## Connect a provider in the Models panel

The **Models** button opens a panel that lists the providers in a fixed order and shows which
are connected.

| Provider | How it is connected | What is stored |
| --- | --- | --- |
| Claude (`anthropic`) | Paste an API key | `ANTHROPIC_API_KEY` in the lockbox |
| ChatGPT plan (`chatgpt`) | **Continue with ChatGPT**: sign in in your browser. See [Use a ChatGPT plan](CHATGPT_PLAN.md) | Tokens in `~/.local/share/recode/chatgpt-auth.json`, mode `0600` |
| OpenAI API (`openai`) | Paste an API key | `OPENAI_API_KEY` in the lockbox |
| OpenRouter (`openrouter`) | Paste an API key | `OPENROUTER_API_KEY` in the lockbox |
| Gemini (`gemini`) | Paste an API key | `GEMINI_API_KEY` in the lockbox |
| Local server (`local`) | Give the address of an OpenAI-compatible server | The address in your settings file |

The lockbox is `~/.local/share/recode/secrets.json`, mode `0600`. A key set in the environment
wins over a stored one. The panel shows a key only in masked form. Disconnecting removes the
stored key or sign-in.

### Which models are offered

The lists of models follow what your accounts offer now. You do not have to connect an account again
to get a new model. The terminal's `/model` has the same list.

| When | What is asked |
| --- | --- |
| The dashboard or the terminal has started | Every connected account, in the background |
| The page reads the lists, or `/model` is opened, ten minutes or more after that | The same. What is known is shown at once, and the open list changes in place |
| An account was connected, or a key saved | That account |
| **Refresh** in the Models panel (`POST /api/models/refresh`) | Every connected account. The answer waits up to 35 seconds for them |

Each account is asked at the address that its requests go to, with its own key or sign-in: a key for
`GET /v1/models` or the same of its provider, a ChatGPT plan with its sign-in, and a Claude plan by
starting `claude` for a moment, which costs no tokens. No other server is asked. The panel says when that
was, and why it failed if it did; the list before it stays. `GET /api/providers` has the same for each
account in `list`: `asked_at` and `answered_at` in seconds since 1970, `asking`, and `problem`.

First come the models that Recodeing knows to be good, then the others that the account lists, newest
first. A model has one row, whatever it is called. A list of twelve or more has a search box, and in the
terminal typing searches.

**Limits**

- `RECODE_NO_MODEL_CHECK=1` turns the asking off, but not **Refresh**. A dashboard with `--demo` or
  `--mock` never asks.
- OpenAI lists models that cannot hold a conversation, such as those for speech and pictures, without
  saying so. They are left out by their names, so a new kind can slip through until its name is known here.
  From OpenRouter only the models that can use tools are listed.
- Only Anthropic says when a model was shut down. A name that another provider no longer has goes from
  Recodeing's own rows with a new version.
- A Gemini plan's program does not name its models. Its list is the one that comes with Recodeing.
- The lists are saved in `model-lists.json` in the cache folder, without keys. A price in it, which
  OpenRouter gave, counts for a spend limit when Recodeing has none for that model.

There is no field for a Claude subscription token. Anthropic does not allow those tokens in
other tools, so the panel stores what you paste for Claude as an API key. A token already in
`ANTHROPIC_AUTH_TOKEN` in your environment is still used by the agent, and disconnecting Claude
removes one that an earlier version stored.

The ChatGPT plan and the OpenAI API are two providers. A plan is never used in place of a key, or
a key in place of a plan.

**Limits:** "Connected" means a credential is stored or set. The panel does not check it with the
provider. The built-in model list is a starting point and may name models your account cannot
use; only the ChatGPT plan's list is read from the provider, once per sign-in. Keys and tokens
are plain text in owner-only files, not in an operating-system keychain.

## The Mac app

On a Mac, the [installer](../README.md#install) puts `Recodeing.app` in `~/Applications`. From a
checkout, `scripts/build-macos-app.sh [output_dir] [binary_path]` builds it. The app is a small
native window: it starts `recode dashboard`, shows it in its own window with its own Dock icon,
and stops it when you quit. It does not need a browser. Opening the app while it is running
brings its window forward. Choose **File › Open Project…** (⌘O), **File › Open Recent**, or drag
a folder onto the Dock icon to switch projects inside the app; from a terminal, `recode open` (an
alias for `recode desktop`) or `recode open --project /path/to/repo` opens or focuses
`Recodeing.app` on macOS when installed (pass `--browser-window` to open a separate browser app
window instead).

The active project and model are saved in
`~/Library/Application Support/Recodeing/launch.conf` (`project=`, `provider=`, `model=`), and
your last selected provider/model from the Models panel is also persisted in
`~/.config/recode/settings.json` (`ui.default_provider`, `ui.default_model`). Switching projects
or models inside the dashboard saves automatically across restarts: use the topbar Workspace
popover (which includes **Choose folder…** ⌘O inside the Mac app and flags missing recent
folders) or **File › Open Project…** / **Open Recent**. Until a project is chosen, the app asks for
one at launch when a model is already set up (a provider in `launch.conf`, a default saved from
the Models panel, a stored key, or a Claude or ChatGPT plan connection). When none is, it first
runs `recode setup --auto`, which connects a Claude, ChatGPT or Gemini plan this Mac is already
signed in to and makes the first one the default (it waits at most 30 seconds); then it asks for
a project. It opens the offline demo when no plan is found or when you press Cancel. Choosing a project writes only `project=`: an empty
`provider=` and `model=` leave the choice to your saved Models-panel default. [Bots](BOTS.md) are on by default for live projects;
set `bots=off` to keep them off (`bots=on` keeps them on), and any other value is noted in the log
and changes nothing. `ui_dir=` turns on [live UI](#change-the-page-while-you-use-it-live-ui), and
**View › Reload Page** (⌘R) reloads the page. Output goes to `~/Library/Logs/Recodeing.log`, which only you
can read; the private session link is never written there. Links to other sites, including the
ChatGPT sign-in, open in your default browser.

**Limits:** The window uses the system web view (WebKit), so effects that need Chromium, such as
the refraction in the liquid glass material, do not show. The window source is one Swift file,
`packaging/macos/RecodeingApp.swift`; it is packaging and holds no agent logic. Building it
needs the Swift compiler from Apple's command line tools. Without it the script builds a
launcher that opens the dashboard in Chrome, Edge or Arc instead. The app is signed ad hoc and
is not notarised, so a copy downloaded from elsewhere is blocked by macOS until you allow it.
The installer's copy is not blocked: curl doesn't mark files as downloaded (checked: the installed
app has no quarantine flag).
Opening the Models panel, quitting and reopening were checked by hand on one Mac; file upload,
downloads and the microphone button in the app window were not. `recode open --project <dir>`
hands off to `Recodeing.app`, whereas passing `--model`, `--provider`, `--demo`, `--mock`,
`--port`, or `--exit-after-session` opens a separate browser window because the Mac app reads its
initial settings from `launch.conf`. Switching from Demo mode to a live project via **Choose
folder…** restarts the embedded server to enable live providers and Bots, whereas switching between
two live projects via the topbar Workspace popover switches in place and updates `launch.conf`.

### Change the page while you use it (live UI)

Recodeing's page is plain HTML, CSS and JavaScript in `crates/recode-server/ui`, built into the
binary. To change it without rebuilding, set `RECODE_UI_DIR` to that folder in a checkout:

```bash
RECODE_UI_DIR=~/code/Recodeing/crates/recode-server/ui recode dashboard --project ~/code/Recodeing
```

In the Mac app, add `ui_dir=` with the same folder to `launch.conf` and reopen the app. The server
then reads every page file from the folder each time the page asks for it, so an edit shows on
the next reload: **View › Reload Page** (⌘R) in the app, or the browser's reload. A reload
rejoins the running chat. Open the same checkout as the project and the agent can change the
page you are using, and you see each change on ⌘R. A **Live UI** pill in the top bar says the
mode is on, and the terminal or the app's log names the folder.

To change a value yourself, ⌥-click the part of the page: **Restyle one part of the page** lists the rules that
style it with file and line, and **Save** writes your values into that rule in the folder's
file. See [Restyle one part of the page](MATERIALS.md#restyle-one-part-of-the-page).

The page's main script is written in parts, the files in the `dashboard` folder there. The page gets them as one
`/dashboard.js`, joined in the order of their names, so an error in the browser counts its lines over all of them.

**Limits:** Live UI covers the page only. A change to the server, the agent or the Mac app still
needs a rebuild, and the page's files must match the running build: a page that calls an API
this build lacks fails the same way a mismatched release would. The folder is checked once at
startup: if it is not a folder, or it lacks `index.html` or `dashboard/01-start.js`, the server refuses to
start and says why. After that, only the page's own files are read, each by its fixed name,
never through a symbolic link, and at most 16 MB each. A file that cannot be read is an error the
page shows, never the built-in copy. Files are read in full on every request, which suits one
person's machine but is slower than the built-in copies. Verified with the server's live UI
tests and a page rendered in WebKit before and after an edit in the folder.

## Run Claude Code, Codex or Pi on the CLI page

The **CLI** page runs a command-line agent that is already installed on your computer, inside the
project folder. Recodeing looks for `claude`, `codex` and `pi` on your `PATH` and shows which are
installed. `/claude`, `/codex` and `/pi` open the page with that tool selected. Each tool uses its
own sign-in and its own settings; Recodeing does not read or store them.

The dashboard's permission mode is passed to each tool in the way that tool supports:

| Permission mode | Claude Code | Codex | Pi |
| --- | --- | --- | --- |
| Ask | Its own prompts | Its own prompts | Read-only tools (`read`, `grep`, `find`, `ls`); MCP servers, extensions and project-local Pi files off |
| Workspace | Edits accepted | `--full-auto` | The read-only tools plus `edit` and `write`; no shell tool; MCP servers, extensions and project-local Pi files off |
| Free | No prompts | No approvals and no sandbox | All tools |

Pi does not ask before it uses a tool, so the mode is applied by taking tools away. The session
log says which limit applied.

With "no questions" and the sandbox on, they get what Workspace gives them, as Recodeing's sandbox does not reach them.

**Limits:** These tools are other programs. Recodeing starts them and shows their output; it
does not check what they run, and their work does not appear in the work receipt. Outside Free
mode Pi runs without its extensions and MCP servers, so anything that needs them works only in
Free mode. The limit is on the tools the model can call: in an interactive Pi session, a line
you type yourself that starts with `!` is still run by Pi as a shell command. In Workspace mode
Pi can write any file you can, including files that another tool later treats as configuration. Pi cannot be chosen as the helper-agent runtime. The Pi arguments are covered
by tests; a real Pi session was not run in automated tests.

## Before you send a task

Review the project, provider and model displayed on the page. These are the selected settings, not
proof that the provider, credentials, model or sandbox are available. A real provider can receive
relevant project content and may charge for calls. The dashboard starts the child with `--no-save
--gate workspace --booth required`, or as [you chose](REFERENCE.md#how-much-the-agent-may-do) on the page or in
the terminal (a project's settings file cannot). With `gate.mode` set to `free` alone, the page says **No
Questions · Sandboxed**. User-configured gate rules can still permit calls without a question.

The required command sandbox restricts writes and network where available, but does not restrict
reads; if it cannot be applied, the command is refused. It does not confine provider requests or
turn project files into a security boundary. See [safety and boundaries](SAFETY.md).

## Use the live session

Start a task from **Home** or from the chat box. Home's box is the same front door: **Start**
sends the task to the chat, and **Run in background** opens background tasks with your text filled
in (nothing starts there until you press Launch). If the agent is already working, Home leaves
your text in the chat box so you can choose what to do with it.

While the agent works, **Enter** (or the send button) steers it: your message reaches it after its
current step. **Later**, or ⌘/Ctrl+Enter, queues the message for after the task instead. Steering
can lead to more model calls.

A permission request shows what it would do in plain view. For a command, that is the exact
command and the folder it runs in. For a file edit, it is each file with the lines that would be
removed (red), added (green) and kept (plain), so you read the change, not a block of JSON. The
exact call is still there under **Full request**. **Allow once** covers that one call; **Deny**
refuses it. A command that asks to run outside the sandbox, because it needs the network or a
file outside the project, may add **Always allow `<program>` outside the sandbox**: that answer is
kept for the project, and later commands of that program leave the sandbox without a question
([limits](SAFETY.md#leaving-the-sandbox)). On a phone the card scrolls as one piece and its buttons stay in view. Dismissing a choice closes it and ends the agent's turn without
choosing for you; the chat stays open, and your next message is your answer. Dismissing a
permission request refuses that call. An approval does not guarantee that the files or environment
stay unchanged while you review it.

**Stop** ends the turn, and you can go on in the same chat. The page says **Stopping** until the agent
has stopped. Messages it had not taken yet are back in the message box. Effects already started may remain.
With a [spend ceiling](REFERENCE.md#spend-ceiling) a chat whose reply you stopped, or whose reply broke off, cannot
go on: what the reply cost is not known, so the next request is refused with `spend_unknown`. Start a new chat then.

**When an answer fails**, because the connection drops or the model is busy, the chat says why and you can go on in
it. What the agent had written stays, and so does what its tools did. It is told which of its last calls have an
unknown outcome, so that it looks before it repeats one. Nothing is sent or run again by itself: messages that it had
not taken are back in the message box, and a `/ralph` loop ends. When the conversation has become too long for the
model, it is shortened, and you send your message again. **Limits:** of a reply that broke off only the text is kept,
and not its thinking. What it cost is not known.

With a Claude plan, the `claude` program first asks again by itself when the connection drops, which can take some
minutes. The page says **Working** until then. The answer then goes on behind the part that `claude` had whole, or it
starts over: the chat says so, and what it had shown of the answer is gone.

**End session** discards undelivered queued messages and allows the active turn to finish; it may
still issue further model calls or run tools. A question may still need an answer.

When the connection drops, or you load the page again, the page finds back to your chats by itself and shows
what it missed. The agents work on meanwhile, also when you close the tab, and end with the dashboard. A
message is never sent again by itself: one that did not arrive is back in the message box. When the page cannot
tell whether one arrived, it says so, and you should look before you send it again. There is no rollback.

### Several chats at once

**New chat** opens a chat beside the others. Each has an agent of its own, and they all work in the project's
folder. The list on the left names the open chats, the newest first, and says which one is working or needs
your answer. With more than one open, the line above the message box says which chat gets what you type.

- Going to another chat stops nothing. Your text, the cursor, the words you marked and your place in the chat
  are as you left them when you come back.
- A message is in the chat as soon as you send it. Its tag says what it waits for until the agent takes it. One
  that a [hook](REFERENCE.md#hooks) refuses is back in the message box when the agent has nothing more to do.
- The model, its helpers, the mode and the effort are those of the chat. A new chat begins with the ones of the
  chat it is opened from.
- When a file is changed from another chat, this one says so and names the file.
- **Undo Turn** takes back the newest turn of the chat it is in. What another chat changed while the turn ran
  stays, and the receipt names it.
- When you come back to a chat that was idle, its agent reads the list of the project's
  [latest conversations](MEMORY_AND_VAULT.md#memory) again before its next turn.

Limits:

- Nothing keeps two agents from work that does not fit together. An edit of a file that changed since the
  agent read it keeps the other change, or is refused until the agent has read the file again
  ([the rule](TOOLS.md)). A command that writes to a file is not checked like that.
- **Undo Turn** takes nothing back when another chat changed one of the turn's files while it ran, and names the
  file. It knows whose the newest 10,000 changes since the start of the dashboard are, as far as the agents report
  them; anything else that changed meanwhile goes with the turn. `recode undo` in a terminal takes back the
  project's newest turn, with everything that changed while it ran.
- At most 32 chats are open. Beyond eight, those that are idle and on no page are closed. They are saved, and
  open again from the list.
- The permission level is the same for all chats. Changing it starts every agent again and ends their turns.
- A swarm, a thread, a bot and the Oracle start with the model that was chosen last, in whichever chat that was.
- An agent reads the settings, skills and MCP servers when it starts. A change of them reaches new chats, and not
  the agents that are there already.
- A shared link shows the chat that was opened last when the guest came. It says nothing of the others.
- Another project closes all chats of this one. Text that you had not sent is then in the message box. So is a
  message that an agent may just have taken: the page says so then.
- Pictures in the message box are gone after a reload. The text is kept.
- When the dashboard was started again its link is a new one. The page says so and keeps your text, but
  you have to open the new link.

The page's part is tested with `crates/recode-server/tests/open-chats.test.cjs`, `many-chats.test.cjs`,
`lost-chats.test.cjs`, `rejoin.test.cjs` and `chat-actions.test.cjs`, the dashboard's with `crates/recode/tests/two_chats.rs`, and both
together in Chrome with [`bench/two-chats`](../bench/two-chats/README.md).

Limits of the approval preview: it is drawn from the call's own input. An edit's removed lines
are the text the agent asked to replace, not a fresh read of the file, and a whole-file write
shows only the new text. Up to 20 files and 300 lines per side are drawn; a longer preview says
it is shortened and opens **Full request**, which is always exact. Calls other than edits and
commands show their exact input. Verified with `crates/recode-server/tests/change-review.test.cjs`
and a scripted session at 390 and 1280 pixels wide.

### Looking at a project does not run its programs

A project's `.git/config` can name programs for Git to run: filters, hooks, and ways to compare, merge or
fetch files. So can the files it includes and the settings of its submodules. A folder you downloaded with
its `.git` brings all of them along. To show your changes, the guided tour, the check before shipping, or
the diff of a worktree, swarm worker or bake-off entry, the dashboard runs Git with those switched off, and
Git fetches nothing. What your own Git settings name still runs, such as Git LFS set up for all your
projects. Only hooks do not, not even your own.

Limits:

- What you start yourself and what changes files or commits runs the project's filters and hooks, as Git
  does: commit, push, reverting a whole file, merging, a run in a worktree, and the look right before
  those. Without its filter, a project with git-crypt would commit its secrets as plain text. The diff at
  the end of a Walk Away run is made the same way.
- When only the project names a file's filter (`git-crypt`, `nbstripout --install`,
  `git lfs install --local`), the file can show as changed when it is not, and a single hunk of it cannot
  be staged or reverted. The whole file can.
- Edits inside a submodule are not shown. That it is at another commit is.
- When the project's Git has only a part of its files (`git clone --filter`), what is missing is not shown.
- This needs Git 2.31. An older one still runs the project's filters, and before 2.26 no changes are shown.
- Which settings can run a program was checked in the lists of Git 2.50 and 2.54. A later Git can add one.

Verified with `crates/recode-server/src/changes_api/checkpoint_tests/programs.rs`, with Git 2.50 and 2.54.

### Checkpoints

`/checkpoint [note]`, or **Save a checkpoint** on the page **Checkpoints** of **Changes**, saves the project's
files as they are, byte for byte: the ones Git tracks and the new ones. **Go back to it** at a checkpoint puts
its files back, and `/rewind` those of the newest one, with the permission bits they had then: a file you made
readable for everyone since is private again, and so is a private folder that was deleted since. Neither changes your repository: what is staged, its commits and
its objects stay as they are.

**A rewind can be undone.** Before it writes anything, it saves every file it is about to change, ignored
ones too, in a checkpoint of its own, named after where you went back to. If that copy cannot be made,
the rewind does not start. It also does not start when the checkpoint is no longer complete, when one of
the files changes at that moment, or when it would have to delete something of yours, such as a folder
that now has the name of a file in the checkpoint.

**It does not remove files made after the checkpoint.** They stay, and the message says how many there
are. If you made a new file where the checkpoint has one by the same name, that one is written, and yours is
in the copy. Files are removed in one case only: when you undo a rewind, those which that rewind had brought
back go again, as long as each has the content it was brought back with. Folders that this leaves empty go
with them, also one that you had made yourself.

**What you save while it writes stays.** Right before each single file it looks again, and it removes the old
one only when its content was read once more and is in the copy. If an editor or a program saved, made or
deleted that file at this moment, the rewind stops there, leaves that file as it is, and puts back what it had
written until then.

**When it stops or fails on the way**, for example in a folder you may not write to, it puts the files it
changed back as they were, with the same care: one that something else has written to, deleted or made private
since then is left as it is. The message names the files that are not as they were before, the first ten and
how many more there are, and the checkpoint that has them. When Recodeing is killed in the middle, that
checkpoint is marked in the list.

**A file or folder that cannot be read** is not in a checkpoint, and the message names it. A rewind leaves it
as it is and names it too, also when the checkpoint has a file by that name: what is there now could not be
saved first. Such a file is never taken for deleted, or for unchanged.

**The agent and a rewind keep out of each other's way.** A rewind does not start while the agent is
working. A message you send during a rewind, from any tab or the phone, waits for it. After 20 seconds it
is refused with a notice, and is back in the message box with its images. Closing the tab does not stop a
rewind. **Undo Turn** and **Redo Turn** keep to the same rules, and wait for a rewind. A `recode` at work in
a terminal or an editor holds all three off as well, and a turn that begins there waits for them.

Checkpoints are kept for each project in Recodeing's data folder (`checkpoints/`), where only you can open
them, and are still there after a restart. The newest 20 you saved are listed, and apart from them the
newest 20 that rewinds and [bake-offs](#keep-a-variant-of-a-bake-off) made and the newest 20 that
[reverts](#take-back-a-file-a-hunk-or-a-line) made, so saving more never pushes out a copy you may need to
undo a rewind.

Limits:

- A commit is not needed, nor is a repository: see
  [folders without one](#any-folder-with-or-without-a-repository) for how much of such a folder is saved.
- New files that look private (`.env`, keys), are over 8 MiB or go past 64 MiB together are not in a
  checkpoint; the message counts them. Files Git ignores and does not track are not in it either, and are
  not counted. Repositories inside the project, submodules too, are not saved.
- Of what a file or folder has besides its content, only the permission bits are kept, not its owner,
  extended attributes or access lists. The right to run as its owner or group (setuid, setgid) comes back
  only when the file was yours and in the group that your new files get there, as with `cp -p`.
- Empty folders are not kept. A folder that is still there keeps the permission bits it has now. One that is
  gone comes back with those it had; from a checkpoint of 1.31.0 or earlier, which does not know them, only
  you can open it.
- Where upper and lower case are not told apart, as on most Macs, a file you renamed from `a.txt` to
  `A.txt` gets its old content back, and its name can be in either form.
- What your last commit has is not copied but read from your repository. If you drop that commit and Git
  deletes it, the checkpoint is refused as a whole.
- An editor, or a program started from the dashboard, can write to the same files during a rewind. So can a
  `recode` of 1.31.0 or earlier, one started with `--no-save`, and one whose turn has waited five seconds for
  the rewind. What they save stops it, as said above. One thing is lost: what a program writes into a file
  that it had opened before the rewind replaced it, such as a log that is kept open. That goes into the old
  file, which is gone.
- When something else saves the same file twice at the very same moment, one of the two stays beside it
  as `.recode-…`, and the message names it.
- Two files change places in one step where the disk can do that, as a Mac's own disk and most Linux disks
  can. Elsewhere a file is missing for a moment while it is replaced. On a disk that can neither do that nor
  give a file a second name, a rewind stops at the first file and changes nothing.
- When Recodeing is killed while it writes a file, the new file or the old one can stay beside it, named
  `.recode-…`. Look into it before you delete it. After a power cut right after a rewind, files can be empty:
  go back to the checkpoint once more.
- A project you move starts with an empty list. The checkpoints of a project you delete stay in the data
  folder until you delete them.
- In the in-browser build, checkpoints are in the page's memory and are gone when you close it.

Verified with `crates/recode-server/src/changes_api/checkpoint_tests.rs`, the tests in the folder of that
name, `crates/recode-server/src/changes_api/snapshot/tests.rs`, the tests in its folder, and
`crates/recode-server/tests/checkpoints.test.cjs`. There a program writes to a file at each moment that
matters. A full disk, and a disk on which files cannot change places, are only imitated.

### Take back a file, a hunk or a line

**Revert** in **Changes** takes back what it stands beside: the whole file at its name, one group of lines (a
hunk) at the line above it, and one line at the line you point at. **Delete** removes a new file and **Bring
back** restores a deleted one. **Stage** puts one group of lines into Git's index.

**Only what you see is changed.** Each request says which state of the file the page shows. If you, an editor
or the agent changed the file since, or it was committed or staged, nothing is done, and the list is drawn
again. So is one that changes at the very moment it is written: it is written with the same care as in a
[rewind](#checkpoints). A page that was open since before an update has to be reloaded once.

**It can be undone.** The message that says it is done has an **Undo** button. The file is copied first, into a
checkpoint named after it, `Before reverting src/main.rs`, which stays on the page **Checkpoints** and touches no
other file when you go back to it. When no copy can be made, nothing is done. That is so for a new file over
8 MiB, and for one that cannot be read. In a folder without a repository the revert is a turn of its own, and
**Undo** takes back that one, whatever the agent did after it.

**Lines end as they do in the file**, and its other bytes stay as they are, also when it is not UTF-8. When a
part of the changes does not fit the file line by line, as in a file in UTF-16, it is refused and you can
revert the whole file. That brings the file back as Git would write it, with line ends and filters. It keeps
the permission bits it has now, except those that say whether it can be run.

A revert waits for a rewind that is under way, for up to 20 seconds. It does not wait for the agent.

Limits:

- The copy has the file, not what was staged of it. When something else was staged, the message says so.
- When you revert a file while the agent is working, **Undo Turn** takes the revert for a part of that turn.
- A new link and a repository inside the project are not deleted here.
- A new file goes together with the folders that this leaves empty. They come back with the copy.
- When Git converts the line ends of a file and only those changed, the page does not show it, and a request
  is not refused because of it.
- Up to 500 changed files are listed, so only they can be reverted here. The list says how many more there are.
- When the project is a folder of a larger repository, only the files in that folder are listed and can be
  reverted or staged. The panel says how many others have changed, as a commit takes them along.
- The in-browser build has its copies in the page's memory, and does not look whether the file changed since the
  page showed it.

Verified with `crates/recode-server/src/changes_api/checkpoint_tests/reverts.rs`, the tests in
`crates/recode-server/src/changes_api/part.rs`, and `reverts.test.cjs`, `changes-view.test.cjs` and
`browser-version.test.cjs` in `crates/recode-server/tests/`.

### Keep a variant of a bake-off

**Keep Variant** brings what that variant changed since the bake-off started into your project: files that it
wrote, added or deleted, links as links, and whether a file can be run. Every other file stays as it is.

**Your own work is not replaced without a word.** When you changed or deleted one of the same files since, or
made one by the same name, nothing is changed and the files are named. **Apply anyway** then replaces them as
they are at that moment. If one changes again before you click, you are asked once more.

**It can be undone.** Your project is saved in a [checkpoint](#checkpoints) first, `Before keeping variant A`,
with every file that is about to change. It is written with the same care as a rewind: when it cannot be
finished, what was written is put back.

It waits for a rewind that is under way, and it is refused while the agent works. A variant can be kept only
in the project that the bake-off was started in. The dialog shows the newest bake-off of the open project.
A folder that is a part of a larger repository gets no bake-off; open the folder of that repository. A
folder without a repository gets [none for now](#any-folder-with-or-without-a-repository) either.

Limits:

- Files that Git ignores, new files in `node_modules` or `target`, everything in `.recode`, and a repository
  inside the project are not taken over. The message names them.
- What you have staged stays as it was.
- The variants are in a temporary folder, which the system cleans. When files are missing there that the
  variant committed, it is refused and the message says how to bring them back. If the variant could not be
  committed, they look as if it had deleted them. The checkpoint has them.

Verified with `crates/recode-server/src/changes_api/checkpoint_tests/winners.rs` and
`crates/recode-server/tests/bakeoff.test.cjs`.

### Any folder, with or without a repository

You can open any folder: an empty one, one without a Git repository, a folder inside a larger repository, one
that you can only read, and your home folder. Recodeing puts no `.git` into a folder, except when you commit with **Ship**.

**Changes** lists the files that agents changed in a folder without a repository, each compared with how it
was before an agent first changed it. You can take back a file, a hunk or a line. **Keep changes** makes the
files as they are now the new start. There is no commit, push or pull request. For this, Recodeing looks at the files
that agents changed and at no others, so the size of the folder does not matter, and it starts no other program.

**Checkpoints** are kept in Recodeing's data folder, as for any project.

**One agent at a time** should work beside your chat, in the folder itself: a thread, or a swarm worker that works in the
project itself. Nothing holds a second one back, and all of them change the same files. What needs a copy of the project for each agent is refused with a message for now, and leaves nothing in
the folder: threads and swarm workers with a copy of their own, bake-offs, Walk Away runs and `recode --worktree-task`.
They work in a project with Git that has a commit. The branches of the [Thread Debugger](DEBUGGER.md) do work here. Each
has a copy in Recodeing's data folder, and what you bring in from one is in **Changes** and can be undone.

**Your home folder** works too, and one line says what that means: agents can reach everything in it that is
not [protected](SAFETY.md#when-the-project-is-your-home-folder). A folder in it is safer. Nothing looks through a home
folder. File lists and searches cover the files directly in it and say so.

Limits:

- **Changes** cannot show how a file was that is over 512 KiB, is a link, or was one of too many that changed at once
  (over 1,500 files or 16 MiB in one turn). The panel names such files. In a home folder it also cannot tell what
  commands changed, and says that. Your own edits of a file that an agent changed are part of what is shown.
- A checkpoint is of at most 10,000 files and 256 MiB together. For a larger folder, and for a home folder,
  there is none, and the message says which limit it is.
- Files over 8 MiB, and files that look private (`.env`, keys), are in no checkpoint, and Recodeing says how
  many it left out. Neither is what a program can make again: `node_modules`, `target`, `.venv`, `dist` and folders like
  them, and what a `.gitignore` in the folder names. Of a repository inside the folder, the files are in it and the
  history is not.
- Checkpoints are made with the program Git. On a Mac without Apple's developer tools Recodeing does
  not start it, because macOS would only offer to install them, and says that there can be none. **Changes** and undo work.
- When you make a repository in the folder yourself, that one counts from then on.

Verified with `crates/recode-server/tests/any_folder_http.rs`, `crates/recode-server/tests/changes-without-git.test.cjs`,
`crates/recode-server/tests/threads.test.cjs` and `crates/recode/tests/limits_cli.rs`, on macOS and Linux as far as each of
them runs there.

### Review and tidy the changes

**Changes** opens at the right edge of the page and has four pages.

- **Files** has the list on the left and the lines of one file on the right. The files stand in review order:
  code first, then tests, docs, settings and build files, pictures and papers, and generated or lock files last,
  with headings when there is more than one kind. Within a group, the file with the most changed lines comes
  first. The first one is open until you pick another, with a press or with the arrow keys. In a line that
  changed, the words that differ are marked. A long change is drawn in parts, and one that is longer than the
  first 1,000 lines says so and has a button for the rest.
- **Step by step** shows the same changes one file at a time, in the order in which they build on each other, also
  for commits that you name, such as `HEAD~3..HEAD`. **Summarize** asks your model for a few sentences about them.
  **Open in editor** opens the file in Cursor, Zed or VS Code, at the first line that changed. Where none of them is
  found, the file opens in **Files**.
- **Problems** looks for known patterns in the lines that were added: a key or a password, text that is run as
  code, what can stop the whole program, and leftovers such as `TODO`. No model is asked. A problem can be sent to
  the agent. `/review [file]` opens this page.
- **Checkpoints** is described [above](#checkpoints).

**Comments.** A press on the number of a line opens a field for a comment. Comments stand under their lines until
**Send to the chat** sends all of them to the agent as one message. **Quote in chat** puts one line into the
message box instead.

The Board and a shared room show changes in the same way. On the Board a comment is saved with its task. The diff of
a team (swarm) is plain text, with the files in the same order.

**Tidy into commits** asks the agent, as a normal task in the chat, to split your uncommitted
changes into a few clean commits with clear messages. It is told not to edit files, push, or
rewrite existing commits, and to show the new commits when done.

Limits:

- The order is a rule of thumb from file names and sizes, not an understanding of the change.
- Changes are shown one below the other, not side by side.
- Comments that were not sent are in the page only, and are gone when you load it again.
- **Problems** knows a short list of patterns and stops at 24 of them. That it found none does not say that the
  change is right.
- Tidy runs under your permission mode like any task; the instructions are a request to the model, not a
  guarantee, so check `git log` afterwards. It works on uncommitted changes only.

Verified with `changes-view.test.cjs`, `changes-tabs.test.cjs`, `diff-view.test.cjs`, `screens.test.cjs` and
`shared-room.test.cjs` in `crates/recode-server/tests/`.

### How a turn reads in the chat

Your message comes first. While the agent works, one quiet line under it says what is happening
now, in plain words: "Thinking", "Reading README.md", "Running cargo test…". A thought shows its
heading or first sentence. When the reply starts, that line settles into a closed **View
activity** row with the number of steps. A failed step stays marked on the row ("1 failed"). Click
the row to see each step. Click a step to see what it was asked to do (the whole command, or its
input) and what came back.

Steps are matched to their results by call id, so two runs of the same tool are always two rows.
A step still running when its turn ends says **no result**, not done: whether it worked is not
known. Warnings, failed turns, and the session's own warning and error notices are not folded in.
They stay in plain sight. Your own `!command` runs stay in plain sight too. Info notices, such as
a retry, are steps.

A new message fades in once. Text that is still arriving does not animate word by word. The chat
follows the newest text only while you are at the bottom. Opening an earlier turn's activity stops
following, so the steps open where you clicked. With reduced motion turned on in the system, the
fades, the pulse on the live line and the arrow turns are off.

Limits: a step's line is shortened to 90 characters; the whole command is in its details and in
the tooltip. The wording comes from the tool's name and input. It covers Recodeing's own tools
and Claude Code's names. Any other tool shows its name in words. A thought's line is the model's
own words, not a summary checked against what it then did. Verified with the node tests in
`crates/recode-server/tests/chat-activity.test.cjs` and a scripted mock turn rendered in WebKit
at 1100 and 375 pixels wide; not checked against every provider's reasoning format.

### Images

Paste an image with ⌘V anywhere in the chat, drop one on the message box or the thread, or use
the **+** button. Up to 4 images go with one message. Each shows as a small preview in the
composer. A large image is shrunk to 1280 pixels on its longer side and, if it is still over
1.75 MB, saved as JPEG at a lower quality until it fits; if nothing fits, it is not attached and
the page says so.

When you send, each image is saved in the project under `.recode/attachments/`, and the message
names it there. The agent passes those images to the model with the message. Your message in the
chat shows the pictures, not the paths, and so does a saved chat you open again: the page reads
each image back from the project. Click a picture to see it full size; **Copy image** puts it on
the clipboard as PNG, and Esc or a click outside closes it. If an upload fails, nothing is sent:
your text and images stay in the composer, and the page says why.

Limits: a picture removed from `.recode/attachments/` shows as "Image not shown". The server reads
back only plain image names in that folder, never through a symbolic link, and at most 10 MB. The
agent passes at most 4 images of at most 2 MB each to the model. Whether a model can read images
depends on the model. Copying needs a browser that lets a page write images to the clipboard; the
Mac app does. Verified with `crates/recode-server/tests/chat-images.test.cjs`, the server's
attachment tests, and a scripted paste, failed upload, send and reopen rendered in WebKit. ⌘V
pressed in the Mac app itself, and Copy image, were not run by the test: both use your real
clipboard.

### Charts and diagrams in the chat

The chat draws three kinds of fenced block as pictures, right in the reply:

| Block | Holds | Draws |
| --- | --- | --- |
| ` ```chart ` | JSON: `type` (`bar`, `line`, `pie` or `donut`), `labels`, `series` (each a `name` and `values`), and an optional `title` and `units`. A single series can be just `values`. | A chart with axes and a legend, or a pie with shares |
| ` ```mermaid ` or ` ```diagram ` | A flowchart: `graph TD` or `graph LR`, then lines like `A[Box] --> B(Round)`, `A -->\|label\| C{Choice}`, `A -- label --> B`, `A -.-> B`, `A ==> B`, `A --- B` | Boxes and arrows in layers |
| ` ```timeline ` | JSON: a list of `{"when", "what"}`, or `{"title", "events": [...]}` | A dated list down a line |

For example:

~~~text
```chart
{"type": "bar", "title": "Test time", "units": "s",
 "labels": ["core", "agent", "server"],
 "series": [{"name": "Before", "values": [12, 30, 8]},
            {"name": "After", "values": [6, 14, 5]}]}
```
~~~

A block is drawn once its closing fence arrives; until then it shows as code. **Show source** under
a picture shows the block as written, with its **Copy** button. The reply's own **Copy** copies the
block's text, not the picture's labels. A block that cannot be drawn stays a code block, with one
line above it saying why, such as "Chart not drawn: series 1 has 1 values for 2 labels." Hover a bar,
point, slice or box to see its value or full label. Colours follow the dashboard's light or dark
theme.

When you use the dashboard, Recodeing's agent is told about these blocks in two sentences of its
system prompt. A live session sets `RECODE_CHAT_VISUALS=1` for the agent it starts; the terminal and
editor front ends, and `--mock` and `--demo` sessions, do not, so their models are not told. The
helpers an agent starts are not told either, since their words go to that agent, not to the chat.
Diagrams are drawn by `chat-diagrams.js`, which loads after `chat-visuals.js`; if it fails to load, a
diagram block stays code and says so.

**Pages the agent publishes.** When the agent publishes or edits a pressing (`publish_pressing`,
`edit_pressing`), the chat shows a card with the page's title and version, the page itself in a
frame, and **Open full size**, which opens the Pressings view. The frame is sandboxed to
`allow-scripts` only: the page runs its scripts in an origin of its own, with no access to the
dashboard, no storage, no pop-ups and no way to move the dashboard to another address.

Limits:

- A block holds at most 20,000 characters. A chart has at most 60 labels, 8 series and 480 values;
  a bar chart at most 160 bars; a pie or donut one series of at most 8 slices, none negative. A
  diagram has at most 40 nodes and 80 links. A timeline has at most 40 events. A label or title is
  at most 120 characters, a timeline's `what` 240. Over any limit, the block is not drawn and the
  line names the limit.
- Only flowcharts are drawn from Mermaid. Other Mermaid kinds (sequence, class, Gantt and so on)
  stay code and say so. `A & B` is not read. `subgraph`, `style`, `classDef`, `class`, `click` and
  `linkStyle` lines are skipped: subgraphs are drawn without their frame, and `click` never runs or
  opens anything. Node names are letters, digits and `_`.
- The layout is simple: layers from top to bottom (or left to right), a few passes to reduce
  crossings, no routing around boxes. Large or dense diagrams can still cross lines.
- Text that does not fit is shortened with "…"; the full text is in the hover tip and the source.
- A line chart with more than 24 points draws no dots, so hovering it shows only the series name.
- Charts are 560 pixels wide and shrink to fit a narrower chat, so on a phone their text gets small.
- The same drawing applies wherever the dashboard renders Markdown: replies, the browser model's
  replies, and the Markdown preview in the editor.
- A page's card shows the frame only when the dashboard is open at `127.0.0.1` on the Mac running
  Recodeing, because pages allow framing only from there; elsewhere, such as over Tailscale, the
  card says so. Without a running Pressings server there is no frame. Like the Pressings view,
  the frame needs the Pressings server on the port it had when the dashboard started.
- A saved chat opened again shows the card from the tool result's text; a result too long to keep
  whole may show no card.

Verified with `crates/recode-server/tests/chat-visuals.test.cjs` (charts, diagrams, timelines,
limits, markup in labels drawn as text, the fence hook in `renderMarkdown`, and the card's
sandbox and address checks) and `recode-agent`'s test that the guidance is sent only when the
front end draws the blocks. Sample charts, diagrams, a timeline and a framed card were rendered in
Chromium under the dashboard's `Content-Security-Policy` and looked at. Not checked in WebKit (the
Mac app), against a running dashboard, or with a real model writing the blocks.

## Understand the work receipt

The receipt reports the turn's observed status and up to 64 tool calls as proposed, started,
blocked, reporting success or reporting an error. It can show paths named in successful tool
inputs and links back to the activity stream. A reported success is the tool's report, not an
independent verification. A command or other tool may affect files beyond named inputs. The
receipt does not establish a complete list of changes, identify which checks ran, or prove that a
task succeeded. Missing or interrupted outcomes remain unknown. Review the project and the tool
results before relying on them.

**Limits:** The receipt is held in the page's memory, is not a saved audit, and does not provide a
complete diff or test provenance. Displayed activity can be redacted, shortened or removed from
the view. If a queued task has not yet been accepted when the connection ends, its outcome may not
appear as a separate receipt.

## VS Code

The extension is included in [`integrations/vscode`](../integrations/vscode). Build `recode` first
and put it on your `PATH`, or configure the executable's absolute path. For a local development
installation on Linux/macOS, from the repository root:

```sh
mkdir -p "$HOME/.vscode/extensions/recodeing-local.recodeing-0.1.0"
cp -R integrations/vscode/. "$HOME/.vscode/extensions/recodeing-local.recodeing-0.1.0/"
```

Reload VS Code and use **Recodeing: Try Offline Demo** from the command palette, or open a trusted
project and choose **Recodeing: Open Live Dashboard** or **Recodeing: Open Agent Terminal**. When
multiple folders are open, choose the project explicitly. The dashboard command opens a terminal
with the private link; the agent terminal starts an interactive session with `--gate workspace --booth
required`. Settings under `recode.executable`, `recode.provider`, and `recode.model` are
machine-scoped. A blank model uses `RECODE_MODEL`. The executable must be trusted and available
where the extension host runs.

To ask about selected code, select text in a local project file and choose **Recodeing: Ask About
Selection** from the editor context menu or command palette. The extension opens a dashboard
showing the excerpt and its file and lines. Review it, choose **Add selection to task**, write or
edit your question, and press **Send task**. The excerpt is not sent to the model until those
steps. Unsaved text is labeled; it may differ from the file on disk.

The excerpt travels to the local launcher over a pipe, rather than in process arguments or a
selection file. Recognized credentials are redacted before display, but redaction may miss private
information; review the text before adding it. The project file path must be relative, outside
sensitive paths such as `.env`, and at most 1 KiB; the selection is limited to 8 KiB. The extension
requires a trusted, local `file` workspace, allows at most three selection dashboards at once, and
does not send the whole active file automatically. Closing the selection session stops its listener.

You can also open `integrations/vscode` in VS Code and press F5 to run an extension-development
host. The launcher accepts one `recode-editor-context@v1` JSON line up to 32 KiB followed by EOF;
it rejects duplicate fields, invalid paths and out-of-range selections. A sender that never closes
stdin can leave the launcher waiting; the extension closes it after sending. The extension uses
separate process arguments and a local pipe, but the selected executable must itself be trusted.

## Neovim

With Neovim 0.11 or newer, add `integrations/nvim` to its runtime path before plugins load. For
example, in `init.lua`:

```lua
vim.opt.runtimepath:append('/path/to/Recodeing/integrations/nvim')
require('recode').setup({
  executable = '/path/to/Recodeing/target/debug/recode',
  provider = 'openai',
  model = 'YOUR_OPENAI_MODEL',
})
```

Use `:RecodeDemo` for the offline demo, `:RecodeDashboard` for the browser link, or `:Recode` for
the interactive agent. They run in a terminal split; the live commands use Neovim's current
working directory. You may leave `model` empty to use `RECODE_MODEL`. The plugin does not send
your active file or selection.

## Saved sessions, memory search and permissions

The left rail and chat workspace now expose several workflow controls:

- **Saved sessions (`/vault`, called Trace Vault before this release)**: Opens the saved-sessions popover to enable automatic background `.zip` bundling (`Daily`, `3 days`, or `Weekly`) into `~/Documents/Recodeing-Traces/`, export on demand, sync historical `recode.db` takes into searchable Markdown memory, or inspect RL verification counts (`verified_pass`). See [Memory, receipts and saved sessions](MEMORY_AND_VAULT.md).
- **History**: the 50 newest conversations with messages of the project folder that is open, and it follows when you switch to another folder. Limits: older ones are not listed. `recode --search-takes` finds them by their text, and `recode --resume` opens them.
- **Continuous Project Main Chat**: On an empty workspace thread, **Continue Project Main Chat** lets you resume the latest conversation in one click or enable **Auto-resume** in browser `localStorage`. Saved sessions in the sidebar display `✓ Verified` or `✗ Check failed` receipt badges.
- **Memory Search (`/recall <query>`)**: Searches local projected Markdown transcripts with literal or regex matching across the current project or all workspaces, showing exact `take#seq` pointers with one-click **Open**.
- **Live Turn Verification Receipts**: At turn end, `WorkReceipt` summarizes files modified by `patch`/`write_file`/`delete_file`/`move_file` and test/check command outcomes (`✓ Verified` vs `✗ Check failed`).
- **Effort and Keep rolling**: the effort pill beside the mode opens a menu: **Auto** (no effort is sent, so the connection's default applies), Low, Medium, High, Extra high and Max, and **Persistent** for a model that has [that mode](PERSISTENT_MODE.md). **Keep rolling** next to it takes a check command and a time limit; the chat's agent then works until the check passes (see [Keep rolling](REFERENCE.md#keep-rolling-until-a-check-passes)). Either change restarts the chat's agent with `--effort` or `--until`, and it resumes the take; neither can change while a turn runs. `GET /api/orchestrator` reports both, and with `persistent` whether the chat's model has the persistent mode. A chat that changes to a model without it goes back to Auto, and a notice says so. Limits: they last until the dashboard stops; nothing saves them.
- **Permissions Popover (`/perm`)**: Supports `Guarded (Ask)`, `Dev Allowlist` (workspace edits + read-only/test allowlist + secret-read hard-deny), `Workspace Auto`, `Full Auto (Sandboxed)` (OS confinement + secret-read deny + blocked `git push`), and `Full access`, alongside live **UltraSpeed** (`RECODE_FAST_MODEL` + cache-stable hints), **Unplugged** (`--unplugged`, see [UNPLUGGED.md](UNPLUGGED.md); while on, the pill says `· Unplugged`, an Unplugged chip sits next to the effort pill and the latest meter line shows above the message box) and **Block `git push`** toggles.

## What an agent did, step by step

`⌘J` (`Ctrl+J` on Linux) opens the **debugger** above a chat: every step with its time, its cost and what the
model was given, what went wrong first, and the way back to an earlier step. From there up to 30 agents can go on in
other ways, each in a copy of the project of its own. See [Thread Debugger](DEBUGGER.md).

## Forking a conversation

**Fork** under a reply, or `/fork` for the whole conversation, makes a copy and goes on in it. The copy
holds everything up to there: your messages, the replies, and the tools' calls and results. The
original stays as it is in **History**, and you can open it and go on in it at any time.

- **Fork** shows when you point at a reply. The copy ends with that reply. If the reply called tools,
  their results come along.
- `/fork try it with Redis` names the copy and puts the words in the message box. Without words the
  copy is called "Fork of" and the original's name.
- After a turn that failed you can go on in the same conversation, or fork from an earlier reply.

Limits:

- **The files are not copied.** Both conversations work in the same project folder, and it stays as it
  is now, also when you fork from an earlier reply. To try something with files of its own, as they were
  then or as they are now, fork [in the debugger](DEBUGGER.md#go-on-in-other-ways). A
  [Walk Away race](STUDIO_AND_CLOUD.md) or a worktree has files of its own too.
- You cannot fork while the chat's agent works, because the copy takes the place of the original and the turn
  would be cut off. Wait for it or stop it.
- A turn that was cut off while its tools ran cannot be the end of a copy. Fork from an earlier reply.
- What the original spends counts towards a spending limit in the copy too, also what it spends after the
  fork. A fork does not give the money back.
- The demo saves nothing, so there a fork starts from an excerpt of the page's text.

## Project scores

**Project scores** in the command palette shows the open project's
[Uphill](https://github.com/wevm/uphill) scores: each metric's value against the target you set.
You type exact targets, run Uphill or one category, and **Improve this** puts one opportunity, with
its numbers and rule, in the message box for you to send. See [Uphill](UPHILL.md), which
also lists its limits.

## Pressings: pages agents publish

**Pressings** in the side rail shows the pages agents publish for you, with every version, kept
on this Mac. It frames the Pressings gallery that `recode press serve` runs on its own port; see
[Pressings](PRESSINGS.md). `recode dashboard` and `recode desktop` start that server if it isn't
running, and it keeps serving after the dashboard closes. Stop it with **Stop serving** in the
gallery, `recode press stop`, or **Stop Serving Pressings** in the Mac app's Recodeing menu.

The gallery's **Ask an agent** switches to the chat and puts "Make a page and publish it with
publish_pressing: " at the start of the message box, keeping anything already there. It never
sends: you finish the request and send it. The dashboard acts on that button only when the
message comes from the gallery's own frame and origin.

To frame the gallery, the dashboard's `Content-Security-Policy` allows that one origin in
`frame-src`: `frame-src 'self' http://127.0.0.1:<port>`. Without a running Pressings server it
stays `frame-src 'self'`. The gallery's token reaches the page through
`POST /api/pressings/session`, which needs the dashboard's own token and exact origin.

Limits: the Pressings origin is fixed when the dashboard starts, so if the Pressings server moves
to another port the view stays empty until the dashboard restarts. `--demo` has no Pressings view.
`--mock` runs and `RECODE_PRESS_AUTOSTART=0` start no server; they use one that is already
running. If the server fails to start, the dashboard prints one warning and the view says Pressings
isn't running. The gallery's frame is not sandboxed, because the gallery is Recodeing's own page; the
pages inside it are, by the gallery.

## When a file of Recodeing's is damaged

A file that cannot be understood, for example after a crash or an edit by hand, is never written
over. Whatever needs it says which line of which file is wrong, and a strip at the top of the page
names the file. You can repair it in an editor, or press **Set aside and start fresh**: the file is
renamed beside itself to `NAME.damaged-YYYY-MM-DD-HHMMSS` (UTC), never deleted, and its feature
starts empty. To go back, repair the renamed file and give it its old name. A file of 0 bytes counts
as empty, because nothing in it can be lost.

This covers automations, their runs and approvals, pins, lessons, routines, bake-offs, published
apps, collected page errors, the wallpaper choice, materials, the Trace Vault's settings, the undo
journal, the two files with your saved keys, the MCP servers and projects you approved, the list of
remote agents and the keys of their services, and the database of the open project's app. What is
saved about a Claude or Gemini plan can always be found out again: when it is damaged, the Models
panel says so and **Connect** saves it anew.

Limits: only the open project and Recodeing's own files are looked at. A file that cannot be opened
at all, for example because of its permissions, is reported by the feature that needs it, and cannot
be set aside. The terminal has no such button. Keys in a file that was set aside have to be entered
again; the renamed file still holds the old ones. After the undo journal was set aside, `/rewind` to
before that moment is refused. That is noted first, so it is also refused when setting it aside then fails.
A remote agent that still runs when its list is set aside goes on, and can only be stopped where it runs.
The database of an app can belong to another project whose folder has the same name. After the keys that
you agreed to publish were set aside, you are asked about each of them again.

When `.recode` in a project is a link to a folder outside it, automations and routines are read and
saved there, so checkouts can share them. A damaged file there is reported but not set aside, because
it may be another program's, and an old `.recode/aside/` is not moved.

### What the dashboard could not save

When a model you choose cannot be saved, for example because the settings file is damaged or its folder is
read-only, the choice holds until Recodeing ends, and the page says so. What nobody waits for, such as the list
of recent projects, is a line that starts with `recode:` in the terminal the dashboard runs in. The Mac app
writes those lines to `~/Library/Logs/Recodeing.log` and does not show them.

## Local access and limits

The listener binds only to `127.0.0.1`. It checks the exact host and browser origin and requires a
fresh, unpredictable capability in the link. The browser removes the fragment from the displayed
URL and keeps it in that tab's session storage, so a reload can rejoin a live session. No cookie
is set, because a browser sends cookies to every other server on `127.0.0.1`. `recode desktop`
hands the browser a private file that forwards to the link, so the secret is not in any
process's arguments. The demo serves one browser connection at a time. The link itself stays valid
until the command exits: do not share it or publish the launching terminal's output. The
dashboard opens [any folder](#any-folder-with-or-without-a-repository). These measures reduce accidental
cross-site access; they do not protect against malicious software or browser extensions running
as the same user. Do not expose or proxy the listener to a network.

### What runs commands, and when

| Path | Guarded · Ask | Full access |
| --- | --- | --- |
| Agent tool calls | The agent asks before changes. | Allowed. |
| Commands the agent runs | In the sandbox the dashboard was started with (on by default, network off). A command can ask to leave it, and you answer in the chat. | No sandbox: commands run with your ordinary permissions and the network. Applies from the next message. |
| `!command` in the composer | The page asks before each command; nothing runs until you confirm. | Runs at once. |
| Background worktree threads | Start with `--gate workspace` and the launcher's booth setting; edits stay in the thread's worktree. | Start with `--gate free`. |
| Scheduled automations | Run only when you approved that exact command for that project. | The same. |

Entering a command in the dashboard or pressing **Run now** approves that exact command for this project.
Approvals live in your Recodeing data directory. A cloned project cannot approve its own jobs.
If the project or job changes before you click, review the refreshed row and click again. API clients
must send the job's `run_revision` from the list or save response in the JSON body of the run request.
A missing or stale revision returns HTTP 409 without approval or execution. If `.recode/automations.json`
or `.recode/automation_runs.json` is unreadable, scheduling stops. The list remains visible if only runs are unreadable.

The built-in browser, **Field**, accepts only `http` and `https` addresses and refuses link-local
and cloud-metadata addresses, including their IPv6-mapped forms. A `deny` policy, global or for
one site, blocks clicks and typing as well as navigation.

### Inline project images and E2E videos in chat

Project-relative Markdown images and videos render inline in the conversation:

```markdown
![Homepage screenshot](shots/home.png)
![Login E2E run](test-results/login/video.webm)
[Replay](.recode/captures/flow.mp4)
```

When an E2E verification command (`playwright`, `cypress`, `maestro`, `vitest`, `pytest`, or files
under `.recode/captures/`) produces recordings or failure screenshots, the page surfaces an
evidence card directly in the chat timeline. Video cards support HTTP `Range` scrubbing
(`206 Partial Content`), playback speed controls (`0.5×`, `1×`, `2×`), single-frame stepping
(**Frame back**, **Frame on**), and **Add this frame to the message**, which snapshots the current decoded `<video>`
frame as a PNG attachment in the composer.

**Limits:** Only plain project-relative paths without symbolic links and outside protected
credential paths (`recode_core::paths::sensitive_project_path`, except `.recode/attachments/` and
`.recode/captures/`) are served, up to 20 MiB for images (`png`, `jpg`, `jpeg`, `webp`, `gif`) and
256 MiB for videos (`mp4`, `webm`, `mov`). Stream URLs use 30-minute per-session tickets rather than
putting the dashboard token in a query string, and serve single byte ranges only. Container bytes
are not transcoded, so playback depends on codecs the host WebKit or Chromium view decodes. Recent
artifact scanning inspects bounded depth (4 levels, up to 256 entries) across standard E2E folders
during live sessions only.

### Studio Hub, remote agents, Multiplayer Rooms, and App Builder

The top bar groups advanced creation, review, cloud, and shipping tools under **More**
(and **`⌘K`**) while keeping active status badges (standing checks, bake-offs, remote agents and
shared rooms) visible whenever a feature is active:

- **New app & Built-In Full-Stack Store (`/api/apps/*`, `/recode-app-sdk.js`):** Scaffolds a
  runnable application in `~/RecodeingApps/<slug>` without requiring an existing Git repository,
  opens a live split preview with **Change a part** and closed-loop runtime error capture
  (`/api/telemetry/runtime`), and provides zero-setup per-app JSON collections, key-value state and
  live Server-Sent Events sync, stored in Recodeing's data folder (`app-dbs/<name>.json`, `0600`).
- **Draw on a screenshot & Take the look of a page (`/api/intake/*`):** Captures an interactive macOS
  screen region (`screencapture -i`) or fetches a public `http`/`https` page's structural design
  tokens (colors, fonts, headings, landmarks) into an HTML5 annotation canvas before attaching the
  annotated image and brief to the composer.
- **⚡ 2x Parallel Bake-Off (`/api/bakeoff/*`):** Runs two isolated Git worktrees side by side with
  live preview frames, and brings [what the chosen variant changed](#keep-a-variant-of-a-bake-off) into
  the project.
- **☁️ Remote agents, Git-Bundle Teleportation, and Triggers (`/api/orbs/*`):** Launches an agent in
  an isolated Debian/Ubuntu environment (a remote SSH Docker host or a Fly.io Machine), or in a
  Git worktree on this computer,
  exports and imports dirty working trees without mutating `HEAD` or the user's index via a
  temporary `GIT_INDEX_FILE` Git bundle, and starts an agent for each GitHub, Linear, or generic
  webhook sent to a trigger's URL. The URL carries a secret token, and the token is all that is
  compared: the request's signature is not checked. Only [Bots](BOTS.md) check a webhook's
  signature.
- **👥 Live Multiplayer Rooms (`/shared/{token}`, `/api/multiplayer/*`):** Shares a live read-only
  or comment-enabled room with instant presence, SSE timeline updates, file-line review notes, and
  1-click handoff or revocation.
- **Connect a phone (`/api/phone-pair/*`):** Generates a local ISO 18004 SVG QR code
  for a single-use 5-minute pairing ticket over Tailscale MagicDNS or the same Wi-Fi LAN without
  exposing the dashboard's loopback bearer token. Scanning opens **Pocket Remote** (`/mobile`) with
  an `HttpOnly` device session cookie (`recode_phone_session`) for live workspace status, physical
  phone `/app-preview/` testing, the standing checks, and tasks for the chat on the computer or
  background remote agents, with 1-click per-device revocation or full bridge shutdown.
- **📚 External-Repo Librarian (`/api/librarian/*`) & Step by step (`/api/tour`):**
  Clones upstream public repositories with `--filter=blob:none --no-checkout` into an isolated cache
  for read-only `file:line` citation answers, and groups commit ranges into a 5-chapter architectural
  reading tour with editor deep links (`/api/workspace/open`, `/api/workspace/events`).
- **🧾 Proof-Carrying Work Receipts, Standing checks, 🧠 Verified Lessons, and Publish:**
  Turns verified runs into canonical `WorkReceipt` cards (`receipt.js`) with standing
  checks (`.recode/pins.json`), persists verified project lessons (`.recode/lessons.json`)
  across context auto-compaction, streams redacted live command output (`/api/tools/live`), and runs
  secret/verification preflight checks before publishing a static bundle or opening a pull request.

**Limits:** `/recode-app-sdk.js` takes 32 KB per document or value, 500 documents in a collection, 32
collections and 200 keys, and keeps each app's data in one JSON file on local disk, not a multi-node
SQL cluster. The file is outside the project, so Git, `/undo` and `/rewind` do not touch it. Its name is
the project folder's; a second project with the same folder name gets a file and a published address of
its own. Taking the look of a page blocks
loopback, link-local, RFC1918 private, and `.local`/`.internal` hosts (SSRF guard) and extracts CSS
and HTML tokens rather than executing third-party JavaScript. Interactive screen capture requires
macOS Screen Recording permission. The SSH and Fly.io remote agent drivers and GitHub PR creation
require the corresponding local CLI credentials (`docker`, `ssh`, `flyctl`, or `gh`). Standing
checks run inside the workspace with a 30-second timeout each and run as your local user.

Field keeps a project's notes (`memory.md`), saved routines (`routines.json`) and, with **Keep
session** on, its Chrome profile in `.recode/field/`. Field used to be called Aside and kept them
in `.recode/aside/`; the first time Field opens that folder after the rename, it moves
`.recode/aside/` to `.recode/field/`. A split layout and styles of your own saved under the old
name are read under the new one. The tools the page offers WebMCP agents are now
`recode.field_navigate`, `recode.field_action` and `recode.field_extract`; `/browser` and
`/field` open Field, and `/split field` puts it beside the chat.

**Limits:** Switching to Full access and approving a browser tool call are requests sent by the
page itself, so they are choices recorded by the server, not checks it can verify. The browser
address filter allows `localhost` and private-network addresses on purpose, and it does not check
where a hostname resolves or where a site redirects. Field moves `.recode/aside/` only while
`.recode/field/` is absent and `.recode` is a real directory. If the move fails, Field reports the
error and leaves the old folder alone. The old `recode.aside_*` tool names and `/aside` are gone.

`!command` runs outside the command booth with your permissions. Approved shell automations require
the offline booth. See the [project board](PROJECT_BOARD.md) for worker permissions. The confirmation
prompt can help catch mistakes. Anyone with the private dashboard link can send the same command.
Approval covers the command text and project path. The programs and files a command uses can still change.

There is one live agent; the dashboard does not display local swarms or durable goals.
Conversations are saved and can be opened again from **History**. There are no nested-agent views, and a
turn that was cut off is not taken up again by itself.
The page holds up to 400 displayed timeline entries, shortens long tool output for display, and
keeps permission details in full within the CLI's 16 KiB review limit. The bridge accepts input
lines up to 16 KiB and at most 256 KiB per session, retaining room for a stop request; output lines
are limited to 1 MiB and 10,000 events. When input is rejected, stop or close the session and
inspect the project. The cost is what the tokens cost at list price, which is not your provider's bill.
Unknown context, usage, and cost are shown as unknown.

The VS Code integration has automated launcher tests, but has not been tested in an installed
VS Code host. Neovim launchers were exercised in a headless Neovim instance. Neither integration
provides in-editor diffs, diagnostics, or a hosted extension marketplace package. The dashboard's
local browser tests use scripted mock responses; no live provider was tested. Astryx's composable,
accessible, token-based design principles informed the UI; its React components are not bundled.

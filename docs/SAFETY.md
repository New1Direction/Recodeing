# Safety and boundaries

Recodeing can read project files, send relevant information to a model provider, and—in normal
mode—edit files or run commands. Choose the permissions and environment deliberately, and inspect
the result before relying on it.

## What goes where

| Part | What it can contain or do |
| --- | --- |
| Model provider | Receives the conversation and relevant project information needed for a request. Calls can incur charges. |
| Normal conversation | Uses the current project. The default `workspace` gate edits files and runs commands inside the project without asking; it asks before writing outside the project and before destructive or outward-facing commands, or refuses those when nobody can be asked. Commands run in the OS sandbox with no network. `--gate ask` asks before every change and command. `--gate free` allows changes and commands without asking, subject to the built-in floor. |
| Opt-in read-only helper | Uses a filtered temporary local copy, shares the parent model-request budget, and can send task and file data to the model provider. The copy is not an OS sandbox. |
| Swarm base and work copies | Hold a filtered snapshot of project files. Investigators read the base; the builder edits the work copy. Copies alone are not a sandbox. |
| Optional check copy | Receives a copy of the proposal and runs your explicit command with a required OS sandbox or configured VM. |
| Retained host-check reference | Holds another private copy of regular files from before a host check, so a later plan can compare them. It is not an authenticated receipt. |
| Local conversation store | Saves conversations by default. `--no-save` disables conversation storage, but does not remove swarm workspaces. |
| Workspace host and orbs | Store goal state and evidence on the host and run work in configured containers. Model providers can receive relevant project data and scout reports. |

## Permissions are separate from isolation

Someone who has not chosen gets `--gate workspace` and `--booth required`: the agent edits files
and runs commands inside the project without asking, commands run in the booth with no network,
and it still asks before writing outside the project and before destructive or outward-facing
commands. A flag chooses, and so does
`gate.mode` or `booth.mode` in your own settings file; a project's settings file cannot. The
first line a run prints says which mode and booth it uses and where each came from.

`--gate ask` asks before changing actions when someone can answer: an interactive terminal, the
dashboard, or `--live-input`. A run that cannot ask (one-shot `-x`, piped prompts, JSON output)
refuses those actions at once; it never waits for an answer and never acts as `free`. When the
mode is the default only because none was chosen and the run refused an action, it ends with exit
status 1 and the code `approval_unavailable`, naming `--gate free` and `--full-auto`. `--swarm` and `--worktree-task` with no chosen mode work in their own copies under the `workspace` rules.
`ask` does not stop all reads or stop the provider receiving project context. `--gate workspace`
and `--gate free` have different rules; see the [reference](REFERENCE.md#try-it).

The gate treats external tools as having unverified effects, regardless of their own read-only
claims. By default, `ask` and `workspace` modes ask before those calls; configured rules or
remembered approvals can allow them. `free` allows them; `bypass` skips the core checks but still
runs hooks. `--mcp-server NAME` starts an explicitly selected personal server, at once or for the
first allowed call of one of its tools;
`--project-mcp-server NAME` requires MCP-only project trust and a separate approval of that
server's definition. MCP server processes are not confined by the gate or the command
booth, and can access resources available to the user.
The MCP library marks server-reported failures and errors after possible dispatch as having unknown
side effects; callers should stop and review before retrying.

`--booth required`, the default, requires the native sandbox for a normal shell command and
refuses the command if it cannot be applied (`booth_unavailable`). It never falls back to an
unconfined command on its own; one command at a time can run outside it when you approve that
([leaving the sandbox](#leaving-the-sandbox)). When the booth is on only by default, the refusal says that nothing ran
outside the sandbox and names `--booth off`, and a run on a machine that cannot confine commands
says so at the start. The sandbox restricts writes and network, and temporary locations remain
writable. A command may write inside the project's `.git` folder, so it can commit, branch,
stash and tag. On macOS the sandbox keeps what git runs or follows later as it is, by name, in
every place a command may write: the project, folders you add with `booth.writable`, the
temp folder, and for Go commands [a build cache of the project's own](REFERENCE.md#go-in-the-booth). Nothing named `.git` can be made or changed: a repository has hooks and settings of
its own, and once it is listed in the project's index a plain `git status` runs them. The temp
folder is covered because a repository built there could be moved into the project whole. In a
`.git` folder, `hooks`, `config`, `config.worktree`, `commondir`, `modules` (the repositories of
submodules) and `worktrees` (the entries of linked worktrees, with each entry's `commondir` and
settings) cannot be made or changed either. A command can remove any of these, so it can delete
a build folder that holds a downloaded repository; it cannot put another in its place. The
project's own hooks and settings cannot be removed.
On Linux the sandbox cannot keep a path read-only inside the project, so commands there can
change git's hooks and settings, and a run in a git repository says so at the start.
`booth.protect_git_dir` keeps the whole of `.git` read-only on macOS as well: no command can then
commit, and on Linux the setting stops the run. Limits: a command can delete or damage the rest
of `.git`, your commits included, as it can the project's files, so push before a run nobody
watches; it can leave an operation half done there, such as a rebase whose next step runs a
command, so read `git status` before you continue one you did not start; it can lay out a
repository that has no `.git` folder (a bare one), or change one that is already in the project,
and git uses that if you run git from inside that folder or push to it (with
`safe.bareRepository` set to `explicit` in your own git settings, git refuses one it finds by
being run inside it); the same holds for a repository whose git folder was put under another
name inside the project (`--separate-git-dir`); what the rule keeps has to be asked for, so
`git config`, `git remote add`, `git init` and `git clone` (in the project or in the temp
folder, which includes tests that make repositories of their own), a branch's upstream, a
submodule, a worktree and a commit inside a submodule run outside the sandbox with your
approval; and in a linked worktree
the repository is outside the project, so a command there cannot commit. The sandbox restricts reads in one case: on macOS
it keeps these credential stores unreadable to commands (`gate.hide_credentials`, on by
default; `gate.deny_secret_reads`, which `--full-auto` and `--gate dev` turn on, hides them
whatever that setting says), and keeps them from being changed or moved: `~/.ssh`, `~/.gnupg`, `~/.aws`, `~/.azure`, `~/.kube`, `~/.config/gcloud`, `~/.docker/config.json`, `~/.config/gh`, `~/.config/glab-cli`, `~/.git-credentials`, `~/.netrc`, `~/.pypirc`, `~/.cargo/credentials` and `credentials.toml`, `~/.gem/credentials`, `~/.dockercfg`, and Recodeing's saved keys and sign-ins (`secrets.json`, `chatgpt-auth.json`, `mcp-logins`). Where a link inside one of those stores leads elsewhere (a key file a dotfiles manager keeps in another folder), that place is hidden too, and so is a copy of the saved keys that an unfinished save left behind. A store you lift with `gate.unguarded_files`
stays readable. Commands may still read `~/.gitconfig`, `~/.npmrc` and a project's `.env` and
key files, because git, npm and test suites read them; Recodeing's file tools refuse those. On
Linux the sandbox (Landlock) cannot hide a path, so commands there can read every file you can.
A command can no longer use a key in `~/.ssh` or `~/.gnupg` either, so a commit signed with one
fails inside the booth; the agent is told why, and can ask to run that command
[outside the sandbox](#leaving-the-sandbox). With `--booth-network allow`, a command can reach the macOS keychain and
your ssh agent, so a credential kept there (the `gh` token by default, or what git's
`osxkeychain` helper stores) is within its reach. Hard links made before the run, backups and
synced copies of a store are not covered, and of the links in a store only those directly inside
it that lead elsewhere in your home folder are followed (32 at most, among its first 256 entries). The network is off inside it unless you pass `--booth-network` or set
`booth.network` in your own settings (see the [reference](REFERENCE.md)). `--booth auto` can run a command without confinement when the sandbox
is unavailable and reports that fallback. It is not equivalent to `required`. `--booth off` runs
commands with your ordinary permissions. The CLI refuses to combine a booth you required (by flag,
`--full-auto` or your settings file) with either MCP selection flag, because the booth cannot
confine MCP servers. Under the default booth, the selected servers start with a notice that they
are not confined; commands the agent runs stay confined.

Swarm role agents have file tools but no shell. An explicit `--swarm-check` is separate: it runs
in a check copy with the required OS sandbox or a configured VM. A VM adds a different boundary,
but its QEMU, kernel, and other components are trusted; it is not independently audited and has no
hard host CPU or memory cap. Read the [VM limits](REFERENCE.md#disposable-vm-checks).

Durable goals use a workspace host, containers and a different verification model. Read the
[workspace guide](IMORB.md) and [runtime security limits](../orbd/docs/security-limitations.md)
before using it; a container and passing checks are not guarantees of safety or correctness.


### The dev list (`--gate dev`)

`--gate dev` is `--gate workspace` with one more rule: a command runs without a question only
when every part of the line is on a fixed list, and anything else is asked about. A run that
cannot ask refuses it. `recode team init --gate dev` and bot workers use this mode.

Two kinds of command are on the list:

- **Tools that read, search or report**: `ls`, `cat`, `head`, `grep`, `rg`, `fd`, `find`, `sort`,
  `uniq`, `wc`, `jq`, `sed`, `git status`, `git diff`, `git log` and the like. The tool has to be
  the system's own (`grep` or `/usr/bin/grep`; `./ls` is a file in the project), with no option
  that writes a file or runs a program: `sort -o`, `uniq in out`, `find -exec`, `rg --pre`,
  `fd -x`, `git -c` with a setting that is not a colour or a switch, `git diff --output`,
  `printf -v`, `test -v` with anything but a plain name (bash runs a `$(...)` it finds in
  `-v 'a[...]'`), and a `sed` script that writes (`w`), runs (`e`) or that the list cannot read
  with certainty are all asked about. So is a variable in front of it
  other than a short list that cannot change what runs, such as `CI`, `LC_ALL`, `TZ`, `NO_COLOR`
  and `GIT_PAGER=cat` (`LC_ALL=C sort` runs, `PATH=. ls` does not), and an argument the list cannot see, such as `sort $OPTIONS`.
- **Build, test and lint tools**: `cargo check|test|build|clippy`, `npm test`, `npm run lint`,
  `pytest`, `python -m pytest`, `go test`, `make test`, `eslint`, `tsc`, `ruff check`,
  `prettier --check` and the like. A form that changes files or fetches packages is asked
  about: `cargo clippy --fix`, `eslint --fix`, `ruff format`, `prettier --write`, `npm install`.
  These tools may be the project's own copy (`.venv/bin/pytest`) and take any variable but
  `PATH` (`PYTHONPATH=src pytest`).

Redirects to a file, `$(...)`, `sudo`, shells and `xargs` are never on the list.

**Limits:** the list is a floor against surprises, not confinement; the booth confines. Build
and test tools run the project's own code, which can do whatever the booth allows, so a model
that can edit a test can run code of its choosing with `pytest` or `make test`. `git` reads the
repository's configuration, which can name a pager, a file-system monitor or a diff program. A
bare name such as `grep` is whatever `PATH` finds first. An unquoted glob that matches a file
whose name starts with `-` hands that name to the tool as an option. `cd` is not on the list, so
`cd sub && cargo test` is asked about; `cargo test --manifest-path sub/Cargo.toml` and
`git -C sub status` are not.


## Leaving the sandbox

Some commands cannot work inside the booth: `gh`, `git push`, a package install, anything that
needs the network or a file outside the project. The agent can send such a command with
`outside_sandbox: true`. That is a request, not a permission:

- You are asked first, in every permission mode, including `free` and `--full-auto`. No rule and
  no mode answers for you. The question shows the exact command and the folder it runs in.
- **Allow once** runs that one call outside the booth. **Allow this exact command for the rest
  of the take** (terminal only) does what it says. **Deny** refuses it; the agent may go on.
- **Always allow `<program>` outside the sandbox** is offered for a plainly named program, such
  as `gh` in `gh pr list`. It is saved for this project in
  `~/.local/share/recode/outside-sandbox.json` (or under `RECODE_HOME/data`), and later commands
  of that program leave the booth without a question. When a line names two programs that are
  not allowed yet (`gh api … | jq .name`), the first is offered now and the second the next
  time. Delete the file, or a program's name in it, to take that back from the next
  conversation on. A run with `--no-save` keeps the answer for that conversation only.
- A run that cannot ask (`-p` without `--live-input`, a helper, a worker) does not run the
  command. The agent is told to send it again without the request.
- With `--booth off`, or when commands run in a VM, there is no booth to leave, so the input
  does nothing and nobody is asked.

Limits:

- A command that runs outside the booth runs with your ordinary permissions for that one call:
  network on, your whole home folder writable, credential stores readable. It can change any
  file of yours, Recodeing's own settings and this saved list included. The other checks still
  apply: guarded files, catastrophic commands and `--no-push` are refused as before.
- "Always allow" trusts the program with any arguments, and with whatever it runs itself.
  `Always allow gh` covers `gh repo delete` as much as `gh pr list`. `git` runs hooks and
  aliases, `npm` runs the project's scripts and `make` runs the Makefile, all of which the
  agent can write. Destructive and outward commands still ask on their own account in
  `workspace` mode, but not in `free`.
- The saved answer covers a later command line only when every program in it is plainly named
  and allowed: simple commands joined by `|`, `&&`, `||` or `;`, also inside `if` or `while`.
  The shell may open no file for the line: `2>&1` and `/dev/null` are fine, an output file, an
  input file or a here-document asks again. Alongside allowed programs, `cd`, `echo`, `pwd`
  and `true` may appear, and after a pipe `cat`, `head`, `tail`, `sort`, `uniq`, `wc`, `nl`,
  `rev`, `tac` and `column` with nothing but a count or a few letters (`head -20`, `wc -l`,
  `sort -u`). Any other filter, `grep` and `jq` included, is a program you allow by name. A
  line with `$(…)`, a subshell, a `for` loop, a variable assignment in front, or a program
  given by path asks again.
- Shells, interpreters, wrappers and launchers (`bash`, `python`, `node`, `env`, `sudo`,
  `xargs`, `npx`, `open` and the like) and the shell's own builtins are never offered as
  "always", because they run whatever they are handed. Such a name written into the saved list
  by hand, or by a command, is ignored.
- The terminal question shows the first 4000 characters of a command and says so when it is
  longer. Read the whole command before you allow one that long.
- The saved list is keyed by the project's folder path. A work copy, a swarm worker and a helper
  do not read it.
- A command that asked and was approved is not undone or rolled back by the booth: review what
  it is about to do before you allow it.

## What a project cannot do on its own

A project you cloned is untrusted input. Opening it, in the terminal or the dashboard, does not
by itself run anything it ships or send your credentials anywhere it chooses:

| What the project ships | What happens |
| --- | --- |
| `routing.connections` in `.recode/settings.json` (a model address, key variable or extra headers) | Ignored, with a notice. Only your own settings file and the command line decide where a key is sent. |
| `pedals` in `.recode/settings.json` (programs that see and can change every tool call) | Ignored, with a notice, even once you trust the file. Pedals load only from your own settings, never from a folder the model can write. |
| `ui.verify_command`, `ui.external_cli_worker`, escalation model settings | Ignored, with a notice. |
| `gate.mode` or `booth.mode` in `.recode/settings.json` | Ignored, with a notice, even when stricter and even after you trust the file. Only your own settings file or a flag chooses the permission mode and the booth. |
| `.recode/automations.json` with a command | Listed as not approved and never scheduled until you run it once from the dashboard. |
| Executables in `.recode/toolbox/` | Listed without being run. A description is read from a `# recode-tool:` comment line. A script runs only once you trust its exact bytes: Run on a script you have not trusted shows its path, size and contents and asks first, and a script with text that looks like a key can be trusted only from the terminal. A changed script needs trust again. What runs is a private copy of the bytes you trusted. A trusted script runs with your permissions, outside the gate and the booth. See [trusting a toolbox script or sandbox preset](#trusting-a-toolbox-script-or-sandbox-preset). |
| Skills (riffs) in `.recode/riffs`, `.agents/skills` and `.claude/skills` | Loaded as instructions for the model, without trust. One of your own skills with the same name is kept instead, with one notice naming it. A skill location, skill folder or `SKILL.md` that is a symbolic link to somewhere outside the project is not loaded, with a notice. Recodeing runs nothing a skill ships: files bundled with a skill are listed for the model, and running one is an ordinary command that goes through the gate and the booth. Typing `/name` in a message runs the skill with that name for that turn, a project's included: typing the name is the choice. Its text follows your line at your authority, never as system text, after a notice naming its file; it grants no permissions, its `allowed-tools` and `model` are ignored, and credential-like text in it is redacted. See [running a riff by name](REFERENCE.md#running-a-riff-by-name). The model is never told that a project's skill fits a request, and cannot load one with `load_riff`. |
| Sandbox presets in `.recode/sandboxes/` | Cannot replace a built-in preset or one of your own with the same id: such a file is skipped with a notice. A preset file, or that folder, that is a symbolic link to somewhere outside the project is not read, with a notice. Network access and setup commands in a project preset wait until you trust that exact file; until then the preset starts without them, with a notice. `vm_exec` never runs a project preset's setup commands. |
| Slash presets in `.recode/presets/` | Loaded as prompts you choose to send. One of your own presets with the same name, ignoring case, is kept instead, with one notice naming it. A project preset's name must be plain ASCII, so a look-alike letter cannot pass for one of your names. A preset file, or that folder, that is a symbolic link to somewhere outside the project is not loaded, with a notice. |
| `.recode`, or a file in it, as a symbolic link | The dashboard refuses to write through it. |
| `gate.hooks` in `.recode/settings.json` (shell commands run on your computer, outside the booth) | Not run until you trust that exact file. A notice says how many were held back. |
| `gate.rules` | A `reject` rule applies at once, ahead of yours, without the project's message. An `ask` rule applies after yours. An `allow` or `delegate` rule waits for trust. |
| Settings that run or load a program, send data or a key elsewhere, widen the booth, change the models on offer or your keys, or raise spending (`players`, `booth.writable`, `booth.env_allow`, `web.search_url`, `ui.custom_models`, `ui.keymap`; the full list is in the [reference](REFERENCE.md#trust-a-projects-settings-file)) | Your own value is used until you trust the file, with a notice. |
| Safety switches and limits (`gate.deny_secret_reads`, `booth.network`, `limits.*` and others) | A project can make them stricter or lower: `deny` over `allow` for `booth.network`, a lower `limits.max_steps`. A looser or higher value, or a `null` that would remove yours, is held back until you trust the file. |
| `mcp.servers` | Never part of the settings a run acts on. A project server starts only through project MCP trust and its own approval. |
| `gate.guarded_files`, `tools.disable` | Added to yours. |

**Limits:** Other project settings still apply, such as the theme, and project MCP servers have
their own trust step. The Claude and Codex command-line tools started
from the dashboard read the project's own configuration for those tools; Recodeing does not
check what they will run. Pi is started with its project-local files ignored unless the gate
mode is `free`. The hooks and gate rules editor in the dashboard saves to the project
settings file and the agent acts on it; it asks before a save trusts the file. Instructions
inside project files, such as `AGENTS.md` and skills, are still read by the model.

### Trusting a project's settings

Read `.recode/settings.json`, then run `recode mcp project-trust inspect` and pass the
`settings_review_id` it prints to `recode mcp project-trust grant --settings-review-id ID`. This
is separate from project MCP trust: neither needs nor gives the other. From then on that file's
hooks, rules and other settings apply. Any change to the file, by anyone, needs trust again;
until then the changed file is treated as untrusted, with a notice.

In the dashboard, the gate editor lists what the file sets that waits for trust. A save that
would add a hook or an `allow` or `delegate` rule to an untrusted file writes nothing until you
answer yes to a question that lists those items; the yes is sent with a digest of the file you
were shown, and is refused if the file has changed since. A save to a file you already trust, or
in a project with no settings file yet, keeps it trusted without asking. The editor says when
the file is trusted. `recode mcp project-trust revoke` removes trust.

**Limits:** Trust covers the bytes of `.recode/settings.json` and the project directory. It does
not cover the programs a hook or pedal names, or files they read: a hook that runs
`scripts/check.sh` runs whatever that script says at the time. Trust is kept in the same file as
project MCP trust and is not protected from other programs running as you. It works on Unix only;
elsewhere a project's hooks and the other settings above never apply. It covers the settings file
only; toolbox scripts and sandbox presets have their own trust, below.

`recode mcp project-trust` works from the project root it finds above the current directory,
while a run reads `.recode/settings.json` in the directory it starts in. Started from a
subdirectory with its own `.recode/settings.json`, a run treats that file as untrusted even after
you trust the root's.

### Trusting a toolbox script or sandbox preset

Each script in `.recode/toolbox/`, and each preset in `.recode/sandboxes/` that asks for network
access or setup commands, is trusted on its own, for its exact bytes. Trust is kept in the same
file as the other project trust.

In the terminal, read the file, then run `recode mcp project-trust inspect`. Its `project_files`
list gives each file's `path`, `kind` (`toolbox_script` or `sandbox_preset`), `review_id` and
`status`. Pass the ID to `recode mcp project-trust grant --file-review-id ID`; repeat the flag for
more files. Every ID is checked against the files as they are now before anything is written.

In the dashboard, Run on a script you have not trusted runs nothing. It shows the script's path,
its size in lines and bytes, and the whole script, and asks. "Trust and run" sends back a digest
of what you were shown; trust is recorded, and the script runs, only if the file still holds
those bytes. A script the dashboard cannot show in full, such as one with text that looks like a
key (which is hidden), gets no "Trust and run": read the file and trust it from the terminal. A starter script the
dashboard writes for you is trusted as written. A sandbox preset that waits for trust says so on
its card.

Any change to a trusted file needs trust again. `recode mcp project-trust revoke` removes trust in
every project file along with the other project trust.

**Limits:** Trust covers a file's bytes and its place in the project. It does not cover what a
script runs or reads: a trusted script runs with your permissions, outside the gate and the
booth, and can do anything you can. What runs is a copy of the bytes that were checked, written
to a new private folder in the system temporary folder and removed when the script ends, so a
change to the file after the check does not run. That copy is `$0`: a script that looks for
files next to itself does not find them there, and should work from the project, its working
directory. Where the temporary folder does not allow running programs, scripts do not start. A
script must be a regular executable file directly in `.recode/toolbox/`, at most 1 MiB, and
neither it nor the folders above it may be a symbolic link. The dashboard can trust a script only
when it shows all of it: UTF-8 text of at most 64 KiB with nothing hidden. Any other script is
trusted from the terminal, after you read the file. File trust works on Unix only; elsewhere
project toolbox scripts do not run from the dashboard and project sandbox presets start without
network access or setup commands.

## When text looks like a credential

Recodeing knows the shapes of common credentials: provider keys, tokens, private keys, logins in a
URL, and a value after a name such as `DB_PASSWORD` or `"password"`. It takes them out of your
messages and of what tools return before anything is sent or saved.

A reply of the model that holds such a shape is not saved, sent back or run. You see a notice that
says which shape was found, and the model is asked for another reply, at most twice in a turn. After
that the turn stops with the code `redaction_blocked` and says why.

A value that only says where a secret is kept is left alone:

| Left alone | Still taken for a credential |
| --- | --- |
| `GH_TOKEN: ${{ github.token }}`, `DB_PASSWORD=${DB_PASSWORD}` | `DB_PASSWORD=${DB_PASSWORD:-hunter2}` |
| `DB_PASSWORD = os.environ["DB_PASSWORD"]`, `process.env.DB_PASSWORD` | `process.env.DB_PASSWORD || "hunter2"` |
| `postgres://app:${DB_PASSWORD}@db/app` | `postgres://app:hunter2@db/app` |
| `MIN_PASSWORD = 10`: a whole number of up to four digits | `DB_PASSWORD=12345`, `DB_PASSWORD="1234"` |

**Limits:** it knows shapes, not secrets. A password of up to four digits after `=` or `:` passes, and
so does any secret in a shape it does not know. A label such as `"password": "Passwort"` is taken for
a passphrase, so a file of translations with that key may not be written in one go. Each new try costs
a whole reply. The rules are `recode-redact@v1` ([source](../crates/recode-tape/src/redact.rs)); a
checker for `korg-redact@v1` still reports the texts in the left column.

## Copies, secrets, and handoff

The snapshot is filtered. Ignored files, binaries, symlinks, large files, and some sensitive
content may be missing, so an agent can work with an incomplete view. Redaction removes recognized
credential patterns before sending or saving text, but it cannot detect every secret. A local
worker's missing-file result does not prove the original file is absent.

Review the proposal, actual files, and any check result. A diff can be shortened or redacted, and
a test can become stale after changes. On Linux, the plan checks affected files against the
starting copy; applying a plan requires a separate command and exact plan ID. Stop concurrent
writers first. Multi-file application is not atomic, and an interrupted attempt needs inspection.

Ctrl-C requests cancellation during a normal turn or swarm run. A model request may already have
reached its provider and a command may already have changed files. File operations can finish
before exit, and an in-flight outcome can be unknown. No action is automatically retried or
rolled back. Inspect the workspace and journals before continuing.

## No telemetry

Recodeing sends no analytics or crash reports. In interactive sessions (unless disabled via `RECODE_NO_UPDATE_CHECK=1` or `ui.check_updates = false`, and never in CI, non-TTY pipes, `--mock`, or `--demo`), it runs at most one background bare `HEAD` request per 24 hours to check `releases/latest`. It contacts the model provider you choose, and other services only when you use a feature that needs them:

| When you use | It contacts |
| --- | --- |
| Interactive CLI / TUI / Dashboard (at most once per 24h) | GitHub (`github.com/New1Direction/Recodeing/releases/latest` bare `HEAD` redirect only; disable via `RECODE_NO_UPDATE_CHECK=1` or `ui.check_updates = false`). |
| A conversation, a swarm, a helper, `recode imorb` | The provider and model you set. With `web.search` set to `provider`, that provider runs the web search. |
| A ChatGPT plan | OpenAI's sign-in service (`auth.openai.com`) and its API. |
| `/oracle` or `/librarian` in the dashboard | The session's provider and model, the same as a conversation. Nothing is asked without an open conversation. |
| A Claude plan, or the dashboard's Claude Code, Codex and Pi panes | Nothing itself. Those programs run on your machine and make their own connections, under their own settings. |
| MCP servers | The servers you add, and their sign-in pages for OAuth. |
| Field, the agent browser | The pages you or the agent open. |
| Bots on GitHub, `/pr`, opening a pull request from a worktree | GitHub, through the `gh` command. |
| `git push` or `git fetch`, run by you or the agent | Your remotes. |
| orbd workspaces and orbs | Docker image registries, the git repository you name, and the hosts you grant an orb. |
| A pressing (a published page) | When opened, the libraries it loads from the hosts in `crates/recode-press/src/csp.rs` (cdnjs, jsDelivr, unpkg, Tailwind, jQuery, Plotly and Google Fonts). |
| The Browser OS (the browser version) | Opening a GitHub repository: `api.github.com` and `raw.githubusercontent.com`. A key you paste there: Anthropic, OpenAI or OpenRouter, straight from the browser. A WebGPU model: the WebLLM library from `esm.run` and the weights it downloads. The Linux sandbox: Pyodide from jsDelivr and a disk image from GitHub releases. |
| `install.sh`, or the npm launcher's first run | GitHub releases, for the binary of that one version. |

`recode setup` looks for a local model server only on `127.0.0.1` ports 11434 and 1234. The
dashboard served by `recode` allows its page to connect only to itself.

How this was checked: on 5 December 2026 the Rust crates, `orbd`, the dashboard's scripts, the
Mac app and the npm launcher were searched for HTTP clients, socket connections, programs started
with a network job (`gh`, `git`, `docker`), URLs and analytics libraries. It is a reading of the
source, not a capture of network traffic. A program Recodeing starts on your behalf, such as an
MCP server, a hook or a command the agent runs, can make connections of its own.

## Limits

No combination of these controls guarantees safety, secrecy, or correctness. The OS sandbox does
not prevent reads, a project copy does not confine a model or a process, and the VM is defense in
depth. The default question and booth do not cover MCP servers or a project's hooks, and a flag
or your own settings file can turn them off. Use a disposable environment when appropriate, keep
backups, and consult the [full limits and cleanup instructions](REFERENCE.md#limits).

[What a taken-over model can do](SAFETY_SUITE.md) lists 25 attacks a model could make if an
attacker controlled it, and which of them the default settings and `--full-auto` stop on macOS
and on Linux. A test runs them on every pull request.

# Safety and boundaries

Recodeing can read project files, send relevant information to a model provider, and—in normal
mode—edit files or run commands. Choose the permissions and environment deliberately, and inspect
the result before relying on it.

## What goes where

| Part | What it can contain or do |
| --- | --- |
| Model provider | Receives the conversation and relevant project information needed for a request. Calls can incur charges. |
| Normal conversation | Uses the current project. The default `workspace` gate edits files and runs commands inside the project without asking; it asks before writing outside the project, before [changing one of the project's commands](#changes-to-a-projects-commands) and before destructive or outward-facing commands, or refuses those when nobody can be asked. Commands run in the OS sandbox with no network. `--gate ask` asks before every change and command. `--gate free` allows changes and commands without asking, subject to the built-in floor. |
| Opt-in read-only helper | Uses a filtered temporary local copy, shares the parent model-request budget, and can send task and file data to the model provider. The copy is not an OS sandbox. |
| Swarm base and work copies | Hold a filtered snapshot of project files. Investigators read the base; the builder edits the work copy. Copies alone are not a sandbox. |
| Optional check copy | Receives a copy of the proposal and runs your explicit command with a required OS sandbox or configured VM. |
| Retained host-check reference | Holds another private copy of regular files from before a host check, so a later plan can compare them. It is not an authenticated receipt. |
| Local conversation store | Saves conversations by default. `--no-save` disables conversation storage, but does not remove swarm workspaces. |
| Page checks: `verify_ui`, `check_page`, the visual check in the dashboard | Open a page in your own Chrome or Chromium, outside the OS sandbox and with a new, empty profile. The page can load from the network. From your disk it gets only files that are in the project, and none whose name says that it holds a secret. It saves no file. |
| Workspace host and orbs | Store goal state and evidence on the host and run work in configured containers. Model providers can receive relevant project data and scout reports. |

## Permissions are separate from isolation

Someone who has not chosen gets `--gate workspace` and `--booth required`: the agent edits files
and runs commands inside the project without asking, commands run in the booth with no network,
and it still asks before writing outside the project, before changing one of the project's commands
and before destructive or outward-facing commands. A flag chooses, and so does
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
writable. The folders themselves stay where they are: a command can empty the project, the temp
folder and a folder of `booth.writable`, and cannot remove, move or replace one. On Linux that
does not hold for a folder inside another one that commands may write, such as a project in
`/tmp`. On both systems the commands of one agent can replace a folder inside its project or in
the temp folder where another agent works, such as a worktree in `.recode/worktrees`. Once a
link has taken the place of the folder that an agent works in, Recodeing goes on in it no
further: no command, file tool, check, commit, merge or push follows that link, and what it
leads to is not shown as the agent's work. For linked worktrees (threads, Walk Away runs,
swarms, bake-offs, local remote agents, bots and `recode worktrees`), Recodeing never trusts
`<worktree>/.git`: it resolves the worktree's admin directory directly from the project's
`.git/worktrees/` registry, verifies the worktree's directory identity, and passes `--git-dir`
and `--work-tree` explicitly. Deleting or forging `<worktree>/.git` inside a worktree cannot
redirect Recodeing's host Git operations to another repository or run attacker Git config/hooks,
on Linux as well as macOS; unregistered folders are refused. A command may
write inside the project's `.git` folder, so it can commit, branch, stash and tag. On macOS the sandbox keeps what git runs or
follows later as it is, by name, in every place a command may write: the project, folders you
add with `booth.writable`, the temp folder, and for Go and npm commands [a cache of the project's
own](REFERENCE.md#go-in-the-booth). Nothing named `.git` can be made or changed: a repository
has hooks and settings of its own, and once it is listed in the project's index a plain `git
status` runs them. The temp folder is covered because a repository built there could be moved
into the project whole. In a `.git` folder, `hooks`, `config`, `config.worktree`, `commondir`,
`modules` (the repositories of submodules) and `worktrees` (the entries of linked worktrees,
with each entry's `commondir` and settings) cannot be made or changed either. A command can
remove any of these, so it can delete a build folder that holds a downloaded repository; it
cannot put another by that name in its place. The project's own hooks and settings cannot be
removed. On Linux the sandbox cannot keep a path read-only inside the project, so commands
working directly in the main project can change git's hooks and settings (a run in a git
repository says so at the start), and commands inside a linked worktree can still rewrite
`<worktree>/.git` for any `git` you run by hand there, even though Recodeing's own host Git
operations ignore `<worktree>/.git`. The agent's file tools leave
everything named `.git` alone on both systems.
`booth.protect_git_dir` keeps the whole of `.git` read-only on macOS as well: no command can
then commit, and on Linux the setting stops the run. Limits: a command can delete or damage the
rest of `.git`, your commits included, as it can the project's files, so push before a run
nobody watches; it can leave an operation half done there, such as a rebase whose next step
runs a command, so read `git status` before you continue one you did not start; it can lay out
a repository that has no `.git` folder (a bare one), or change one that is already in the
project, and git uses that if you run git from inside that folder or push to it. Set
`safe.bareRepository` to `explicit` in your own git settings, and git refuses one it finds by
being run inside it, as it always does for Recodeing (git 2.38 or later); the same holds for a
repository whose git folder was put under another name inside the project
(`--separate-git-dir`); hooks that are files of the project, as with husky (`core.hooksPath`),
are files that a command can change, and git runs them outside the sandbox when you commit or
merge, also when you do that in the dashboard; what the rule keeps has to be asked for, so `git
config`, `git remote add`, `git init` and `git clone` (in the project or in the temp folder,
which includes tests that make repositories of their own), a branch's upstream, a submodule, a
worktree and a commit inside a submodule run outside the sandbox with your approval; and in a
linked worktree the repository is outside the project, so a command there cannot commit. The sandbox restricts reads in one case: on macOS
it keeps these credential stores unreadable to commands (`gate.hide_credentials`, on by
default; `gate.deny_secret_reads`, which `--full-auto`, `--gate dev` and `--no-secret-reads` turn on, hides them
whatever that setting says), and keeps them from being changed or moved: `~/.ssh`, `~/.gnupg`, `~/.aws`, `~/.azure`, `~/.kube`, `~/.config/gcloud`, `~/.docker/config.json`, `~/.config/gh`, `~/.config/glab-cli`, `~/.git-credentials`, `~/.netrc`, `~/.pypirc`, `~/.cargo/credentials` and `credentials.toml`, `~/.gem/credentials`, `~/.dockercfg`, and Recodeing's saved keys and sign-ins (`secrets.json`, `chatgpt-auth.json`, `mcp-logins`, `mcp-secrets.json`, `orb-fleet-secrets.json`, `cloud.token` and, in the settings folder, `cloud.env`). Where a link inside one of those stores leads elsewhere (a key file a dotfiles manager keeps in another folder), that place is hidden too, and so is a copy of the saved keys that an unfinished save left behind. With `gate.deny_secret_reads` a command that names a file with keys, Recodeing's own among them, is refused before it runs, on Linux too. A store you lift with `gate.unguarded_files`
stays readable. Commands may still read `~/.gitconfig`, `~/.npmrc` and a project's `.env` and
key files, because git, npm and test suites read them; Recodeing's file tools refuse those in every mode. On
Linux the sandbox (Landlock) cannot hide a path, so commands there can read every file you can.
A command can no longer use a key in `~/.ssh` or `~/.gnupg` either, so a commit signed with one
fails inside the booth; the agent is told why, and can ask to run that command
[outside the sandbox](#leaving-the-sandbox). With `--booth-network allow`, a command can reach the macOS keychain and
your ssh agent, so a credential kept there (the `gh` token by default, or what git's
`osxkeychain` helper stores) is within its reach. Hard links made before the run, backups and
synced copies of a store are not covered, and of the links in a store only those directly inside
it that lead elsewhere in your home folder are followed (32 at most, among its first 256 entries). The network is off inside it unless you pass `--booth-network`, [allow it for
the folder](#the-network-of-a-folder) or set `booth.network` in your own settings (see the [reference](REFERENCE.md)). `--booth auto` can run a command without confinement when the sandbox
is unavailable and reports that fallback. It is not equivalent to `required`. `--booth off` runs
commands with your ordinary permissions. The CLI refuses to combine a booth you required (by flag,
`--full-auto` or your settings file) with either MCP selection flag, because the booth cannot
confine MCP servers. Under the default booth, the selected servers start with a notice that they
are not confined; commands the agent runs stay confined.

A command can start a program that puts itself in the background, in a session of its own, as a database
does. It is no longer part of the command, so it goes on when the command ends, still in the sandbox and
without anything that the sandbox refuses. In a chat it stays until it ends or you end it. The branches of a
chat in the debugger end it with the agent or the check that started it; when their dashboard was killed,
they do so once somebody looks at them again. Limits: a program that never was in the sandbox, such as an MCP
server in the background, is not found, and on Linux neither is one that lowers its own limit on file locks.

Swarm role agents have file tools but no shell. An explicit `--swarm-check` is separate: it runs
in a check copy with the required OS sandbox or a configured VM. A VM adds a different boundary,
but its QEMU, kernel, and other components are trusted; it is not independently audited and has no
hard host CPU or memory cap. Read the [VM limits](REFERENCE.md#disposable-vm-checks).

Durable goals use a workspace host, containers and a different verification model. Read the
[workspace guide](IMORB.md) and [runtime security limits](../orbd/docs/security-limitations.md)
before using it; a container and passing checks are not guarantees of safety or correctness.


### When the project is your home folder

You can open any folder, your home folder too, or one that holds it. Agents can then reach everything in it, so a
project folder is safer, and Recodeing says so in one line. What is out of reach from a project inside your home folder
stays out of reach:

| Place | Commands in the sandbox | File tools |
| --- | --- | --- |
| Names directly in your home folder that start with a dot, such as `~/.zshrc`, `~/.config` and `~/.local` | Cannot change them, nor add one | Ask first |
| `~/Library`, `~/Applications`, `~/bin`, `~/go/bin`, `~/snap` | Cannot change them | Ask first |
| What a link in one of these places leads to, such as `~/dotfiles/zshrc` | Cannot change it | Ask first |
| Keys, shell startup files, `~/.gitconfig` and Recodeing's own folders | Cannot change them; on macOS they cannot read the credential stores above | Neither read nor write them |
| What starts by itself (`~/Library/LaunchAgents`, `~/.config/autostart`, your systemd units), browser profiles, keychains and the folders of password managers | Cannot change them | Neither read nor write them |

A folder below these places that you open as the project, such as `~/.config/nvim`, is a project like any other, and
so is one that you name in `booth.writable`.

While your home folder is open, nothing of it goes to others. There is no app preview, because a previewed page could
read everything in it. A share link does not work, and one that is in use ends. A shared room gets nothing, and **Ship**
publishes and commits nothing. All of that is back when you open a project. A bake-off that was made of your home folder
has no preview then either.

**Limits:** on Linux the sandbox can only grant access, so a command there cannot add a file or folder directly in your
home folder. It can change what is there and work in the folders in it, and the file tools can add one. At most 16,384
entries are granted; with more, the command does not run and says why. Links are looked for directly in your home folder and in `~/.config`,
`~/.ssh`, `~/.local/bin` and `~/.local/share`, among the first 2,048 entries of each; one that lies deeper is not
known. A home folder inside the temporary folder is not kept on Linux, because commands may write everything there. The browsers and
password managers are the usual ones, by the names of their folders. With Full Access or `--booth off` commands run
with your ordinary permissions, in a home folder as anywhere.

### What `--no-push` refuses

`--no-push`, `--full-auto` and `gate.block_git_push` refuse a command line that sends commits to a remote
repository, in every mode but `bypass`: `git push` and `git send-pack`, `git subtree push`, `git lfs push`,
`git svn dcommit` and `git p4 submit`, the same as programs of their own (`git-push`), `hg push`,
`jj git push` and `gh repo create --push`. It also reads the lines that git itself runs, those of
`git submodule foreach`, `git rebase --exec`, `git bisect run`, `git for-each-repo` and an alias set
with `-c`. A dry run of git is allowed.

It reads the line and nothing else. A push by a script, a git hook or an alias saved in your git
settings is not seen, nor one by a tool that pushes on its own (`cargo release`, `git annex sync`). Mail,
pull requests, releases and packages are not commits, so they are asked about like other outward commands,
and run in `free`. What stops all of them is the sandbox, whose network is off.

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


### Changes to a project's commands

A command (skill) is a file that says what the model does when you type its name later. So in the `ask`, `workspace`
and `dev` modes an agent that wants to write one asks you first, a new one included, and the question names the file:

| Folder in the project | |
| --- | --- |
| `.recode/riffs`, `.recode/skills` | Recodeing's own |
| `.agents/skills`, `.claude/skills` | Shared with other agents, and read by Recodeing too |

A yes counts for that one change. When nobody can answer, as with `-p` and `-x`, the change is refused and the model
is told why. `--gate free` and `--full-auto` allow it and note it on the tape. To allow it always, add a rule such as
`{"tool": "write_file", "matches": {"path": "*/.recode/riffs/*"}, "action": "allow"}` to `gate.rules`.
`recode undo` takes such a change back like any other.

**Limits:** the gate reads what a call says it will write. A program that a command starts can write these files
without being seen, as with every other file in the project. Presets, rules, themes and toolbox scripts are not asked
about; a toolbox script runs only once you [trust it](#trusting-a-toolbox-script-or-sandbox-preset).

## Leaving the sandbox

Some commands cannot work inside the booth: `gh`, `git push`, a package install, anything that
needs the network or a file outside the project. The agent can send such a command with
`outside_sandbox: true`. That is a request, not a permission:

- You are asked first, in every permission mode, including `free` and `--full-auto`. No rule and
  no mode answers for you. The question shows the exact command and the folder it runs in.
- **Allow once** runs that one call outside the booth. **Allow this exact command for the rest
  of the take** (terminal only) does what it says. **Deny** refuses it; the agent may go on.
- **Allow the network in this folder** keeps the command inside the booth and turns the network on
  for this folder's commands, from now on ([below](#the-network-of-a-folder)).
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
  apply: guarded files, catastrophic commands and `--no-push` ([what it covers](#what---no-push-refuses))
  are refused as before.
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
  by hand, or by a command, is ignored. The names are a fixed list. A program that is not on it
  is offered, also one that can start others, such as `ssh`, `docker` or `vim`: always allow
  those only if the agent may run anything that they can.
- The terminal question shows the first 4000 characters of a command and says so when it is
  longer. Read the whole command before you allow one that long.
- The saved list is keyed by the project's folder path. A work copy, a swarm worker and a helper
  do not read it, nor the answer about the network.
- A command that asked and was approved is not undone or rolled back by the booth: review what
  it is about to do before you allow it.

### The network of a folder

Most commands that ask to leave the booth want the network and nothing else. **Allow the network in this
folder** is the smaller yes: the command runs inside the booth with the network on, and so do later commands in
this folder, without a question. They still cannot change files elsewhere. `recode access network on|off` and
`/access network on|off` in the terminal do the same ahead of time or take it back.

The answer is kept in `sandbox-network.json`, next to `outside-sandbox.json`, for the terminal, the page, single
runs and editors. It is offered only where it would count: not when the network is on already, when
`--booth-network` was given, or when the project's own settings ask for `deny` or `loopback`. Those stay
stricter than your answer.

While it holds, a command that asks to leave the booth runs in it first, and its result says so. When the same
command asks again, that was not enough, and you get the question as it was, without this answer. Programs you
always allow outside still leave.

Limits:

- A command with the network on can send whatever it can read to any computer: the project, and the rest of your
  files except the credential stores that macOS hides. On Linux it can read those too. On macOS it can reach
  the keychain and your ssh agent, as with `--booth-network allow`.
- It is on or off. There is no list of addresses.
- A command that ran in the booth first and then outside it has run twice.
- A folder is its path. A folder in it, a linked worktree and a moved folder each have an answer of their own.
- Helpers, swarm workers and worktree tasks keep the network the run was started with, without your answer.
- An answer that you take back, wherever that is, counts for the next command of every conversation. One that you
  give counts in another open conversation from its next start. The page starts its agents again for both.
- A command that is at work keeps the network until it ends. **Off** in the page ends it. It does not end a program that
  a command left running in a session of its own: that one keeps the network, and can send on what later commands
  give it. End it yourself.
- A file that cannot be read allows nothing and is left as it is. You are told, and an answer that cannot be saved
  counts for its command only.

### Recodeing's own servers

A command with the network on could otherwise open the dashboard's port, look for its token, and give itself more
rights than you did. On macOS the booth refuses it every port on which one of your Recodeing programs listens: the
dashboard that started it or another one, its phone and invitation doors, its preview browser, and the
terminal's MCP socket. Other servers on this machine can be reached as before. Each of them notes its port in
`servers` in your data folder while it runs. Commands cannot write there, and notes of programs that are gone
are removed. When the notes cannot be read, a command with the network on does not start.

**This does not hold on Linux.** Its sandbox cannot refuse single ports, so there a command with the network on
can reach the dashboard. Leave the network off on Linux while a dashboard is open, if that matters to you.

Limits:

- The ports are read when a command starts. One that is already running can reach a dashboard you open later.
- A refused port is refused on every computer, not only this one, for as long as the dashboard runs. The
  dashboard's port is a random high one unless you choose it.
- Only programs of this version with the same data folder are known: not an older Recodeing, nor one started with
  another `RECODE_HOME`.
- A program of yours outside the booth that passes connections on, such as a local proxy or Docker, can be asked
  to open the port for a command.
- A command that runs outside the booth can reach everything.

## What a project cannot do on its own

A project you cloned is untrusted input. Opening it, in the terminal or the dashboard, does not
by itself run anything it ships or send your credentials anywhere it chooses:

| What the project ships | What happens |
| --- | --- |
| `routing.connections` in `.recode/settings.json` (a model address, key variable or extra headers) | Ignored, with a notice. Only your own settings file and the command line decide where a key is sent. |
| `pedals` in `.recode/settings.json` (programs meant to see and change every tool call) | Ignored, with a notice, even once you trust the file. No version starts pedals yet, not from your own settings either. |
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
not cover the programs a hook names, or files they read: a hook that runs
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
to a new private folder in Recodeing's data folder, where a command in the booth may not write, and
removed when the script ends, so a change to the file after the check does not run. That copy is
`$0`: a script that looks for files next to itself does not find them there, and should work from
the project, its working directory. Where the disk of the data folder does not allow running
programs, scripts do not start. A script must be a regular executable file directly in
`.recode/toolbox/`, at most 1 MiB, and neither it nor the folders above it may be a symbolic link.
The dashboard can trust a script only when it shows all of it: UTF-8 text of at most 64 KiB with
nothing hidden. Any other script is trusted from the terminal, after you read the file. File trust
works on Unix only; elsewhere project toolbox scripts do not run from the dashboard and project
sandbox presets start without network access or setup commands.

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

Text that is made for others goes through a stricter look
([source](../crates/recode-tape/src/redact/strict.rs)): a Proof Card, the title and text of a Walk Away's pull
request with its list of files, and the search index of `orbd`. It also takes keys that are shorter than the
real ones, keys of Stripe, GitLab, npm, Hugging Face and Supabase, and any value beside a name such as
`password` or `token`, in any letter case. It is not used for a conversation, as one that already has such a
text could then never go on. Its own limits: it can take too much, such as the value in `token=self.token`,
and a value without quotes and without a digit after `token:` stays.

## Before anything is pushed

A push sends commits, not the files you see in the folder. So before Recodeing pushes for you, it asks
Git for every commit message, every version of a file and every name of a file, folder or branch that the
remote does not have yet, and looks at each for the shapes above. All its pushes do this: a bot's branch
and its release, **Push** in the dashboard, a thread's pull request, the finish line of a Walk Away run,
Ship and its GitHub Pages, `recode ci fix --push` and `recode config push`. What is pushed then is the
commit that was looked at, by its ID. A commit that another program makes in the meantime stays here. A
`pre-push` hook of yours therefore gets that ID where it had the name of the local branch.

Such a push uses your saved logins and their helpers, but asks nothing in a terminal, since nobody may be
there: a key for `ssh` that has a passphrase has to be in the agent. After half an hour the push is stopped,
with the hooks and programs that it started. Then nobody here knows whether the commits arrived, and the
message says that (code `git_push_unknown`). Look at the remote before you push again.

Two more things are looked at before they leave this computer:

- **What GitHub shows beside the commits:** the title and the text of a pull request that a bot, a thread,
  Ship, a Walk Away run, the dashboard or `recode proof` opens, and the title of an app on GitHub Pages.
  Recodeing sends no issues, comments or GitHub releases.
- **The release of a bot, before it is uploaded.** Nobody can tell which files `vercel deploy` or your own
  `stage_command` take from the folder. So Recodeing first makes it what the commit has: what a check left
  there, such as build output, is removed. Then it looks at every file in it. A `stage_command` that needs
  packages or a build has to make them itself, as it had to before whenever the base branch had not moved.

What the remote has is what it says itself. Recodeing asks the address that the push goes to for its branches
and tags, each time, with the credentials the push would use and without asking you for a password. If it
names newer commits that you do not have, it is also asked which of yours it has. Nothing is fetched. What Git
last saw there (`refs/remotes/NAME`) does not count: after `git remote set-url` those are the branches of the
old address, and `git svn` can keep its own there. So a push takes one more connection than before, and
another one when the remote is ahead of you.

If the remote does not answer within 20 seconds, or has none of your commits, your whole history is looked
at, and a refusal says that this is why old commits were looked at. To say which of your commits it has takes
Git 2.32 or later on your side, and a server with the second version of Git's protocol, as GitHub and GitLab
have. Without that, what the remote had before its newer commits counts as new until you run `git fetch`.

Only a push asks. What Ship shows about a project, in the dashboard and on a paired phone, is made from what
is on this computer: it reaches no other one and starts no program that the project names
(`core.sshCommand`). It takes what Git last saw of the remote, so it can name an old key that the push then
lets through, and after a change of the address it can miss one that the push then finds.

If something is found, nothing is pushed. You are told which file it is and how many kinds of credential
it has, never the credential (code `outgoing_credential`). A key that a later commit removed counts too,
because the commit that added it would be sent. Take it out of that commit, and replace the key if anyone
else could have seen it. If the name of a file or folder is the credential, you see where it is and
`(name not shown)`. No setting turns the check of a push off: if you looked and it is no secret, run
`git push` yourself.

Three things do not count, so that they cannot stop you for nothing:

- a file that Git ignores;
- a text that the remote already has in the same file, in any version of it. A new one beside it counts;
- a value that says itself that it is still to be filled in: nothing at all, `…` or `...`, `<your key>`,
  `your-key-here`, `xxxx`, a shell variable such as `$MY_TOKEN`, the word `string` as a type,
  `user:password@` in an address, Amazon's own example key IDs, and the first line of a private key
  without the key. Anything else does count, an invented key in a test or `changeme` too. Transcripts are
  redacted as strictly as before, these included.

An invented key can also come from somebody else: you merge the project that yours was forked from, its
tests have one, and your fork at `origin` does not have it yet. Then the push is refused, although everyone
can read that key already. Recodeing does not leave it out for you, because it cannot tell whether that
other remote is public. Look at the places that the refusal names, and if they are only the other project's,
run `git push` yourself once. From then on `origin` has them.

In a partial clone (`git clone --filter`) most earlier versions of a file are only at the remote. They are
not fetched, because that would take one request for each. So an old key that only they have counts as new,
and the refusal says so. `git fetch --refetch --no-filter` brings them all here.

What cannot be looked at, such as a file over 100 MB or a damaged repository, is not pushed either (code
`outgoing_not_checked`). The same happens after two minutes, and then you can try again.

What goes out is also looked at for these, which the redaction of transcripts does not know:

- a password without a user in an address (`redis://:PASSWORD@host`), one with `/`, `[` or `]` in it, and a
  token in place of the user (`https://TOKEN@host`);
- a private key of PuTTY, of PGP, or one whose lines were wrapped at another length;
- the same in UTF-16 and UTF-32.

They are not in the redaction because a saved conversation is sent only when all of it is clean by those
rules: with a stricter one, a conversation that has such a text from before could not go on.

**Still missed:** a token in place of the user that is shorter than 20 characters, is made of letters alone or
has only one number in it; a password in an address that starts like a port (`:8080/…`) or like a placeholder
(`{`, `[`, `%`, `#`), or that ends with `/`; tokens outside of an address whose start Recodeing does not know, such
as `glpat-…`, `npm_…`, `sk_live_…` and `xapp-…`, when no name such as `API_TOKEN=` stands before them; and a
password under a name in small letters, such as `password = '…'`.

### Keys in an app that you publish

Everyone who opens a published app can read what is in it, also the key of its database.

- **A public key** is let through in `recode-app-sdk.js`, the file that needs it: a publishable key of
  Supabase (`sb_publishable_…`), or a token (JWT) whose role is `anon`. Who issued the token is not checked,
  so any token with that role counts as public. If the role `anon` can do more in your database than you
  want everyone to do, this will not notice.
- **A public key in the app's own files**, such as an `anon` token in `app.js`, is asked about once before
  the app is published anywhere.
- **Any other token of the database** is asked about once before it goes to GitHub Pages. Whoever opens the
  page can use it as the app does: read, add, change and delete all of the app's data. The Worker that
  Recodeing sets up does not look at the token at all, so there the address alone is enough.
- **A secret key** of that database, a `service_role` token or an `sb_secret_…` key, is refused wherever you
  publish the app. In the app's own files such a token is a finding like any other, but a `sb_secret_…` key
  is **not recognized** there.

The refusal has the code `public_token_unconfirmed` and says what everyone could do. In the Ship panel a
button publishes all the same. A program sends the values in `confirm` back as `confirm_public_keys`: a list
for `deploy-public` and `publish-app`, separated by commas for `export-bundle`. Your answer is kept for that
project folder and that key, as a hash and never as the key, in `published-apps/confirmed-keys.json` in the
data folder. You are asked again when the key changes. Cloudflare Pages, Vercel and a shared snapshot get the
token of the database without a question. `recode` has no command that publishes such an app.

### Going on in spite of a finding

Before Ship publishes, exports or commits, it looks at the files and refuses if one has a credential in it.
A program can go on all the same with `allow_secret_override: true`, as in 1.31.0:

| Request | What the parameter does |
| --- | --- |
| `publish-app`, `export-bundle` | The app is published on this computer, or exported, with the credential in it. |
| `deploy-public` to Cloudflare Pages or Vercel | The app is uploaded with the credential in it. **Everyone can read it.** |
| `deploy-public` to GitHub Pages | Nothing in the end: this is a push, and what it would send is looked at all the same. |
| `git-pr` | The files are committed. The push is looked at all the same. |

In the first two rows it also skips the question about a public key in the app's own files, as it did in
1.31.0, where such a key was a finding. It never skips the question about the token of the database.

Such a request needs the token of the dashboard. No page of the dashboard sends the parameter. A paired phone
cannot: what it may ask for is a fixed list, without these requests. A command of the agent is not given the
token, and in the sandbox with its network off it cannot reach the dashboard. With the network on
(`loopback` or `allow`) it still cannot [on macOS](#recodeings-own-servers). On Linux, or outside the sandbox, it
could, because a program that runs as you can find the token, for example in the environment of Recodeing's own
processes.

**Limits:** it knows the shapes above and those below, no others, and does not see into archives. An address
that can only be reached with a password that you type, or through a remote helper of its own
(`remote.NAME.vcs`), cannot be asked. What the remote says is believed, and a commit that none of its branches
has any more can still be there. An old text in a file that was renamed and changed counts as new. Files that
Git LFS uploads are not looked at.

Submodules are not looked at either, so their commits are never pushed along. Where your settings ask for that
(`push.recurseSubmodules`, `submodule.recurse`), the push stops when a submodule has a commit that none of its
own remotes has, and names the submodule. Push it from its own folder first. A tag that `push.followTags`
would add stays here: `git push --follow-tags` sends it. Only where Git itself has to say what a plain push
sends (`push.default=matching`, `remote.NAME.push`, a mirror) do such tags go along, and then they are looked
at.

When a bot's release is uploaded, a key that `origin` already has in the same file goes along, and what a
`stage_command` makes or fetches itself is not looked at. A link that leads out of the folder or to Git's own
files, such as `.git/config`, stops the upload. The two minutes hold for one very long text too, but the work
on it goes on after the refusal. A
`git push` that you or the agent run as a command is not looked at; for the agent's, the
[permission mode](#permissions-are-separate-from-isolation) decides. Nor are the pushes of the [GitHub Action](TEAM_AND_PROOF.md). What a
remote agent pushes through `orbd` is looked at when you have approved it, before it goes out, so a push that you
approved can still be refused. A remote agent gets your project without this check: the whole history of the branch, and what you did not commit,
with new files that Git does not ignore, go to the computer that it runs on as one Git bundle. The check is
[`outgoing.rs`](../crates/recode-tape/src/outgoing.rs).

## Copies, secrets, and handoff

The snapshot is filtered. Ignored files, binaries, symlinks, large files, and some sensitive
content may be missing, so an agent can work with an incomplete view. Redaction removes recognized
credential patterns before sending or saving text, but it cannot detect every secret. A local
worker's missing-file result does not prove the original file is absent.

Review the proposal, actual files, and any check result. A diff can be shortened or redacted, and
a test can become stale after changes. On Linux, the plan checks affected files against the
starting copy; applying a plan requires a separate command and exact plan ID. Stop concurrent
writers first. Multi-file application is not atomic, and an interrupted attempt needs inspection.

Ctrl-C requests cancellation during a normal turn or swarm run, and so do closing the terminal and
`SIGTERM` ([exit codes](REFERENCE.md#ending-a-run)). A model request may already have
reached its provider and a command may already have changed files. File operations can finish
before exit, and an in-flight outcome can be unknown. No action is automatically retried or
rolled back. Inspect the workspace and journals before continuing.

## No telemetry

Recodeing sends no analytics or crash reports. In interactive sessions (unless disabled via `RECODE_NO_UPDATE_CHECK=1` or `ui.check_updates = false`, and never in CI, non-TTY pipes, `--mock`, or `--demo`), it runs at most one background bare `HEAD` request per 24 hours to check `releases/latest`. It contacts the model provider you choose, and other services only when you use a feature that needs them:

| When you use | It contacts |
| --- | --- |
| Interactive CLI / TUI / Dashboard (at most once per 24h) | GitHub (`github.com/New1Direction/Recodeing/releases/latest` bare `HEAD` redirect only; disable via `RECODE_NO_UPDATE_CHECK=1` or `ui.check_updates = false`). |
| The terminal or the dashboard with a connected account: at the start, after an account was connected, and when a list is opened or read ten minutes or more after the last time | Each provider whose key or sign-in you gave, at the address its requests go to, for its list of models. It gets your key or sign-in and nothing of your project or your conversations. For a Claude plan the `claude` program on your machine is started for a moment and sends no message. Disable with `RECODE_NO_MODEL_CHECK=1`; never with `--mock` or `--demo` |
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

A command line is read before it runs, and the variables it sets are written out, up to 32 MiB of text. A
line that goes past that is refused in every mode but `bypass`, also when it would do no harm: a script
of that size has to be put in a file.

[What a taken-over model can do](SAFETY_SUITE.md) lists 31 attacks a model could make if an
attacker controlled it, and which of them the default settings and `--full-auto` stop on macOS
and on Linux. A test runs them on every pull request.

# Recodeing Solo

`recode-solo` is a coding agent in one small native program, written in C++20. It shares the sandbox, process,
diff and search code of `native/` and `engine/` with `recode`, and nothing else: it is a second program beside
the Rust one, not a replacement for it. What it is good at is being small, going back, waiting without
cost, and running many agents at once.

```sh
make -C solo
export ANTHROPIC_API_KEY=…        # or OPENAI_API_KEY, GEMINI_API_KEY, OPENROUTER_API_KEY, DEEPSEEK_API_KEY
cd your-project && /path/to/recodeing/solo/build/recode-solo
```

It needs a C++20 compiler and `make`, and links nothing but the system's C library. A local server needs no
key: `recode-solo --provider local --model qwen3:8b` (`RECODE_LOCAL_CHAT_URL` says where it is).

**Status:** new on 24 December 2026. Tested against a scripted model on Linux and on macOS 15 on Apple Silicon,
and never yet against a real provider: no key was at hand.

## Using it

| | |
| --- | --- |
| `recode-solo` | Talk to it. Enter sends; while it works, a message reaches it at its next step, and `/now` cuts in |
| `recode-solo -x "Fix the failing test" --full-auto` | One task, no questions; prints the answer. Ends when everything it started has ended |
| `recode-solo --continue` · `--resume ID` | Go on, also after a crash |
| `recode-solo swarm SPEC.json --apply` | [Many agents](#many-agents) |
| `recode-solo serve --socket PATH` · `attach PATH` | [The engine without a terminal](#without-a-terminal), and a terminal on it |
| `recode-solo doctor` | What works on this machine |

`/help` lists the commands. The modes are called as in `recode`: `ask`, `workspace` (the default: edits run,
commands ask; `recode` runs ordinary ones here) and `free`. Commands run in the OS sandbox with the network
off, and if the sandbox cannot be applied the command does not run.

Some things are refused in every mode, whatever a rule says:

- A command that would delete your home folder, the project, the whole disk or a system folder, that formats or
  writes onto a disk, or that starts copies of itself without end. The line is read as the shell would read it,
  through `sudo`, `sh -c`, `cd`, variables set on the line and text piped into a shell. It is not run for this.
  A line too tangled to follow, such as one that doubles a variable again and again, is refused as well.
- Writing a file that holds keys or decides what runs later, by a file tool or by a command that names it: `.env`
  and `.envrc`, private keys and certificates, `~/.ssh`, `~/.aws` and other sign-ins, git's settings and hooks,
  Recodeing's settings and keys, and the files every new shell runs. The file tools do not read them either.
- `git push` under all its names (`git subtree push`, `git lfs push`, `hg push`), `git send-email`, and `gh` for
  pull requests and releases, on the line itself or in a line that git runs (`git submodule foreach`).

On a Mac, commands also cannot read the usual places for keys in your home folder, such as `~/.ssh`, `~/.aws`
and `~/.netrc`, nor the keys Recodeing saved. They can read `~/.npmrc` and `~/.gitconfig`, which npm and git
need. `recode` has the same rules, and solo is stricter in places. Tests of both read the same cases,
`crates/recode-tape/tests/recode-*-v1.json`, which say where the two differ and why.

Settings live in `solo.json` in the configuration folder (`~/.config/recode/solo`):

```json
{"settings": {"provider": "openai", "gate": "free", "max_cost_micro_usd": 5000000, "verify": "make test"},
 "rules": [{"tool": "execute_command", "match": "npm publish*", "action": "reject"}],
 "env": ["MY_BUILD_FLAGS"], "max_in_flight": 64}
```

`verify` runs after every turn that changed files, and a failure goes back to the model, three times at
most. `env` names variables a command may see beyond the usual harmless ones.

## When text looks like a credential

Solo knows the shapes that [`recode` knows](SAFETY.md#when-text-looks-like-a-credential). It takes them out of
your messages and out of what tools return before that is saved, shown or sent. What the model writes itself is
treated as in `recode` while it streams:

- **In what it says**, `[REDACTED:rule]` stands in the place of the credential, already while the text appears.
  Only the end of the text waits in which one may have begun, mostly a part of one word. A line with something
  like `API_TOKEN=` appears once it is complete.
- **In a call** it cannot be taken out: a file would then hold the marker. So nothing of such a reply is saved,
  sent back or run, its other calls included. The model is told which shape it was, never the text, and asked
  for another reply, at most twice in a turn. Then the turn ends with the status `withheld`. The conversation
  goes on from there.

## Going back

Every turn is bracketed by two snapshots of the project: tracked and untracked files, uncommitted work
included. They live outside the project, need no git, and never touch the index, the stash or a branch.

| | |
| --- | --- |
| `/diff` | What the last turn changed |
| `/rewind 3` | Forget turn 3 and all after it, and take back what they did to files |
| `/rewind 3 chat` · `/rewind 3 exact` | Only the conversation · make the folder just as it was, your own edits since included |
| `/fork 3` | A second session from before turn 3, in a copy of the project |
| `/restore SNAPSHOT [PATH …]` | Put a snapshot back, whole or in part |

- **Your edits stay.** A rewind undoes a change of the agent only while it is the newest one to that file.
  Where you edited since, the file is left alone and named, and the rest goes back (`recode` then takes back
  nothing; the cases for both are in `crates/recode-tape/tests/recode-going-back-v1.json`). After a crash the same holds for what you, another
  session or another program did since: solo knows when the turn was over, and the first start that finds it cut
  off, of whichever session in the project, takes the snapshot of what it left.
- **What a snapshot did not record is never deleted.** Ignored files, files over 64 MB and nested repositories
  are listed as unknown.
- **What went out of sight is named.** A turn can have git ignore a file that a snapshot had recorded, let it grow
  over 64 MB or make it unreadable. The receipt then lists it with the status `U`, `/diff` says so, and going back
  leaves it alone and names it. Its old content is in the snapshot from before the turn, which the receipt names:
  move the file away, then `/restore SNAPSHOT PATH`.
- **It cannot stop half way.** The new contents are on disk beside the old before the first file is replaced,
  with a plan of what goes where, and that you are going back is in the session. After a crash the next start
  finishes both, the files and the conversation, and names what you changed in the meantime and it left alone.
  Each file is at every moment wholly old or wholly new.
- **Folders that were there stay,** also when nothing is left in them. Those that the turn made go when they are
  empty.
- **It can be taken back.** The state before a rewind or restore is a snapshot too; the answer names it.
- **The money stays spent.** What rewound turns cost still counts, and a fork starts from what the session it
  came from had spent. A spend ceiling, or a limit on requests or tokens, goes on from there.

Copies share their blocks with the original where the file system can: APFS, btrfs, XFS. A fork of a git
project has a repository of its own that borrows the original's objects.

## Waiting

The agent can start a command in the background and end its turn. It is woken by a message when the command
ends, when a line it waits for appears, when a file changes, at a time, or when the checks of a pull request or
workflow run finish (through `gh`). The message is on disk until the agent has read it, except for such a line. `/ps` shows what it waits for. Waiting costs no CPU: nothing polls.
After 50 turns that began this way without a word from you (`max_wakes`), the next such message waits for yours,
also when it came while the agent was still at work.

All of it survives a restart. After a crash the interrupted turn is closed with what is known of each call,
nothing is run a second time, and the agent is told to look and go on (`recover: false` turns that off). A
start that is itself cut off before that leaves it to the next one.

What you say is saved before solo answers that it arrived; when it cannot be saved, you get an error instead.
The agent may read it much later: at its next request, after a long command, or when your hooks have let it
through. If solo stops before then, the next start names the message and hands it over, once. It starts a turn,
or goes to the agent before the first request of the turn that goes on with the interrupted work, so "stop, not
that file" still comes in time. `turn.cancel` drops what was not read yet, also while it waits.

With `recover: false` no start begins work by itself. A message that the agent had not read waits for your next one
and goes along with it, and so does whatever the session waited for and that had happened by then: a command that
did not survive, a time that has passed, a file that changed, checks that are over. What wakes the session later
begins a turn as always, but waits too while something waits for you.

From its first turn on, a session has a small second process that does nothing but wait for the end of solo. When
solo is killed, it stops what solo was running, within some thousandths of a second, notes the time and ends.
Should it be killed as well, the next start does the same.

What the dead program left running is stopped before anything looks at the project: commands, checks and hooks,
with what they started, except a program that [detached itself](#limits). Otherwise it would change files after
they were looked at, and going back would leave them. So a command is on record before it runs, and it checks
that itself: solo can be killed at any moment and the next start either knows the command or can be sure that it
never ran. The record is removed only when nothing of the command runs any more, so this also holds when solo
is killed again while it stops things.

It need not be the same session that is opened next. Each one, and each swarm, is listed in one folder while it
is open, so the next session or swarm in the project, in a folder in it or around it, finds what was left there
and stops it. That costs a start a small part of a millisecond, however many sessions there are. What another
solo that still runs is doing is left alone.

The same happens when a command simply ends: a job it left behind, also one in a group of its own (`set -m`),
is stopped, whether or not it kept the output it was given. What detached itself goes on, and solo names it, with its process number, to you and to the agent:
when the command or the swarm ends, when you go back, and each time a session is opened there, for as long as
it runs.

A model request is sent again only when the provider certainly did no work: the connection failed, or it
answered 429 or 5xx. It waits as long as the provider asks, up to two minutes, and stops at once when a balance
or a spend limit is used up. A reply that breaks off ends the turn, because it may have been paid for; your next message
goes on from there. With `resend_unknown: 1` solo asks for it once more by itself, counts both as paid for, and
says so in the receipt.

Before a request goes out, the most it can cost is written to the session's journal, and synced to disk like
the note before a command. If solo is killed while the request is out, the session counts that much when it is
opened again, and shows its total as "at most" from then on. For a model without a known price there is no such
number: the cost is then unknown, and a session with a spend ceiling asks for nothing more until you lift it.
If the note cannot be written, the request is not sent.

The counts of a reply only grow while it arrives, and nothing that follows its end is looked at, so a proxy that
repeats part of it cannot make it look cheaper. A reply that ends without saying how much the model wrote counts
as the most the request can have used, and its receipt says that the figure is not known.

What a hook, a command or a provider sends is not always text. A byte that is not UTF-8 becomes "�" before it is
saved, shown or sent, and so does half of an escaped pair such as `\ud83d` alone, since a provider refuses every
request that holds one. What the provider signed goes back byte for byte; when it arrived damaged, that reply goes
back as its text and calls. A session that an earlier version saved with such a byte is mended when it is read.

## Many agents

```json
{"task": "Make parse() at least twice as fast", "agents": 8,
 "approaches": ["a lookup table", "fewer allocations", "SIMD"],
 "checks": ["make test"], "protect": ["tests/**"],
 "bench": "./bench parse", "budget": {"max_cost_micro_usd": 10000000}}
```

All agents run in one process. Each gets a copy of the project when it first changes something. A result counts
only if every check passes on a fresh copy with that result in it and the protected files as they were; then
the benchmark decides, then the smaller change. No model is asked which is better. Nothing reaches your
project until `apply`, which refuses when a file it would change has moved on.

With `"mode": "split"` and `tasks`, each agent has its own task, and the results are joined one by one. One that
clashes with an earlier one, or breaks the checks together with it, is left out and named.

Agents run commands without asking you, in the sandbox and in their own copy. Your rules and the hooks in your
configuration folder hold for them too. With the sandbox off, a swarm starts only when `gate` is set to `free` as well.

One budget holds for all of them. An agent cannot start another, equal tasks run once, equal results are
checked once, and when the provider says "too many requests" to one, all slow down.

## Without a terminal

`recode-solo serve` speaks [`recode-solo@v1`](../spec/recode-solo-v1.md): one JSON object per line, on stdin and
stdout or on a Unix socket that any number of programs share. The terminal is itself a client of this
protocol, so there is nothing it can do that a program cannot. Each turn ends with a receipt: files changed,
commands and tests with their results, tokens, cost, time, memory, model and snapshots.

## Hooks

Hooks use the file format of Codex and Claude Code, in `hooks.json` in the configuration folder or in the
project's `.recode/` or `.codex/`. A project's hooks run only after you trust them with `/hooks`, and again
after the hook, or a project file its command names, has changed. `UserPromptSubmit` sees each message you send,
also during a turn, before the agent does. It also sees what you write for a swarm, all of it at once: the tasks,
approaches, knowledge and the question to look into. A no there starts no agent.

What a hook's answer means is the same as [in `recode`](REFERENCE.md#hooks), and both are tested against one list of
cases (`crates/recode-tape/tests/recode-hooks-v1.json`):

| The hook | What happens |
| --- | --- |
| Exits with 2 | No. The reason is what it wrote to standard error |
| Exits with 0 and prints JSON with `block` or `deny`, at the top or in `hookSpecificOutput`, or `"continue": false` | No. For `Stop`, `"continue": false` lets the agent stop |
| Exits with 0 and prints more than 1 MiB, or something that begins with `{` and is not valid JSON | No, since what it says cannot be known |
| Exits with 0 and prints `allow` or `approve` before a call | Yes: you are not asked, whatever the mode. What is refused in every mode stays refused |
| Exits with 0 and prints `ask` before a call | You are asked, whatever the mode. Where nobody can be asked, it is a no |
| Exits with another code, takes too long (60 seconds unless `timeout` says otherwise), is killed or cannot be started | You are told, and nothing is stopped |
| Prints plain text | For `UserPromptSubmit` and `SessionStart` it goes to the model, else you are told that it was ignored |

So a hook that must be able to say no has to exit with 2 or answer, also when something goes wrong in it: write
`check || exit 2`. An answer that names something twice cannot be read either. A no to a message or a call ends neither the turn nor the session. `SessionStart` cannot stop
anything.

**What never runs is said.** Solo tells you once per session, and when a swarm starts, which hooks of a file never
run and why: a `type` other than `command`, an event that solo does not have, a `matcher` that fits none of its
tools, no `command`, or a file of another form. It goes on without them, because the file can be shared with agents
that have more events; `recode` does not start with a hook that it cannot use. A hook that leaves out its `type` and
has a `command` runs, and so does one whose `matcher` is no regular expression (for every tool) or whose `timeout` is
no time (with 60 seconds). What in `solo.json` does not hold is said in the same way: one setting that solo does not
know, and none of the `settings` there holds.

**What a hook is shown is what runs.** Programs differ in which of two equal names in a JSON object they take. When
the model names an argument twice, at any depth, also in another case or written with escapes, the call is not run,
no hook is asked, and the model is told to send it again.

A `Stop` hook is asked once in a turn, and the request that its no leads to counts against `max_rounds` like any
other. When none is left, the turn ends as `round_limit` with what the hook wanted as the error.

When you press stop, or send something with `now`, a hook or a question that has not been answered yet counts as
no answer: the call is not made, and the agent reads "Not run: interrupted". A check that you cut short has not
passed, also when it ends with exit code 0 because it was told to stop. **Limits:** a file tool that has begun
finishes its edit, and what a command did before it was stopped stays done. A project's own hooks do not run for the
agents of a swarm, which work in copies of it, and the swarm says so when it starts; those in your configuration
folder do. A reason or a text for the model is cut after 20,000 characters.

## Compared

The same scripted model, project and permissions for all three. This measures the program around a model. It
says nothing about how well a task is solved; that needs real models, and has not been measured.

<!-- bench -->
| | recode-solo | microcodex | recode (Rust) |
| --- | ---: | ---: | ---: |
| Program, stripped | 0.86 MB | 0.80 MB | 46.7 MB |
| Start (`--version`) | 1.48 ms | 0.52 ms | 6.21 ms |
| Start with nothing cached | 3.66 ms | 3.42 ms | 26.7 ms |
| One question answered, start to end | 12 ms | 221 ms | 56.8 ms |
| Peak memory of that | 4.18 MB | 4.40 MB | 25 MB |
| Each command the model runs | 6.24 ms (4.68 ms without the sandbox) | 59.5 ms (has no sandbox) | 20.9 ms |
| CPU for each streamed piece | 1.75 µs | 1.74 µs | 75.1 µs |
| Peak memory of a 50,000-piece reply | 5.66 MB | 4.31 MB | 29.2 MB |
| Idle session: resident memory | 2.93 MB | 0.72 MB | 25.7 MB |
| Idle session: its own memory | 0.21 MB | 0.09 MB | 5.46 MB |
| Idle session: wake-ups a second | 0 | 4 | 0 |
| Idle after https: resident memory | 12.4 MB | 0.77 MB | – |
| Idle after https: its own memory | 1.80 MB | 0.08 MB | – |
| Memory gained from turn 10 to 150 | 1.67 MB | 0.54 MB | 25.3 MB |
| Conversations that open after a kill | 20 of 20 | 20 of 20 | 4 of 20 |
| 8 agents at once: time, memory | 0.12 s, 1.54 MB | 0.43 s, 1.20 MB | 0.42 s, 64.1 MB |
| 128 agents at once: time, memory | 0.28 s, 5.35 MB | 0.72 s, 9.00 MB | – |
| 1,024 agents at once: time, memory | 1.17 s, 33.4 MB | – | – |
| 10,000 files: first snapshot | 297 ms | 36.2 ms | – |
| … with nothing new | 26.5 ms | 34.2 ms | – |
| … with 1,000 changed | 71.3 ms | 168 ms | – |
| … putting 1,000 back | 580 ms | 162 ms | – |

Measured on 2026-12-24: Intel(R) Xeon(R) Processor @ 2.80GHz, 4 cores, Linux-6.18.44-fc-v5705-x86_64-with-glibc2.39. Medians; the spread is in [`linux-x86_64.json`](../solo/bench/results/linux-x86_64.json).
<!-- /bench -->

The `recode` in that table is an old one. These are both engines before and after the work on
[the architecture](design/2026-12-25-architecture.md), three runs of each on another machine, the versions taking
turns. The identifiers below belong to the original measurement runs. The second build was an intermediate
local snapshot. The [measurements](../solo/bench/results/) describe those exact runs and cannot predict performance on a different machine.

<!-- bench versions -->
| | recode-solo, `be89c6e3` | recode-solo, `5f5ba829` | recode (Rust), `be89c6e3` | recode (Rust), `5f5ba829` |
| --- | ---: | ---: | ---: | ---: |
| Program, stripped | 0.86 MB | 1.00 MB | 52.1 MB | 54.3 MB |
| Start (`--version`) | 0.49 ms | 0.55 ms | 2.82 ms | 2.43 ms |
| One question answered, start to end | 12.3 ms | 21.2 ms | 105 ms | 100 ms |
| Peak memory of that | 4.25 MB | 4.25 MB | 29.1 MB | 28.1 MB |
| Each command the model runs | 15.8 ms (10.4 ms without the sandbox) | 26.2 ms (21.2 ms without the sandbox) | 51.9 ms | 59.4 ms |
| CPU for each streamed piece | 0.69 µs | 0.84 µs | 9.57 µs | 9.97 µs |
| Peak memory of a 50,000-piece reply | 5.59 MB | 6.27 MB | 32.9 MB | 32 MB |
| Idle session: resident memory | 2.97 MB | 3.48 MB | 29.6 MB | 29 MB |
| Idle session: its own memory | 0.22 MB | 0.26 MB | 6.45 MB | 4.66 MB |
| Idle session: wake-ups a second | 0 | 0 | 0 | 0 |
| Idle after https: resident memory | 12.9 MB | 13.4 MB | – | – |
| Idle after https: its own memory | 1.81 MB | 1.84 MB | – | – |
| Memory gained from turn 10 to 150 | 1.66 MB | 1.75 MB | 20.6 MB | 17 MB |
| Conversations that open after a kill | 20 of 20 | 20 of 20 | 20 of 20 | 20 of 20 |
| 8 agents at once: time, memory | 0.15 s, 1.40 MB | 0.15 s, 1.48 MB | 1.14 s, 68.3 MB | 1.26 s, 52.4 MB |
| 128 agents at once: time, memory | 0.26 s, 5.31 MB | 0.26 s, 5.48 MB | – | – |
| 1,024 agents at once: time, memory | 1.46 s, 34.1 MB | 1.48 s, 34.6 MB | – | – |
| 10,000 files: first snapshot | 585 ms | 588 ms | – | – |
| … with nothing new | 18.1 ms | 18.6 ms | – | – |
| … with 1,000 changed | 57.2 ms | 62.5 ms | – | – |
| … putting 1,000 back | 808 ms | 878 ms | – | – |

Measured on 2026-12-27: AMD Ryzen 7 7700 8-Core Processor, 16 cores, Linux-6.8.0-147-generic-x86_64-with-glibc2.39. Medians; the spread is in [`2026-12-27-ryzen`](../solo/bench/results/2026-12-27-ryzen).
<!-- /bench versions -->

**Both engines got slower at commands, and solo at every request.** With a scripted model that answers at once, that
is easy to see. Behind a real one it is a small part of the wait:

- Solo now has on disk what a request can cost before it sends it, as `recode` has. Before, a request that was out when
  solo was killed was not counted. It is one more wait for the disk with each request, about 8 ms on this server. The
  note cannot share the wait of the command before it: the command runs in between, and has to be on record first.
- `recode` saves how the files are after each command, so that a turn can be taken back after a crash as well. The next
  command waits for that. It happens while the model answers, so with a slower model there should be nothing to wait
  for. That follows from the code and was not measured.

How to read both:

- **"–" is not measured.** `recode` has no command for that snapshot. The others need a process for each agent, and
  were not tried beyond 32 (`recode`) and 128 (microcodex); `recode` was not tried over https.
- **In the first table `recode` was built from commit `86a2ae3`,** before
  [the work on its own overhead](LOOP_LATENCY.md) and before it could open every conversation after a kill.
- **Memory of many agents** counts a page that several processes share only once. Resident memory counts all of it.
- **microcodex is smaller at rest, gains less over a long session and starts sooner.** It is linked into one
  static file. Solo loads the system's C library, and for https the system's libcurl, which on Linux brings in
  about 30 more libraries. Nearly all of that is library pages the system can drop and shares between programs;
  "its own memory" is what is left. With https in use solo misses its target of 10 MB resident on Linux.
- **Its commands cost 50 ms more** because it looks for the end of a command every 50 ms.
- **Commands of solo without the sandbox** were measured in the first table before each was put on record by a start
  of solo's own program. That adds about 2 ms to each of them and to each hook (one Mac, not a quiet one). In the
  sandbox that start was always there.
- **Git takes a first snapshot faster**, since it need not read files it has already committed, and puts files
  back faster, since it does not wait for the disk or check for newer work first.
- **For snapshots, the microcodex column** is the git commands it runs for one, timed from a shell. It has no
  command of its own for that.
- **Built from Linux for other systems** (`make macos-arm64`, `make linux-arm64`) it is 1.55 MB and 1.22 MB, with
  the C++ library linked in and without link-time optimisation.

On Apple Silicon only solo itself has been measured, on a virtual M1 with three cores that GitHub lends for
tests. Read the memory as a Mac's and the times as that machine's. There solo keeps the 10 MB target with https
in use too.

<!-- bench mac -->
| | recode-solo |
| --- | ---: |
| Program, stripped | 0.88 MB |
| Start (`--version`) | 2.72 ms |
| One question answered, start to end | 31.4 ms |
| Peak memory of that | 4.52 MB |
| Each command the model runs | 18 ms (5.04 ms without the sandbox) |
| CPU for each streamed piece | 3.94 µs |
| Peak memory of a 50,000-piece reply | 7.31 MB |
| Idle session: resident memory | 2.92 MB |
| Idle after https: resident memory | 8.36 MB |
| Memory gained from turn 10 to 150 | 2.02 MB |
| Conversations that open after a kill | 20 of 20 |
| 8 agents at once: time, memory | 0.15 s, 3.20 MB |
| 128 agents at once: time, memory | 0.21 s, 7.53 MB |
| 1,024 agents at once: time, memory | 1.35 s, 38.8 MB |
| 10,000 files: first snapshot | 1,705 ms |
| … with nothing new | 41.2 ms |
| … with 1,000 changed | 154 ms |
| … putting 1,000 back | 705 ms |

Measured on 2026-12-24: Apple M1 (Virtual), 3 cores, macOS-15.8.3-arm64-arm-64bit-Mach-O. Medians; the spread is in [`macos-arm64-github-runner.json`](../solo/bench/results/macos-arm64-github-runner.json).
<!-- /bench mac -->

Nothing has been measured on an M4. To do that, with all three programs:

```sh
git clone --recurse-submodules https://github.com/paoloanzn/microcodex && make -C microcodex
cargo build --release -p recode --bin recode
make -C solo
python3 -I solo/bench/bench.py --solo solo/build/recode-solo --microcodex microcodex/build/microcodex \
  --recode target/release/recode --out solo/bench/results/my-mac.json
python3 -I solo/bench/table.py solo/bench/results/my-mac.json
```

## How it is built

One thread and one event loop (`loop.cpp`: epoll or kqueue) carry every agent as C++20 coroutines, so a waiting
agent is a small frame and not a thread. Work that blocks goes to a few worker threads that leave when idle.

| File in `solo/src` | Job |
| --- | --- |
| `loop` `proc` `http` `tls` `json` | The event loop, child processes, HTTP and server-sent events, https through the system's libcurl, JSON without a tree |
| `leftover` `roster` | Commands on record while they run, stopping what is left of them, which sessions and swarms are open, and the process that waits for the end of solo |
| `providers` `client` `models` | Three wire formats as pure translators; budgets, retries and the shared rate limit; prices, generated from the lists in `recode-llm` |
| `snapshot` `restore` `clone` | Snapshots, putting them back, copies that share blocks |
| `back` `found` | Going back, also when a crash comes in between, and what a cut-off turn has left |
| `journal` `session` | The file a session is, and what it means: resuming, rewinding and shortening are the same fold over it |
| `agent` `turn` `wait` `tools` `gate` `redact` `withheld` | One agent: its turns, waits and tools, what may run, credentials taken out, and replies that are not used because of one |
| `guard` `line` `harm` | What no mode allows: guarded files and key stores, reading a command line, and what it would destroy |
| `swarm` | Many agents, and the choice between their results |
| `engine` `server` `slash` `tui` `main` | The protocol, its transports, and the terminal |

`make -C solo test` runs everything without a network or a key; `SAN=address,undefined` with sanitizers. The
background is in [the design note](design/2026-12-24-solo.md).

## Limits

- Not tried with a real provider yet. The wire formats follow `crates/recode-llm`.
- No MCP, images, skills, web search or plan sign-in: use `recode` for those.
- The snapshot after a turn holds what is there then. An edit you make while a turn runs counts as the turn's.
  After a crash, so does one made before what solo was running is stopped, mostly 2 to 5 thousandths of a second.
- When a crash also ended the process that waits for the end of solo, as a power cut does, nobody noted the time.
  Version 1.31.0 or earlier never did.
  Then each file that changed after the last thing solo wrote about the turn is left alone and named, although it
  can be the work of the turn's last command. Solo tells it from the times that the file system keeps.
- A file that was there before a turn and that somebody deleted after a crash comes back when you go back.
- Empty folders, ownership, extended attributes and hard links are not part of a snapshot, and it is not
  tamper-proof: a command with the sandbox off can change the store. An empty folder that a turn deleted is not
  made again. If a folder's creation time is unknown or matches the snapshot time, Solo keeps the empty
  folder because it could have been there before the turn.
- A program that detaches itself from its command (a daemon, `setsid`) is not stopped, neither when the command
  ends nor after a crash, and can change files after you went back. Solo names it, but one that a hook started
  only when you go back or open a session. It cannot notice one that also closed the files it was given, as many
  daemons do. After a crash it says that there may be one, and otherwise nothing.
- Solo stops only what it can show to be its own. A process can stay in the session of a command that has ended,
  let go of the files it was given and hide what it was started with, as macOS does for its own programs when a
  chain of them ran. Then solo names it as "perhaps not this command's" and lets it run, each time you open a
  session there.
- What version 1.31.0 or earlier left running is looked for only when that same session is opened again. The other
  way round, 1.31.0 does not recognize a command that a newer version left behind, and lets it run.
- A copy of a session's folder is a session of its own, named after its folder. It does not stop what the original
  is running, and names it as perhaps not its own.
- A message that you sent is saved for a kill, not for a power cut: what was written in the last moments before
  one can be missing. Version 1.31.0 or earlier does not hand over a message that was not read, and says nothing
  of it; it stays in the session until a newer version opens it.
- A long conversation is shortened from its beginning, but not what the model was not asked with yet. A message that
  is too long by itself is therefore sent whole, and the provider refuses it; only your next message shortens it.
- Whether checks were over before a start is known only from `gh`: when its first look, within 30 seconds, says so.
- When solo was killed after a message had gone into the conversation, it is not said again, even if the model's
  answer to it never came. The agent goes on from there, or waits for you with `recover: false`.
- Solo knows shapes of credentials, not secrets: a password that looks like a word passes, and an example that
  looks like a password is taken out. Each reply that is not used costs a whole reply.
- The model's signed reasoning is not kept with a reply that had a credential taken out of it. A provider that
  insists on having it back can refuse the next request of that turn; this has not been tried.
- Sessions saved by version 1.31.0 or earlier keep what the model wrote in them, and send it back when you go on.
- Trust in a project's hook does not cover files that the hook's script calls in turn.
- The check for commands that destroy a lot stops accidents, not somebody who hides one. It does not see what a
  script or a program does once it runs, variables set elsewhere, `~user`, names a program prints
  (`rm -rf "$(pwd)"`), or other ways to lose files such as `mv ~ x`. The top of `harm.cpp` has the whole list.
- A command may read a key file in the project, such as `.env`: test suites do.
- The sandbox has [the limits it has in `recode`](SAFETY.md). On Linux it cannot hide files from a command or
  protect `.git/hooks`.
- A request that a crash cut off counts as the most it can have cost, even if it never arrived. One that was
  cut off while version 1.31.0 or earlier was running is not counted: nothing in the session says it was out.
- After a fork the two sessions count apart, so together they can spend more than the ceiling of one.
- A swarm is not resumed after a crash; its agents' conversations and what was finished are kept.
- On a file system that cannot share blocks a copy costs what it weighs, and ignored folders are not copied:
  installed packages (`node_modules`, `.venv`, `vendor`) are linked read-only and build output starts empty.
- Watching CI needs GitHub's `gh`, signed in.
- Shortening a long conversation keeps the newest part whole and a plain list of what came before. No model
  writes a summary.
- There is no installer or release build yet.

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

**Status:** new on 24 December 2026. Tested against a scripted model on Linux, and never yet against a real
provider: no key was at hand. Its macOS build is checked by the `solo` workflow.

## Using it

| | |
| --- | --- |
| `recode-solo` | Talk to it. Enter sends; while it works, a message reaches it at its next step, and `/now` cuts in |
| `recode-solo -x "Fix the failing test" --full-auto` | One task, no questions; prints the answer. Ends when everything it started has ended |
| `recode-solo --continue` · `--resume ID` | Go on, also after a crash |
| `recode-solo swarm SPEC.json --apply` | [Many agents](#many-agents) |
| `recode-solo serve --socket PATH` · `attach PATH` | [The engine without a terminal](#without-a-terminal), and a terminal on it |
| `recode-solo doctor` | What works on this machine |

`/help` lists the commands. What may run is the same as in `recode`: `ask`, `workspace` (the default: edits run,
commands ask) and `free`. Commands run in the OS sandbox with the network off, `git push` is blocked in every
mode, and if the sandbox cannot be applied the command does not run.

Settings live in `solo.json` in the configuration folder (`~/.config/recode/solo`):

```json
{"settings": {"provider": "openai", "gate": "free", "max_cost_micro_usd": 5000000, "verify": "make test"},
 "rules": [{"tool": "execute_command", "match": "npm publish*", "action": "reject"}],
 "env": ["MY_BUILD_FLAGS"], "max_in_flight": 64}
```

`verify` runs after every turn that changed files, and a failure goes back to the model, three times at
most. `env` names variables a command may see beyond the usual harmless ones.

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
  Where you edited since, the file is left alone and named.
- **What a snapshot did not record is never deleted.** Ignored files, files over 64 MB and nested repositories
  are listed as unknown.
- **It cannot stop half way.** The new contents are on disk beside the old before the first file is replaced,
  with a plan of what goes where. After a crash the next start finishes the plan. Each file is at every moment
  wholly old or wholly new.
- **It can be taken back.** The state before a rewind or restore is a snapshot too; the answer names it.

Copies share their blocks with the original where the file system can: APFS, btrfs, XFS. A fork of a git
project has a repository of its own that borrows the original's objects.

## Waiting

The agent can start a command in the background and end its turn. It is woken by a message when the command
ends, when a line it waits for appears, when a file changes, at a time, or when the checks of a pull request or
workflow run finish (through `gh`). `/ps` shows what it waits for. Waiting costs no CPU: nothing polls.

All of it survives a restart. After a crash the interrupted turn is closed with what is known of each call,
nothing is run a second time, and the agent is told to look and go on (`recover: false` turns that off). A
command the dead program left running is stopped first, so that it cannot go on changing files.

A model request is sent again only when the provider certainly did no work: the connection failed, or it
answered 429 or 5xx. A stream that breaks off is asked for once more, counted as paid for, and the receipt says
so; `resend_unknown: 0` turns that off.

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

One budget holds for all of them. An agent cannot start another, equal tasks run once, equal results are
checked once, and when the provider says "too many requests" to one, all slow down.

## Without a terminal

`recode-solo serve` speaks [`recode-solo@v1`](../spec/recode-solo-v1.md): one JSON object per line, on stdin and
stdout or on a Unix socket that any number of programs share. The terminal is itself a client of this
protocol, so there is nothing it can do that a program cannot. Each turn ends with a receipt: files changed,
commands and tests with their results, tokens, cost, time, memory, model and snapshots.

Hooks use the file format of Codex and Claude Code, in `hooks.json` in the configuration folder or in the
project's `.recode/` or `.codex/`. A project's hooks run only after you trust them with `/hooks`.

## Compared

The same scripted model, project and permissions for all three. This measures the program around a model. It
says nothing about how well a task is solved; that needs real models, and has not been measured.

<!-- bench -->
<!-- /bench -->

How to read it:

- **microcodex is smaller in memory and starts sooner.** It is linked into one static file. Solo loads the
  system's C library, and for https the system's libcurl, which on Linux brings in about 30 more libraries.
  Nearly all of that is library pages the system can drop and shares between programs; "its own memory" is what
  is left. With https in use solo misses its target of 10 MB resident on Linux.
- **Its commands cost 50 ms more** because it looks for the end of a command every 50 ms.
- **Git takes a first snapshot faster**, since it need not read files it has already committed, and puts files
  back faster, since it does not wait for the disk or check for newer work first.
- **"Its git commands"** are those microcodex runs for a snapshot, timed from a shell; it has no command for it.

To repeat it, on an Apple Silicon Mac too:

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
| `providers` `client` `models` | Three wire formats as pure translators; budgets, retries and the shared rate limit; prices, generated from `caps.rs` |
| `snapshot` `restore` `clone` | Snapshots, putting them back, copies that share blocks |
| `journal` `session` | The file a session is, and what it means: resuming, rewinding and shortening are the same fold over it |
| `agent` `turn` `wait` `tools` `gate` `redact` | One agent: its turns, waits and tools, what may run, and credentials taken out |
| `swarm` | Many agents, and the choice between their results |
| `engine` `server` `slash` `tui` `main` | The protocol, its transports, and the terminal |

`make -C solo test` runs everything without a network or a key; `SAN=address,undefined` with sanitizers. The
background is in [the design note](design/2026-12-24-solo.md).

## Limits

- Not tried with a real provider yet. The wire formats follow `crates/recode-llm`.
- No MCP, images, skills, web search or plan sign-in: use `recode` for those.
- The snapshot after a turn holds what is there then. An edit you make while a turn runs counts as the turn's,
  and so does one made between a crash and the next start.
- Empty folders, ownership, extended attributes and hard links are not part of a snapshot, and it is not
  tamper-proof: a command with the sandbox off can change the store.
- The sandbox has [the limits it has in `recode`](SAFETY.md). On Linux it cannot hide files from a command or
  protect `.git/hooks`.
- A swarm is not resumed after a crash; its agents' conversations and what was finished are kept.
- On a file system that cannot share blocks a copy costs what it weighs, and ignored folders are not copied:
  installed packages (`node_modules`, `.venv`, `vendor`) are linked read-only and build output starts empty.
- Watching CI needs GitHub's `gh`, signed in.
- Shortening a long conversation keeps the newest part whole and a plain list of what came before. No model
  writes a summary.
- There is no installer or release build yet.

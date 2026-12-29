# Loop latency

What Recodeing itself costs in a tight loop of edit, build and test: starting processes, walking
the project, and waiting for the disk. This page lists what an audit on 24 December 2026 found, what was
changed, what it measured, and what was left alone.

## Result

One iteration is four model requests and five tool calls: a search and a read, a patch, a build
command, a test command. The model is a script that answers at once and the commands do almost
nothing, so what is left is Recodeing's own time.

| Project | Before | After | Change |
| --- | ---: | ---: | ---: |
| 3,000 files | 168.7 ms (140.5 to 187.6) | 96.8 ms (78.1 to 109.9) | -43% |
| 100 files | 58.6 ms (48.9 to 63.8) | 50.6 ms (45.1 to 55.4) | -14% |

Median and range of 15 runs of 10 iterations each, the two binaries taking turns, booth required.

By tool, in the project with 3,000 files. Each number includes the model request around the call;
two rounds of six runs are shown.

| Tool | Before | After |
| --- | ---: | ---: |
| `search_code` over all files | 70.7, 67.9 ms | 28.4, 27.3 ms |
| `execute_command` with `true` | 32.0, 34.1 ms | 21.8, 19.6 ms |
| `list_files`, 50 entries | 5.9, 7.1 ms | 4.5, 3.2 ms |
| `read_file` | 5.3, 5.1 ms | 4.4, 2.9 ms |
| `find_files` | 4.8, 4.2 ms | 3.4, 2.2 ms |

System calls of Recodeing's own threads per iteration, from `strace -f`, in a project with 300 files:

| Call | Before | After |
| --- | ---: | ---: |
| `read` | 2,467 | 668 |
| `fsync` | 23.3 | 15.3 |
| `statx` | 4,362 | 4,395 |
| all | 12,518 | 10,965 |
| children started by `fork`, whole run | 20 | 0 |
| children started with borrowed memory, whole run | 0 | 20 |

The old and the new binary gave the same result for 167 tool calls (searches, listings and
commands) in a project with binary files, links, pipes, very long lines, credentials and ignored folders.

## What was found and changed

Line numbers under "Before" are those of commit `86a2ae3`.

| Before | What it did | Now |
| --- | --- | --- |
| `native/src/proc_spawn.c:466` | `fork()` for every command. It copies the page tables of the whole host process | `clone` with borrowed memory on a stack of its own (`borrow_memory`), as `posix_spawn` does. Linux only |
| `crates/recode-agent/src/agent/finish.rs:398` | `Command::new("sh")` with a cleared environment. Rust uses `fork` when the environment changes `PATH` and the program is a bare name | `/bin/sh`, which goes through `posix_spawn` |
| `crates/recode-tools/src/search.rs:206` | Grew a buffer from nothing: 8 `read` calls for a 1 KB file. Read the clock for every line. One file after the other | Buffer sized from the file (`read.rs`): 2 calls. Clock every 256 lines. Up to 4 threads, results in the same order (`parallel.rs`, `search/scan.rs`) |
| `crates/recode-tools/src/command.rs:474` | A snapshot of the project before and after every command: one `stat` per file, one thread, a path calculation for each | The same `stat`s on up to 4 threads, and names made only for files that changed (`command/snapshot.rs`). With 3,000 files: from 6.8 ms to 4 ms before a command, from 7.9 to 4.6 ms after it |
| `crates/recode-store/src/store.rs:269` | Every row synced on its own | Rows nothing depends on wait for the next sync (`flush.rs`, below) |
| `native/src/files.c:265` | `list_files` inspected every entry | The type comes from the listing. Only unknown types are inspected |
| `crates/recode-tools/src/sandbox.rs:543`, `:616` | Staging a sandbox copy inspected every entry | Type from the listing. Only files to copy are inspected, for their size |
| `crates/recode-ext/src/fsutil.rs:150`, `crates/recode-tape/src/memory.rs:535` | The same, for riffs, charts and memories | Type from the listing. Only links are followed |
| `crates/recode-tools/src/symbols.rs:542`, `graph.rs:575` | The same growing buffer as search | `read.rs` |

The audit also found an error behind the slow snapshot. When its 80 ms ran out, files it had not
reached were reported to the model as added or deleted: `true` in a project of 14,000 files, slowed
down by tracing, "added" several hundred. Such files are now checked, and only real changes are reported.

### Starting a command

Time to start `/bin/true` while the host holds memory (`bench/loop-latency/spawn.c`):

| Host memory in use (MiB) | Start before (ms) | Start after (ms) | Host then writes all its memory, before (ms) | The same, after (ms) |
| ---: | ---: | ---: | ---: | ---: |
| 0 | 0.38 | 0.18 | 0.0 | 0.0 |
| 128 | 3.3 | 0.21 | 21 | 0.2 |
| 512 | 13.6 | 0.19 | 87 | 1.9 |
| 1,024 | 23.2 | 0.21 | 173 | 4.3 |
| 2,048 | 42.7 | 0.21 | 346 | 9.0 |

A short headless run holds about 40 MiB, so there this saves about a millisecond per command. It
matters for long sessions, the dashboard and swarms, which hold more.

`native/tests/test_spawn_cost.c` counts page faults, and fails if a command's start copies the host.

### Waiting for the disk

The store runs SQLite with a write-ahead log and `synchronous=FULL`: one `fsync` for each commit.

| | Before | After |
| --- | --- | --- |
| Model request | 2 (sent, completed) | 2 |
| Its claim, with a spending limit | 2 | 0 |
| Tool call that can change something | 2 (intent, result) | 2 |
| Read-only tool call | 2 | 0 |
| Message with the results | 1 | 0 |

Commits that show 0 are written at once with `synchronous=NORMAL`, and reach the disk with the next
synced commit. The rule is that a commit is on disk before anything outside the database depends on it:

- A request does not leave before its row is synced, and that sync covers the log up to that point:
  the results it carries, the read-only calls before it, and its claim.
- A tool that can change something does not start before its intent is synced, and its result is
  synced before the turn goes on. A recovered take still never repeats an effect it cannot account for.
- The log is one file written in order. A power cut can take the newest unsynced commits, never one
  from the middle. A crash of the process alone loses nothing, as before.

`crates/recode-store/tests/suite/durability.rs` plays power cuts by cutting the log at every
1,000 bytes after the last sync, and opens what is left.

### Long conversations

Measured on 25 December 2026, against commit `e224755`. A model request carries the whole conversation. Before each
one, Recodeing scanned all of it for credentials and hashed all of it, twice turned into JSON on the way, and searched it for
riffs. So each request of a long turn cost more than the one before.

A message is now scanned and hashed once. The next request's messages are compared with the ones that were checked, and
everything from the first difference on is checked again (`crates/recode-agent/src/checked_history.rs`).
The search for riffs looks for one character first (`riff_engine/load.rs`).

Time from the end of one reply to the start of the next request, with one `read_file` of 6,000 bytes in
between; median of 3 runs of 400 requests (`bench/loop-latency/growth.py`):

| Request | Size of the request | Before (ms) | After (ms) |
| --- | ---: | ---: | ---: |
| 1 to 50 | 0.20 MB | 4.3 | 2.4 |
| 101 to 150 | 0.87 MB | 11.1 | 4.0 |
| 201 to 250 | 1.54 MB | 18.2 | 5.4 |
| 351 to 400 | 2.54 MB | 28.8 | 7.8 |
| CPU time of the whole run | | 6,550 | 2,020 |

### Reusing the encoded history

Anthropic Messages, OpenAI Responses and the ChatGPT plan route can reuse the last request's
encoded message array. Every request still carries the full history. The adapter compares the
take, model, route and previous messages, including signed content, JSON key order and floating-point
zero signs. On a match it encodes just the new messages and rebuilds the other fields. Anthropic
can merge an open user turn, so that path requires a visible assistant at the join. A rewrite,
compaction, shorter context or switch to another take gets a full encode. The Claude and Gemini
CLI adapters now check the previous prefix and measure the new history in one pass.

MCP catalog changes take effect between requests. Each tool call keeps the handle the provider
saw for that reply. The hub still checks it before dispatch. Where both the old and new catalogs
offer discovery and dispatch, previously inline names keep their slots within the existing limits.
New tools remain available through `find_mcp_tools` and `use_mcp_tool`. A changed inline definition
or removal changes the prompt. An unverified catalog stops the next request.

These commands check byte equivalence and measure timing separately.

```sh
cargo test --locked -p recode-llm wire_history
cargo test --locked -p recode-llm --test it cached_requests_replay
cargo test --locked -p recode-agent --test mcp_catalog
cargo test --locked --release -p recode-llm --lib compare_history_encoding -- --ignored --nocapture
```

The timing test starts with 400 tool calls and results of about 6 KB each. It adds 30 more,
alternates the order of the two encoders and checks all 90 paired bodies byte for byte across
the three routes. It times only the request clone and encode. Use `bench/loop-latency/growth.py`
for the separate end-to-end loop with a scripted model.

On a shared Linux x86-64 host, all 450 pairs matched across five runs. Each entry below is
the median of the five per-run medians, in milliseconds of elapsed time.

| Route | Full encode | Reuse prefix | Reduction |
| --- | ---: | ---: | ---: |
| Anthropic Messages | 10.873 | 2.086 | 80.8% |
| OpenAI Responses | 10.096 | 2.350 | 76.7% |
| ChatGPT plan | 8.814 | 2.061 | 76.6% |

This measurement used the test profile with optimization for three crates. The release
command above is for a separate check on the target machine. To repeat the test profile run,

```sh
cargo test --locked -p recode-llm --lib \
  --config 'profile.test.package.recode-llm.opt-level=3' \
  --config 'profile.test.package.recode-core.opt-level=3' \
  --config 'profile.test.package.serde_json.opt-level=3' \
  compare_history_encoding -- --ignored --nocapture
```

**Limits.** A connection retains one named main request's typed messages and a slice of its
encoded body until replacement or transport drop. Bodies over 8 MiB and more than 4,096 messages
are excluded. The typed copy and allocator capacity add memory beyond the body length. The agent
still clones the request, compares its prefix and transmits the whole body. Chat Completions and
the Gemini HTTP adapter retain their existing encoders. These offline tests measure neither
provider prompt-cache hits nor actual charges.

### Comparing local read loops

Use `--opencode` to run a locally installed OpenCode executable against the same scripted
Anthropic endpoint, files and sequence as Recodeing. The adapter uses OpenCode's `read`
tool with a `path` argument. It sets a temporary home, disables automatic compaction and
uses a dummy key. A missing file marker in any follow-up fails the run for sizes of at least
64 bytes. The time measured runs from the end of the scripted response to the next request
headers arriving. It includes tool execution, local persistence and request preparation.

```sh
python3 bench/loop-latency/growth.py --steps 120 --size 6000 --rounds 3 \
  --program before=/path/to/old/recode --program after=/path/to/new/recode \
  --opencode /path/to/opencode
```

**Limits.** This exercises file reads with a local model fixture. The tools format their
results differently and send different system prompts. Compare builds with identical profiles
for performance work. Record the version, host, request sizes and compiler settings. The
harness measures no real model latency, price or task success.

### One short turn

Measured on 26 December 2026, local research snapshot `96f1abc3` against `be89c6e3`: `recode -x` with one question and a scripted model
that answers at once. What was merged since is not in these figures. An open conversation adds only a little for each
further turn, so nearly all of this is paid once by every run, which counts for scripts, helpers and swarms.

Instructions of the program itself, without the kernel, in a small project whose database exists:

| Part of the run | Before | After |
| --- | ---: | ---: |
| Compiling the list of guarded paths, twice | 51.8 M | 7.3 M |
| Compiling the redaction rules | 12.1 M | 3.9 M |
| Loading the guidance files | 5.7 M | 0.0 M |
| Scanning for credentials | 3.6 M | 3.6 M |
| Checking and hashing the request | 4.5 M | 4.6 M |
| Database | 6.4 M | 6.3 M |
| Everything else | 11.9 M | 11.4 M |
| **All** | **96.0 M** | **37.1 M** |

The parts after the changes come from a build that also skipped files in the second look for `/undo`, which was taken out
again (see [below](#what-was-left-alone-and-why)). Both looks together are 0.3 M here, before and after.

With a provider reached over HTTP the client adds 14.8 M, before and after. `recode --version` takes 4.6 M, before
and after.

What each change brought. CPU time includes the kernel. Median of 40 runs, the programs taking turns; in brackets the
middle half of the runs:

| After the change | Instructions, small project | CPU, small project | CPU, 3,000 files |
| --- | ---: | ---: | ---: |
| Before | 96.0 M | 19.4 ms (19.1 to 19.9) | 56.4 ms (55.5 to 57.4) |
| The guarded list is compiled when the first path is compared, one set for each category, and in lower case instead of ignoring case (`recode-gate/src/guarded/patterns.rs`) | 51.0 M | 15.6 ms | 52.7 ms |
| A redaction rule is compiled when the set of all rules says it matched (`recode-tape/src/redact.rs`) | 42.8 M | 14.6 ms | 52.1 ms |
| Guidance files use the shared list of secret-looking files instead of compiling it again (`recode-ext/src/charts.rs`) | 37.2 M | 14.3 ms | 51.3 ms |
| The two looks for `/undo` compare files and hash only what changed (`recode-ext/src/turn_undo.rs`) | not counted | 14.2 ms (13.7 to 14.6) | 49.3 ms (48.9 to 50.3) |

- Wall time fell by a few milliseconds too: 103.3 to 97.8 ms in the small project, 139.7 to 131.7 ms with 3,000
  files. The rest is the disk: 11 `fsync` calls, before and after.
- `read_file` and `list_files` did not get cheaper by themselves: about 2 ms of CPU time per call. On macOS five
  sixths of the instructions of such a step are the database's, which writes 34 pages for it, 12 of them for the search
  index.

**What stays the same.** The set of redaction rules is still compiled for the first text, and it alone decides what is
found. The guarded list blocks the same paths, compared in tests with a copy that compiles everything first, and
blocks every path if it cannot be compiled. Both looks for `/undo` read every file they read before. The same writes wait
for the disk.

**How it was counted.** The server (16 threads, Linux 6.8, x86-64) allows no hardware counters and has no `valgrind`.
The instructions were counted by stepping through the program with `ptrace`, once for each number. For the table of
parts, every 10,007th was noted with its call stack, in builds with symbols. The CPU and wall times are from the release
build at full speed.

**Not known.** The new program has not been run on macOS. There the parts were measured alone, and the guarded list costs
more, because letter case does not count: 43.0 M instructions for one list before, 3.0 M after, and 8.2 M once a path is
compared. `bench/loop-latency/short.py` compares two programs on a quiet Mac.

## What was left alone, and why

- **Most walks and starts were already right.** `find_files`, `search_code`, `symbols`, the graph
  and the engine's search take entry types from the listing. Outside the places above, the agent loop starts
  programs through `posix_spawn`.
- **`stat` where size or time is the answer.** The command snapshot, the graph cache
  (`graph.rs:557`) and the engine's index compare sizes and times. They keep one `stat` per file, which is why the
  number of `statx` calls did not fall.
- **The sandbox launcher.** Each confined command first runs `recode __jail`, which loads the whole
  45 MB program: 4.0 to 4.3 ms with `/bin/true`, against 2.3 to 2.5 ms for the same launcher code in a small
  program. A separate launcher would save about 1.8 ms per command. It would be a second program to
  sign, install and trust, so it is a decision for the maintainers.
- **The second look for `/undo` reads every file.** Opening only files whose size, times or identity changed took
  another 9 ms of CPU time off a turn in a project of 3,000 files. It was built and taken out again: a write through a
  memory mapping that stays open during the whole turn need not change any of them, and undo would miss it.
- **No persistent shell.** A shell kept open between commands would save its start, about 2 ms, and
  would carry variables, background jobs and open files from one command to the next. The sandbox cannot
  be loosened once applied, so a kept shell could not follow a change of what is allowed, and
  stopping a command by its process group would stop the shell. Loading tools into Recodeing's own process as libraries
  would run them outside the sandbox.
- **`orbd`** starts its workers with `pre_exec`, which uses `fork`
  (`orbd/runner/src/daemon.rs:536` and five more). It is not in this loop.

## What is next in line

- **The undo snapshot.** Each of the two looks reads up to 1,500 files, and both copies are in memory when the turn
  ends: most of what a large project adds to a short turn. The size is known before a file is opened, so one buffer
  that is used again could take it with one read, and the second look could compare without a copy. Every file would
  still be read. What that saves is not measured.
- **Three syncs before the first request.** The conversation, the run and your message are each synced, and then the
  request, whose sync covers them all. They could wait for it as read-only calls do.
- **The tool descriptions** are copied for every request.
- **The guarded path check** in `search_code` was the largest single cost of a search in the profile:
  every file's path is matched against every guarded pattern.

## Limits

- One machine: 4 virtual cores, Linux 6.18, ext4 on a virtual disk. Nothing was measured on macOS. The short turn was
  measured on another, named there.
- macOS still uses `fork` in the native layer, as the child there has to wait for its parent.
- Real builds, tests and model replies take far longer than anything on this page.
- Four threads help only where four cores are free.
- On this machine a `stat` costs 0.5 to 1.0 µs warm and 6 to 7 µs after the caches were dropped, a
  sync of 4 KB about 150 µs, and the start and end of `/bin/true` 1.1 ms. Slow or remote disks give other numbers.

To measure again, see [bench/loop-latency](../bench/loop-latency/README.md).

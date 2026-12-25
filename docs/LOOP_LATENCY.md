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

What still grows is copying the conversation into the request and writing it as JSON for the provider. A model takes
seconds to answer, so in one conversation this is hardly felt. It counts where many agents share a machine.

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
- **No persistent shell.** A shell kept open between commands would save its start, about 2 ms, and
  would carry variables, background jobs and open files from one command to the next. The sandbox cannot
  be loosened once applied, so a kept shell could not follow a change of what is allowed, and
  stopping a command by its process group would stop the shell. Loading tools into Recodeing's own process as libraries
  would run them outside the sandbox.
- **`orbd`** starts its workers with `pre_exec`, which uses `fork`
  (`orbd/runner/src/daemon.rs:536` and five more). It is not in this loop.

## What is next in line

- **The undo snapshot.** `crates/recode-ext/src/turn_undo.rs:96` reads and hashes the project at the start of
  each turn and again at its end: about 20 ms per turn with 3,000 small files, and it is
  held in memory meanwhile. The second pass could skip files whose size and times did not change.
- **The guarded path check** in `search_code` was the largest single cost of a search in the profile:
  every file's path is matched against every guarded pattern.

## Limits

- One machine: 4 virtual cores, Linux 6.18, ext4 on a virtual disk. Nothing was measured on macOS.
- macOS still uses `fork` in the native layer, as the child there has to wait for its parent.
- Real builds, tests and model replies take far longer than anything on this page.
- Four threads help only where four cores are free.
- On this machine a `stat` costs 0.5 to 1.0 µs warm and 6 to 7 µs after the caches were dropped, a
  sync of 4 KB about 150 µs, and the start and end of `/bin/true` 1.1 ms. Slow or remote disks give other numbers.

To measure again, see [bench/loop-latency](../bench/loop-latency/README.md).

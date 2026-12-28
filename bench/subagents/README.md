# A great many subagents

What happens to Recodeing when one session has had 1,000, 10,000 or 100,000 subagents. No model is asked: the
history is made, and the real program and page are measured on it.

```sh
cargo build --release -p recode
python3 bench/subagents/bench.py target/release/recode            # about a minute for all three
python3 bench/subagents/bench.py target/release/recode --sizes 10000 --check
```

The page is measured when `node` and Playwright are there; `--no-browser` leaves it out. Everything is in a
temporary home, and nothing of yours is read. The limits in `bench.py` are the same for every size, because a
session with 100,000 subagents may not feel different from one with 10.

## Result

On 28 December 2026, 4 processors, Linux, headless Chromium, one run:

| | 1,000 | 10,000 | 100,000 | Limit |
| --- | ---: | ---: | ---: | ---: |
| List of conversations, ms | 7 | 10 | 42 | 100 |
| Session with all reports, ms | 14 | 17 | 25 | 200 |
| Figures of a Home panel, first time, ms | 13 | 45 | 363 | 500 |
| `recode top`, ms | 10 | 34 | 259 | 300 |
| Going on in the terminal, ms | 28 | 89 | 583 | 1,500 |
| Dashboard, most memory, MiB | 54 | 87 | 248 | 250 |
| Resumed agent, most memory, MiB | 35 | 65 | **258** | 250 |
| Events written each second | 3,277 | 3,206 | 3,492 | |
| Recovery with all stranded, ms | 31 | 351 | 3,568 | 5,000 |
| Page: opening the session, ms | 469 | 466 | 459 | 1,500 |
| Page: session, longest without an answer, ms | 386 | 398 | 360 | 400 |
| Page: slowest key, ms | 17 | 18 | 16 | 100 |

## What it found

| Found | Then | Now |
| --- | --- | --- |
| Recovery after a crash went through every unfinished run once for each agent that had died | 203 ms, 10.7 s, stopped after 60 s | 31 ms, 351 ms, 3.6 s |
| Home read all runs again every five seconds for its panels | 347 ms each time with 100,000 | The answer is used again for 20 times as long as it took |
| After each turn the whole conversation is read to write its memory file, also what was compacted long ago | | Not changed. It is why the resumed agent is over its limit |

## Limits

- This is about what subagents leave behind. It does not run them: Recodeing starts 16 in a swarm and 3 helpers
  a turn, and `recode-solo` 1,024. `bench/engines` measures agents that are at work.
- The texts are short and alike, and the session was compacted once, at its end. Longer reports cost more.
- The rows of the history are written directly, because the program's own calls each wait for the disk. The
  events, and the process that is killed at work, use the program's own calls.
- Four processes write at once and wait for each other: the slowest 1% of subagents need about a third of a second
  for their writes, at every size.
- Not measured: a live stream of events to the page, macOS, and the Mac app.

# recode-solo@v1

The protocol of [`recode-solo`](../docs/SOLO.md): everything the program can do, as lines of JSON. Its own
terminal is a client of it. The table of methods is in `solo/src/engine.cpp`; `methods` returns it, and
`solo/tests/test_protocol.cpp` holds the terminal to it.

## Transport

One JSON object per line, UTF-8, in both directions, each line at most 8 MiB.

| Start it with | Clients | Ends |
| --- | --- | --- |
| `recode-solo serve --stdio` | One, on stdin and stdout | When stdin ends and the work it started is done |
| `recode-solo serve --socket PATH` | Any number, on a Unix socket | On `shutdown`, SIGINT or SIGTERM |

The socket is created with mode 0600, and a peer with another user id is closed at once. There is no
network transport; use `ssh -L` to reach a socket on another machine.

## Messages

```text
→ {"id":1,"method":"turn.send","params":{"session":"solo_…","text":"Fix the test"}}
← {"id":1,"result":{"ok":true,"steering":false}}
← {"event":"text","seq":42,"at":1798143970500,"session":"solo_…","text":"Looking"}
← {"id":2,"error":{"code":"busy","message":"a turn is running; stop it or wait for it first"}}
```

`id` is any JSON value and comes back unchanged. Requests run side by side, so answers can come in
another order. `session` may be left out while only one is open, and may be shortened to an unmistakable
beginning. Errors have a stable `code` for programs and a `message` for people.

`seq` counts every event of the process. A client that lost its connection asks `events` with the last
`seq` it saw; `gap` says that some are no longer held (the newest 512 KiB are). A client that reads too
slowly has events dropped, never answers, and is told with `{"event":"lagged","dropped":N}`.

## Methods

| Method | Parameters | What it does |
| --- | --- | --- |
| `hello` | | Protocol, version, sandbox, and which providers have a key |
| `methods` | | This table |
| `session.open` | `workspace`, `settings`, `instructions`; or `resume` with an id; or `continue` | Starts a session or goes on with one |
| `session.list` · `session.info` · `session.close` | `limit` · · | |
| `session.set` | `settings` | Changes settings; refused while a turn runs |
| `turn.send` | `text`, `now` | Starts a turn. While one runs the text reaches the model at its next round; with `now` the running request or command is cut short for it |
| `turn.cancel` · `turn.wait` · `turn.list` | | `turn.wait` answers with `status`, `text` and `receipt` when nothing runs |
| `approval.answer` | `id`, `allow`, `remember` | Answers an `approval` event |
| `rewind` | `turn`, `files` (true), `exact` (false) | Forgets the turn and all after it. `files` takes back what they did where nobody changed it since; `exact` makes the folder as it was, whoever changed it |
| `fork` | `turn` (0 = now), `folder`, `open` (true) | A new session from before that turn, in a copy of the project |
| `diff` | `from`, `to`, `path` | Between two snapshots; by default from the start of the last turn to now |
| `restore` | `snapshot`, `paths` | Puts files back |
| `snapshot` · `snapshot.prune` | · `keep` (200) | |
| `waiting` · `waiting.stop` · `waiting.add` | · `id` · `event` with `seconds`, `path`, `pr` or `run`; `note` | Background commands and wake-ups |
| `receipts` | `last` | |
| `models` | `provider` | What the provider lists now |
| `hooks` | `id`, `trust` | Lists the hooks; with `id`, trusts one or takes the trust back |
| `swarm.start` | See [below](#a-swarm) | |
| `swarm.status` · `swarm.apply` · `swarm.cancel` | `swarm`, `wait`, `members` · `swarm`, `member` · `swarm` | |
| `stats` · `events` · `shutdown` | · `since` · | |

`rewind`, `restore` and `swarm.apply` answer with `written`, `deleted`, `conflicts` (left alone, because someone
else changed them) and `safety`, the snapshot to restore to take it all back.

## Events

| Event | Members |
| --- | --- |
| `turn.start` · `steer` | `turn`, `origin` (user, wake, verify, recovery, swarm), `text` |
| `text` · `text.reset` | `text` · the reply is being asked for again; forget what was shown of it |
| `call.start` · `call.end` | `id`, `name`, `args` · `id`, `name`, `error`, `ms`, `text` (the first 4 KB) |
| `approval` · `approval.done` | `id`, `name`, `subject`, `why`, `args` · `id`, `allow` |
| `usage` | `input`, `output`, `cache_read`, `cache_write`, `cost_micro_usd`, `ms`; null when not known |
| `turn.end` · `idle` | `turn`, `status`, `receipt` · |
| `wake` · `command.end` · `check.start` · `notice` · `github` | |
| `swarm.member` · `swarm.end` | |

`status` of a turn: `done`, `submitted`, `cancelled`, `over_budget`, `round_limit`, `stuck`, `length`, `refused`,
`context_overflow`, `rate_limited`, `unreachable`, `unknown_outcome`, `blocked`, `interrupted` (by a crash), `error`.

## recode-receipt@v1

What a turn did, from what solo saw and not from what the model says. It is saved in the session's journal.

```json
{"v":"recode-receipt@v1","session":"solo_…","turn":3,"origin":"user","status":"done","ended":"…","runtime_ms":5210,
 "first_text_ms":840,"provider":"openai","model":"gpt-6-sol","requests":4,"resent":0,
 "tokens":{"known":true,"input":5120,"output":830,"cache_read":20480,"cache_write":0},"cost_micro_usd":22636,
 "files":[{"path":"src/a.c","status":"M","added":4,"removed":1}],
 "commands":[{"id":"cmd_…","command":"make test","background":false,"exit":"0","ms":3100,"output_bytes":912}],
 "tests":[{"command":"make test","passed":true,"tests_passed":41,"tests_failed":null,"ms":3100}],
 "benchmark":null,"snapshots":{"before":"s_…","after":"s_…"},
 "memory":{"rss_kib":4100,"peak_rss_kib":4412,"commands_peak_kib":61000},"github":{"pr":12,"checks":{"passed":3,"failed":0,"pending":1}}}
```

A figure nobody observed is null or marked `"known":false`, never 0. A `budget` whose total is not known to the
token, because a reply broke off before its count, has `"tokens":null` with `tokens_at_most` and
`cost_at_most_micro_usd` beside it. The limits are held against those.

## A swarm

| Member | Meaning |
| --- | --- |
| `mode` | `race`: all do `task`, one result is chosen. `split`: one agent for each of `tasks`, results are joined |
| `agents` (4), `approaches` | Up to 1,024 racers, and hints handed out to them in turn |
| `checks` | Commands that must all pass on a fresh copy with the result in it. A race of more than one needs them |
| `protect` | Globs put back to the original before judging, such as the tests |
| `bench`, `bench_runs` (3), `bench_goal` (`min`) | The last number the command prints; the median decides among results that pass |
| `research`, `knowledge` | A question one read-only agent answers first, and text, both given to all |
| `settings`, `budget` | Of each agent, and of all together |
| `concurrency`, `keep` | Agents alive at once (all), and whether their copies are kept |

Members run commands without asking. The person's rules and hooks hold for them as for any session, and what
a rule would ask about is refused, since nobody is there to answer. With the sandbox turned off
(`"booth":false`) a swarm starts only if `gate` is `free` as well, else it fails with `no_sandbox`.

## Compatibility

Within v1, methods, members, events and status words may be added; clients ignore what they do not know.
None changes its meaning or goes away.

## Limits

- Answers and events carry text as it is shown, with recognised credentials taken out; they are not a
  record. The session's journal is.
- `turn.wait` has no time limit of its own.
- Events of all sessions go to all clients. Filter by `session`.

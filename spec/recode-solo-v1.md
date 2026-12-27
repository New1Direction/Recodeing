# recode-solo@v1

The protocol of [`recode-solo`](../docs/SOLO.md): everything the program can do, as lines of JSON. Its own
terminal is a client of it. The table of methods is in `solo/src/engine.cpp`; `methods` returns it, and
`solo/tests/test_protocol.cpp` holds the terminal to it.

## Transport

One JSON object per line, UTF-8, in both directions. A line to Solo is at most 25 MiB, which holds a message of
4 MiB, the most there can be, however it is escaped. A longer line is answered with `too_large` and skipped, with
`id` null unless the id stands among the first members, before anything large. Lines from Solo have no fixed limit.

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
beginning. Errors have a stable `code` for programs and a `message` for people. A line that is not JSON in UTF-8 is
answered with `bad_json`, and with `id` null where the id cannot be read. A request in which an object, at any depth,
has two members of one name is refused with `repeated_name`, since programs differ in which of the two they take.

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
| `turn.send` | `text`, `now` | Starts a turn. While one runs the text reaches the model at its next round; with `now` the running request or command is cut short for it. `ok` says that the message is saved: if the program is killed before the model has it, the next one that opens the session hands it over once. A message that cannot be saved is an error and goes nowhere |
| `turn.cancel` · `turn.wait` · `turn.list` | | `turn.cancel` also drops the messages that were not read yet; `queued` in `session.info` counts them. `turn.wait` answers with `status`, `text` and `receipt` when nothing runs. When the last message began no turn, `receipt` is null: a hook stopped it (`blocked`), it was cut short before that (`cancelled`), or the turn could not be put on record (`error`; the message then waits for your next one) |
| `approval.answer` | `id`, `allow`, `remember` | Answers an `approval` event |
| `rewind` | `turn`, `files` (true), `exact` (false) | Forgets the turn and all after it. `files` takes back what they did where nobody changed it since; `exact` makes the folder as it was, whoever changed it |
| `fork` | `turn` (0 = now), `folder`, `open` (true) | A new session from before that turn, in a copy of the project. Its `budget` starts from what this one has used |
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
else changed them, may have after a crash, or because a snapshot could not record what is there now) and `safety`,
the snapshot to restore to take it all back. A `rewind` that the end of the program cut off is finished when the
session is opened again. A `notice` says so and names what was left alone.

## Events

Each has `event`, `seq` and `at` (milliseconds since 1970), and all but those of a swarm have `session`.

| Event | Always has | Sometimes | What it says |
| --- | --- | --- | --- |
| `turn.start` | `turn`, `origin`, `text` | | A turn began. `origin` is user, wake, verify, recovery, swarm, hook or guard |
| `steer` | `origin`, `text` | | A message reached the model in a turn that had already begun |
| `text` | `text` | | The next piece of the reply |
| `text.reset` | | | The reply is being asked for again; forget what was shown of it |
| `call.start` | `id`, `name`, `args` | | A tool runs. `args` is `{}` when they are 20,000 bytes or more. No object in it has two members of one name; see below |
| `call.end` | `id`, `name`, `error`, `ms`, `text` | | It ended. `error` is true or false, `text` the first 4 KB |
| `approval` | `id`, `name`, `subject`, `why`, `args` | | Somebody has to answer with `approval.answer` |
| `approval.done` | `id`, `allow` | | Somebody did, or the turn was stopped |
| `usage` | `input`, `output`, `cache_read`, `cache_write`, `cost_micro_usd`, `ms` | | What one request used; null when not known |
| `check.start` | `command` | | A verify command runs |
| `turn.end` | `turn`, `status`, `receipt` | | The turn is over |
| `idle` | | | Nothing runs any more |
| `wake` | `id`, `kind`, `text` | | Something the session waited for came |
| `command.end` | `id`, `command`, `exit`, `ms` | | A background command ended |
| `notice` | `text` | | Something a person should know |
| `github` | `github` | | The pull request changed; the same object as in a receipt |
| `swarm.member` | `swarm`, `member`, `status`, `live` | `error` | One agent of a swarm changed its state; `live` is how many are at work |
| `swarm.notice` | `swarm`, `text` | | Something a person should know that comes from no session; `swarm` is its id |
| `swarm.end` | `swarm` | | The swarm is over; the object that `swarm.status` gives |

The `args` of `call.start` and `approval`, the `tool_input` of a hook, and what the tool gets are one and the same
text. Where the model wrote no JSON object, they are `{"invalid_json":"…"}` with what it wrote. Where it named
something twice, at any depth and also in another case, they are `{"repeated_name":"…","invalid_json":"…"}`. Such a
call is not run and no hook is asked: its `call.end` has `error` true.

`solo/tests/spec.py` compares every event that the end-to-end tests see with this table.

`status` of a turn: `done`, `submitted`, `cancelled`, `over_budget`, `round_limit`, `stuck`, `length`, `refused`,
`context_overflow`, `rate_limited`, `unreachable`, `unknown_outcome`, `blocked`, `interrupted` (by a crash),
`withheld` (three replies of the turn had what looks like a credential in a call), `error`.

## recode-receipt@v1

What a turn did, from what solo saw and not from what the model says. It is saved in the session's journal.

```json
{"v":"recode-receipt@v1","session":"solo_…","turn":3,"origin":"user","status":"done","ended":"…","runtime_ms":5210,
 "first_text_ms":840,"provider":"openai","model":"gpt-6-sol","requests":4,"resent":0,
 "tokens":{"known":true,"input":5120,"output":830,"cache_read":20480,"cache_write":0},"cost_micro_usd":22636,
 "files":[{"path":"src/a.c","status":"M","added":4,"removed":1}],
 "commands":[{"id":"cmd_…","command":"make test","background":false,"exit":"0","ms":3100,"output_bytes":912}],
 "tests":[{"command":"make test","passed":true,"tests_passed":41,"tests_failed":null,"ms":3100}],
 "benchmark":{"command":"make bench","value":12.5},"snapshots":{"before":"s_…","after":"s_…"},
 "memory":{"rss_kib":4100,"peak_rss_kib":4412,"commands_peak_kib":61000},
 "github":{"pr":12,"url":"https://github.com/…","state":"OPEN","draft":false,"review":"",
           "checks":{"passed":2,"failed":1,"pending":1,"failing":["lint"]}}}
```

The `status` of a file is `A` (new), `M` (changed), `D` (deleted), or `U`: a snapshot recorded it before the turn and
could not after it, because it is ignored now, over 64 MB or cannot be read. Its `added` and `removed`
are then null.

`error` says why a turn failed and is left out otherwise, and so is `github` without a pull request. `benchmark` is
null without a `bench` command, else `{"command":…,"value":…}`. A command in the background has no `exit`, `ms` or
`output_bytes` yet; `command.end` gives them. `exit` is the exit code, or words where that says nothing about the
command: `cancelled`, `timed out after 120000 ms`, `killed by signal 9`.

A figure nobody observed is null or marked `"known":false`, never 0. A `budget` whose total is not known to the
token, because a reply broke off before its count or the program was killed while it waited for one, has
`"tokens":null` with `tokens_at_most` and `cost_at_most_micro_usd` beside it. The limits are held against those.
Where `cost_at_most_micro_usd` is null as well, the model had no known price, and a session with a spend ceiling
sends nothing more.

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

A `UserPromptSubmit` hook sees all that the person wrote for the swarm before `swarm.start` answers; when it says no,
the error is `blocked` and there is no swarm. Members run commands without asking. The person's rules hold for them
as for any session, and so do the hooks in the configuration folder, not those of the project. What a rule or a hook
would ask about is refused, since nobody is there to answer. With the sandbox turned off
(`"booth":false`) a swarm starts only if `gate` is `free` as well, else it fails with `no_sandbox`.

## Compatibility

Within v1, methods, members, events and status words may be added; clients ignore what they do not know.
None changes its meaning or goes away.
`scripts/released_names.py` fails when a method, event or member that a release had is no longer in this specification.

## Limits

- Answers and events carry text as it is shown, with recognised credentials taken out; they are not a
  record. The session's journal is.
- `turn.wait` has no time limit of its own.
- Events of all sessions go to all clients. Filter by `session`.

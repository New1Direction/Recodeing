# recode-trace@v1

The **recording** of a conversation: what an agent did and when, written down while it works. The
[Thread Debugger](../docs/DEBUGGER.md) reads it. The database of conversations (the journal) has what was said and done.
The recording has what the journal has no place for: when a reply began to arrive, how long a question waited for its
answer, what each helper did, which messages a request carried, and what was in the project's files after each call.

The types and the only writer live in `crates/recode-debugger/src/trace.rs` and `trace/what.rs`. A test there reads the
examples of this document.

## Where it is

In Recodeing's data folder, in the folder of the conversation, `takes/<take>/`. That folder and its files can be read by
their owner alone.

| File | What is in it |
| --- | --- |
| `trace.jsonl` | One event a line |
| `bodies.jsonl` | Texts that are saved nowhere else: the instructions and the tool list of requests, and what helpers were told and answered |
| `contents` | What was in the project's files, one version after another |
| `index.db` | An index made from the recording and the journal. It is a cache and not part of this format: it can be deleted at any time |

A recording can be deleted while nobody holds it. Who does that holds `trace.jsonl` itself, empties it first, and removes it after the other
files, so that nobody goes on with a recording whose texts are gone. Who opens a recording has to look, once it is held, whether the file still has its
name, and otherwise opens it again. The time of `trace.jsonl` says when it was last written into or looked at. `.room`, beside the folders of the
conversations, says by its time when somebody last looked how much room they take.

Only a saved conversation has a recording, and none is made when `debugger.record` is `false`.

## Conventions

- Each line is one JSON value, UTF-8, ended by `\n`. A line that does not end is one that a process was still writing, or
  that was cut off when it was killed.
- The first line is `{"v": "recode-trace@v1", "take": <the conversation>, "made": <when>}`. A file with another `v` is
  neither read nor written.
- Every other line is one event: `[time, actor, what]`.
- **Time** is a whole number of microseconds since the Unix epoch. It comes from the clock when the process began and
  counts on evenly from there. In one process no line is earlier than the one before it.
- **Actor** is `0` for the agent of the conversation. Each helper has a number of its own that is never used again in the file.
- **What** is an object with one field, whose name is the kind of event. Two kinds have nothing to say and are only a text:
  `"paused"` and `"resumed"`. So is `"full"`.
- *optional* fields are left out when nothing is known or nothing is to be said. Unknown is never written as `0`.
- A reader passes over a kind of event that it does not know, and over a line without a meaning. It says how many there were, in their place among the
  events. Any of them can have said what changed in the files, so from there to the end of the turn no step's files are known exactly. The same is true
  after `lost` and `full`.
- A line that is the same as the one before it counts once.

Three texts name things, and name the same thing in every line about it:

| Id | Form |
| --- | --- |
| A turn | `run_…`, as in the journal |
| A request | `<run>.<step>`, or `<run>.<step>@<actor>` for one that a helper sent |
| A call | `<run>/<id of the call>`, or `<run>/<id of the call>@<actor>` |

A **digest** is the SHA-256 of the bytes, in hexadecimal.

## Events

### A process and its turns

| Kind | Fields | When |
| --- | --- | --- |
| `open` | `pid`, `app`: the version of Recodeing, `root`: the project | A process begins to record |
| `turn` | `run`, `message` (optional): the person's message, `label` | A turn begins |
| `turn_end` | `run`, `state`, `code` (optional) | It ended |
| `message` | `id`, `kind`, `label` | A message came in the middle of a turn, from the person, a helper or Recodeing. Of the agent there is one when its answer broke off: what it had said until then, of the kind `normal`, and the saved conversation has who said it |
| `cut` | `how`: `compacted` or `edited`, `before`, `after` (both optional): tokens | Older parts of the conversation were left out or made shorter |
| `paused`, `resumed` | nothing | The person had the agent wait |

`state` is `done`, `failed`, `refused`: it did not begin, `stopped`, or `unknown`: nobody knows what it did.

### Requests to a model

| Kind | Fields | When |
| --- | --- | --- |
| `request` | see below | A request leaves |
| `first_token` | `id` | Its reply begins to arrive |
| `reply` | `id`, `usage`, `cost`, `stop`, `message` (optional), `label` (optional) | The reply is whole |
| `request_failed` | `id`, `code`, `cost` | There is no whole reply |

`usage` is what the provider reported, with the names of `recode_core::Usage`; what it did not report is not in it. `cost` is
in millionths of a dollar **by the price list**, since no provider says what a request cost. `null` means that nobody knows it.

The fields of `request`:

| Field | Meaning |
| --- | --- |
| `id`, `run`, `step` | `step` counts from 1 in each run |
| `model` | As `connection/model` |
| `hash` | The hash of the request that the journal has as well |
| `rest` | The request without its messages. `digest` is always there. `system`, `parts`, `tools` and `settings` are left out when this actor's last request had the same |
| `same` | How many messages it has at its start in common with this actor's last request |
| `added` | The messages after those, each `[digest, id, bytes, sort]` or `[digest, id, bytes, sort, where]` |
| `window` (optional) | How many tokens the model can take in |
| `most` (optional) | How many tokens the request can count as at most. A spending limit is held against that before it is sent |

`sort` is `you`, `reply`, `results`, `summary`, `guidance`, `note`, `added` or `report`. `system` and `tools` are a **kept text**:
`[digest, bytes]` or `[digest, bytes, where]`. `where` is the first byte in `bodies.jsonl`. It is missing when the text could not
be kept, and for a message that the journal has.

What a model thought is not in the recording.

### Calls

| Kind | Fields | When |
| --- | --- | --- |
| `tool` | `id`, `request`: whose reply asks for it, `name`, `label`, `effect`, `input`: a digest | The model asked for a tool |
| `asked` | `id`, `about` | Somebody has to say yes to it first |
| `answered` | `id`, `yes`, `by`: `person`, or `no_answer` when nobody was there | They did, or did not |
| `command` | `id`, `place`, `about` (optional), `since`, `at`, `exit`, `cpu_us`, `peak` (all four optional) | A process of the call ended |
| `tool_end` | `id`, `state`, `code`, `bytes`, `cut`, `since`, `at` (all optional but the first two) | The call ended |

`effect` is `read_only`, `idempotent_effect` or `non_idempotent_effect`, as in the journal. `place` is `sandbox`, `online`: in
the sandbox with the network, or `outside`. `cpu_us` is processor time in microseconds and `peak` the most memory in bytes, of
the process and what it waited for. `since` and `at` say when it really began and ended, where the line came later. `bytes`
is how much the model was shown, and `cut` that this was only a part.

### Helpers

| Kind | Fields | When |
| --- | --- | --- |
| `helper` | `call`: which asked for it, `kind`, `model`, `label` | A helper begins. The line has the helper's own number as its actor |
| `helper_end` | `state`, `code` (optional) | It ended |

### The project's files

| Kind | Fields | When |
| --- | --- | --- |
| `start` | `run`, `commit`, `trees`, `files`, `doubt`, `more` (all optional but the first) | Before a turn changes anything |
| `files` | `run`, `after`: the call, `commit`, `changed`, `doubt` (all optional but the first) | After each call that may change files, also when nothing differs. Without `after` at the end of a turn, and after a check that Recodeing ran by itself |

- `commit` is the commit that is checked out. In `files` it is only there when that is another one now.
- `trees` are pairs of a folder with a `/` at its end, or `""` for the whole project, and what Git calls the tree whose files
  are there. `files` comes before them: lists of files as JSON among the contents, each `[path, held, bits]`.
- `doubt` names folders of which nobody knows what is in them. `more` is how many files there are that are not told.
- `changed` has `[path, held before, held now, bits before, bits now]` for each file that differs from the look before.

**Held** says what was in a file:

| Form | Meaning |
| --- | --- |
| `[digest, bytes, where]` | There is a copy. `where` is the first byte of its version in `contents` |
| a text | Git has it, under this id |
| `{"why", "bytes", "time", "shown"}` | Nobody has it. `why` is `private`, `secret`, `large`, `many` or `unread`. `bytes` and `time`, in nanoseconds, tell whether one that is there is still the same. `shown` is a copy without the credentials in it, for reading only |
| `null` | There was no such file |

A link has the bits `0o120000` as well, and where it leads is what is in it.

### What is missing

| Kind | Fields | When |
| --- | --- | --- |
| `lost` | `count` | So many events before this one could not be written, as on a full disk |
| `full` | nothing | The file has 512 MiB. Nothing more is recorded |

## An example

One request, a call that it asked for, and the end of the turn. The first line of the file is left out here.

```json
[1798700157873994,0,{"open":{"pid":2224,"app":"1.36.0","root":"/work/app"}}]
[1798700157884968,0,{"turn":{"run":"run_01mb5e4jxf","message":"msg_01mb5e4jxt","label":"Why is the total wrong?"}}]
[1798700157908661,0,{"start":{"run":"run_01mb5e4jxf","commit":"478779c6bd28aece3c8934602b02986eeaeffd2d","trees":[["","19b849dff7867c448ed09bfe4b80db940854e793"]]}}]
[1798700157916944,0,{"request":{"id":"run_01mb5e4jxf.1","run":"run_01mb5e4jxf","step":1,"model":"anthropic/claude-sonnet-5-6","hash":"b67dc2adea8ba450693fd44ff305bbc0b1a6c7bb75c8c63ffe9824ad68b8f715","rest":{"digest":"54d915b91149ed68abb36bd3717c754d99e837da14144ebff50eaf2bb03d1a22","system":["eed3af35c13fc00da9157fd92acf1abf24e823e3d681afa5dd1dbf06ffa84085",2327,0],"parts":["core","project_root"],"tools":["e48faae6b3aad752648b2ce4607098469224a0ae0fb503351a4943c3e5f16b93",24933,2328],"settings":{"max_output_tokens":8192}},"same":0,"added":[["0d06edf1cf6202505e250e3fd269cb5c823f6e9893f724e9aa509ba07de7bbf2","msg_01mb5e4jxt",218,"you"]],"window":1000000,"most":35000}}]
[1798700157935390,0,{"first_token":{"id":"run_01mb5e4jxf.1"}}]
[1798700157937535,0,{"reply":{"id":"run_01mb5e4jxf.1","usage":{"input":12,"output":7,"cache_read":7281},"cost":2844,"stop":"tool_use","message":"msg_01mb5e4jzg","label":"I round once, at the end."}}]
[1798700157949876,0,{"tool":{"id":"run_01mb5e4jxf/toolu_1","request":"run_01mb5e4jxf.1","name":"execute_command","label":"sed -i '' s/floor/round/ src/cart.mjs && node --test","effect":"non_idempotent_effect","input":"0dc8450f37ce5f0a7bd0c75e7b483655b0494778703970aca562da1a4230a89f"}}]
[1798700157950012,0,{"asked":{"id":"run_01mb5e4jxf/toolu_1","about":"sed -i '' s/floor/round/ src/cart.mjs && node --test"}}]
[1798700159120418,0,{"answered":{"id":"run_01mb5e4jxf/toolu_1","yes":true,"by":"person"}}]
[1798700159294503,0,{"command":{"id":"run_01mb5e4jxf/toolu_1","place":"sandbox","since":1798700159126309,"at":1798700159289591,"exit":1,"cpu_us":134578,"peak":53870592}}]
[1798700159295101,0,{"tool_end":{"id":"run_01mb5e4jxf/toolu_1","state":"failed","code":"exit_1","bytes":432}}]
[1798700159304041,0,{"files":{"run":"run_01mb5e4jxf","after":"run_01mb5e4jxf/toolu_1","changed":[["src/cart.mjs",["cb7586092c7465c3af4ae556da0b4b74d0e5fbbfc8053af70fcca66c51cf68a1",390,0],["d485a7cea158dab4e0098a131511af064f31600f0cd9962a236e5ede61caf710",426,464],420,420]]}}]
[1798700159374758,0,{"turn_end":{"run":"run_01mb5e4jxf","state":"stopped","code":"request_limit"}}]
```

## `bodies.jsonl`

Texts one after another, each ended by `\n` that is not counted. Nothing in the file says where a text begins: the recording
does. Whoever reads one computes its digest, and takes it as not there when that is another one.

## `contents`

Versions one after another. Each is a line of JSON, then its bytes, then `\n`.

| Line | Bytes |
| --- | --- |
| `[digest, length]` | The whole version |
| `[digest, length, where, before, after]` | Only the part that differs from the version at `where`, which has the first `before` and the last `after` bytes in common with this one |

A version needs at most 24 others.

## Limits

- Nothing is forced to the disk. A power cut can take the last lines. The journal still has the calls.
- One process records a conversation at a time. While another one has the file, a turn is not recorded.
- Two processes that record one after the other can be apart by as much as the clock was set meanwhile.
- A text of more than 8 MiB and a file of more than 16 MiB are not kept. `bodies.jsonl` ends at 512 MiB and `contents` at 2 GiB.
- Texts and labels were checked for recognized credentials as a request is before it is sent. Copies of files were checked
  too, and one with something like a credential in it is only told by its size and time, or by its id where Git has it. Neither
  check finds every secret.
- It is not signed and proves nothing to anybody else: whoever owns the files can change them.

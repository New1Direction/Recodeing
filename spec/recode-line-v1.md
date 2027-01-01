# recode-line@v1

**Line out** is the machine-readable side of one-shot mode (`recode -x`). The agent writes one
JSON object per line on stdout that says what it is doing. With **line in** it also reads one JSON
object per line on stdin: user messages, a cut, answers to questions.

The four basic output messages (`system`/`init`, `assistant`, `user`, `result`) have the same
shape as the stream-json format of Claude Code, which Amp also writes. A program that reads that
format can read this one. Everything that format has no word for is a `system` message with its
own `subtype`, and is marked **ext** below. No third-party reader has been tested against it.

**CLI implementation limits:** This document describes the line format and its intended controls.
The current CLI implements a subset; see [JSON output for scripts](../docs/REFERENCE.md#json-output-for-scripts)
for its supported modes, queue limits and cancellation behavior.

The Rust types and the encoder live in `crates/recode-line`. Its golden files
(`crates/recode-line/tests/golden/*.jsonl`) are complete example streams.

## Conventions

- Each line is one JSON object, UTF-8, ended by `\n`. No line holds a raw line break of any kind:
  besides the ones JSON always escapes, U+0085, U+2028 and U+2029 are written as `\u` escapes.
- The order of keys in an object means nothing.
- Types below are JSON types. `integer` is a whole number from 0 up.
- **`T or null`**: the field is always there. `null` means the value is unknown. A token count
  or a cost that was not observed is `null`. It is never `0`.
- **optional**: the field is left out when it does not apply.
- **ext**: not part of the common format. A reader of the common format ignores it.

Three switches change what is written. Their command-line spelling is in `recode --help`.

| Switch | Default | Effect |
| --- | --- | --- |
| thinking | off | `thinking` blocks are written in `assistant` lines. With partial messages on, thinking deltas too. |
| partial messages | off | `stream_event` lines are written while a reply arrives. |
| inline media | off | Image and document bytes are written. Off: a placeholder with the media type and size. |

## Output

### Fields every line has

| Field | Type | Meaning |
| --- | --- | --- |
| `type` | string | `system`, `assistant`, `user`, `stream_event` or `result`. |
| `session_id` | string or null | The take id (`tk_` and 26 characters). `null` when no take exists, including unsaved runs and failures before a take is opened. |
| `parent_tool_use_id` | string or null | On every line except `init` and `result`. `null` for the main agent. Inside an overdub: the `id` of the `tool_use` that started it. See [Nested work](#nested-work). |

An in-memory run can complete successfully without a take. Its `session_id` is `null`; readers
must use the `result` line, rather than the session ID, to determine whether the run succeeded.

### `system` / `init`

The first line.

| Field | Type | Meaning |
| --- | --- | --- |
| `subtype` | string | `init` |
| `protocol` | string | `recode-line@v1`. Only `init` has this field. |
| `session_id` | string or null | The take id. |
| `cwd` | string or null | The working directory. |
| `model` | string or null | The take's model, as `connection/model`. |
| `tools` | array of string | Names of the tools offered to the model. MCP tools are `mcp__<server>__<tool>`. |
| `mcp_servers` | array of object | `{"name": string, "status": string}`. Status is `connected`, `connecting`, `failed`, `awaiting-approval`, `disabled`, `awaiting-trust`, `needs-login`, or `stopped`. Readers must accept other statuses. |
| `gain` | string or null | **ext** `clean`, `warm`, `hot` or `overdrive`. |
| `title` | string or null | **ext** The take's title, if it has one. |
| `resumed` | boolean | **ext** `true` when an earlier take was reopened. |
| `version` | string | **ext** Version of the program that wrote the stream. |

```json
{"type":"system","subtype":"init","protocol":"recode-line@v1","session_id":"tk_01k742sg00040g2081040g2081","cwd":"/work/app","model":"mock/studio-1","tools":["read_file","search_code","mcp__docs__lookup"],"mcp_servers":[{"name":"docs","status":"connected"}],"gain":"warm","title":null,"resumed":false,"version":"0.1.0"}
```

The CLI reports only servers explicitly selected for the conversation. Their status and the
tool names are snapshots taken as output begins, not a live health check; a server or its tools
can change immediately afterward. A server that fails selection or startup stops the CLI before
this stream is initialized. Server names are redacted for recognized credential patterns, which
may leave other sensitive text.

### `user`

Two things are written as `user` lines, as in the common format.

**A user message** that entered the conversation. It is written when the agent accepts it, which
for a lined-up message is when its turn starts, not when it was sent.

**The result of one tool call.** One line per call, written when the call finishes, so results of
parallel calls come in the order they finish.

| Field | Type | Meaning |
| --- | --- | --- |
| `message.role` | string | `user` |
| `message.id` | string, optional | The message id (`msg_...`). On user messages only. |
| `message.content` | array of block | One `text` block for a user message. One `tool_result` block for a tool result. |
| `delivery` | string, optional | **ext** `punch_in` or `line_up`. On user messages only. |
| `tool` | object, optional | **ext** On tool results only. See below. |

`tool`:

| Field | Type | Meaning |
| --- | --- | --- |
| `name` | string | The tool's name. |
| `duration_ms` | integer | How long the call took. |
| `data` | any, optional | Small facts from the tool: an exit code, bytes written. |
| `display` | object, optional | A richer view of the result. `kind` is `diff`, `command`, `matches`, `overdub` or `markdown`; readers must accept others. |

```json
{"type":"user","message":{"id":"msg_01k742sg01040g2081040g2081","role":"user","content":[{"type":"text","text":"Where is the retry limit set?"}]},"delivery":"line_up","parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
```

```json
{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"c1","content":"test result: FAILED. 40 passed; 2 failed","is_error":true}]},"tool":{"name":"execute_command","duration_ms":6120,"data":{"exit_code":101},"display":{"kind":"command","command":"cargo test","exit_code":101,"timed_out":false}},"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
```

Images a user sent are not echoed: the line holds the message's text only.

### `assistant`

One whole reply from the model. There is one `assistant` line per model request, written when the
reply is complete and stored.

| Field | Type | Meaning |
| --- | --- | --- |
| `message.id` | string | The message id (`msg_...`). |
| `message.type` | string | `message` |
| `message.role` | string | `assistant` |
| `message.model` | string or null | The model id that answered, as the provider reported it. |
| `message.content` | array of block | `text`, `thinking` and `tool_use` blocks, in the order the model wrote them. |
| `message.stop_reason` | string or null | See the table below. |
| `message.refusal` | object, optional | **ext** `{"category": string or null, "explanation": string or null}`. Only with `stop_reason` `refusal`, when the provider said more. |
| `message.usage` | usage or null | Tokens of the request that produced this message. |

| `stop_reason` | Meaning |
| --- | --- |
| `end_turn` | The model finished its reply. |
| `tool_use` | The model wants tools run. |
| `max_tokens` | The output limit was hit. Tool calls in the message were not run. |
| `pause_turn` | A tool loop on the provider's side paused. |
| `refusal` | The provider declined. |
| `cancelled` | **ext** The request was cut from our side. |
| anything else | A reason the provider gave that this version does not know. |

```json
{"type":"assistant","message":{"id":"msg_01k742sg02081040g2081040g2","type":"message","role":"assistant","model":"studio-1","content":[{"type":"text","text":"I'll look in two places."},{"type":"tool_use","id":"c1","name":"search_code","input":{"pattern":"MAX_RETRIES"}},{"type":"tool_use","id":"c2","name":"read_file","input":{"path":"src/retry.rs"}}],"stop_reason":"tool_use","usage":{"input_tokens":1500,"output_tokens":60,"cache_read_input_tokens":null,"cache_creation_input_tokens":null,"reasoning_tokens":null}},"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
```

### Content blocks

| `type` | Fields | Where |
| --- | --- | --- |
| `text` | `text`: string | Everywhere. |
| `thinking` | `thinking`: string | `assistant`, only with the thinking switch on. An empty string means the model reasoned and the provider hid the text. |
| `tool_use` | `id`: string, `name`: string, `input`: object | `assistant`. |
| `tool_result` | `tool_use_id`: string, `content`: string or array of block, `is_error`: boolean | `user`. `content` is a string when the tool returned only text (parts joined by `\n`), and an array of `text` and `image` blocks when it returned an image. |
| `image` | `source`: source | Inside `tool_result`. |
| `document` | `source`: source, `name`: string, optional | Rare. |
| `opaque` | `family`: string, `raw_type`: string, optional | **ext** A provider-specific block this version does not model, such as the result of a tool the provider ran itself. Its content is not written. |

A `source` is one of:

| `type` | Fields | Meaning |
| --- | --- | --- |
| `base64` | `media_type`: string, `data`: string | Standard base64. Written only with the inline media switch on. |
| `url` | `url`: string | An address. A `data:` address holds the bytes themselves, so it is written only with the inline media switch on; otherwise it becomes `omitted`. |
| `omitted` | `media_type`: string, `bytes`: integer | **ext** The bytes were left out. `bytes` is the size of the decoded data. |

```json
{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"c4","content":[{"type":"text","text":"A terminal showing one failing test."},{"type":"image","source":{"type":"omitted","media_type":"image/png","bytes":16}}],"is_error":false}]},"tool":{"name":"inspect_media","duration_ms":640},"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
```

### Usage

The five original fields are always written. The optional breakdown appears only when complete.

| Field | Type | Meaning |
| --- | --- | --- |
| `input_tokens` | integer or null | Input tokens billed at the normal rate: not read from the cache, not written to it. |
| `output_tokens` | integer or null | |
| `cache_read_input_tokens` | integer or null | |
| `cache_creation_input_tokens` | integer or null | Total writes at all lifetimes. |
| `cache_creation` | optional object | **ext** `ephemeral_5m_input_tokens` and `ephemeral_1h_input_tokens` are integer parts of that total. Count them only once. |
| `reasoning_tokens` | integer or null | **ext** Where the provider reports them apart from output. |

**Limits.** Earlier records can lack the breakdown. It cannot be reconstructed from the total.
Claude's list-price estimate is unknown for positive writes without a complete split.

### `stream_event`

Written only with partial messages on. A `stream_event` carries a piece of the reply the model is
writing. The `event` object uses the names of the Anthropic Messages stream.

| `event.type` | Fields | Meaning |
| --- | --- | --- |
| `message_start` | `message`: `{"type":"message","role":"assistant","content":[],"stop_reason":null}` | The first piece of a reply arrived. |
| `content_block_start` | `index`: integer, `content_block`: block | A block began. The block is empty: `text` is `""`, `thinking` is `""`, a `tool_use` has its `id` and `name` and `input` is `{}`. |
| `content_block_delta` | `index`: integer, `delta`: `{"type":"text_delta","text":string}` or `{"type":"thinking_delta","thinking":string}` | More of that block. |
| `content_block_stop` | `index`: integer | That block is complete. |
| `message_stop` | | The reply is complete. The `assistant` line with the whole message is the next line for this agent. |

```json
{"type":"stream_event","event":{"type":"message_start","message":{"type":"message","role":"assistant","content":[],"stop_reason":null}},"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}},"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Reading "}},"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
{"type":"stream_event","event":{"type":"content_block_stop","index":0},"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"c1","name":"read_file","input":{}}},"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
{"type":"stream_event","event":{"type":"content_block_stop","index":1},"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
{"type":"stream_event","event":{"type":"message_stop"},"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
```

Rules:

- Partial messages add lines. They never change or remove any other line.
- Deltas are a preview. The `assistant` line is the message; build nothing from deltas that you
  can read from it.
- `index` counts blocks in the order they began. It usually equals the block's position in the
  `assistant` line's `content`, but that is not promised.
- Tool input is not streamed. A `tool_use` block starts and stops with an empty `input`.
- A reply that is never completed (the request failed, or the turn was cut) has no
  `message_stop` and no `assistant` line. The line that ends the turn carries what was written so
  far as `unfinished_text`.
- A reply can start over, for example after its connection dropped. Then another `message_start`
  follows without a `message_stop` before it. The pieces before it are not part of the reply, and
  `index` counts from 0 again.
- A reply that arrives in one piece has no `stream_event` lines at all.

### `result`

The last line. Exactly one, on success and on failure.

| Field | Type | Meaning |
| --- | --- | --- |
| `subtype` | string | See the table below. |
| `is_error` | boolean | `false` exactly when `subtype` is `success`. |
| `duration_ms` | integer | Wall-clock time of the run. |
| `num_turns` | integer | Model requests the main agent started. Requests inside overdubs are not counted. |
| `result` | string or null | Text of the last `assistant` line of the last turn. `null` when that turn produced none. On an error this is the last complete reply, which may be from before the failure. |
| `error` | string, optional | What went wrong, in words. Present exactly when `is_error` is `true`. |
| `error_code` | string, optional | **ext** A stable code for `error`. Present with `error`. |
| `retryable` | boolean, optional | **ext** Whether running the same thing again could work with nothing changed. Present with `error`. |
| `stop_reason` | string or null | **ext** Stop reason of the last turn. `null` when no turn ended, or the last one failed. |
| `usage` | usage or null | The running total from the last `meter` line of the main agent. `null` when there was none or every total field is unknown. |
| `total_cost_usd` | number or null | Cost in US dollars, from the same `meter` line. `null` when unknown. |
| `total_cost_micro_usd` | integer or null | **ext** The same cost in millionths of a dollar, exact. |
| `permission_denials` | array of object | Tool calls the gate blocked, oldest first: `{"tool_name": string or null, "tool_use_id": string, "code": string, "message": string, "by": string, "parent_tool_use_id": string or null}`. |
| `session_id` | string or null | The take id. |

| `subtype` | Exit code | When |
| --- | --- | --- |
| `success` | 0 | The last turn ended on its own, or no turn was asked for. |
| `error_during_execution` | 1 | The agent reported a failure (`error_code` is the agent's), the run ended while a turn was in progress (`error_code` `turn_incomplete`), or a serialized output line exceeded `init.max_line_bytes` (`error_code` `output_too_large`). |
| `error_max_turns` | 1 | The limit on model requests in one turn was reached (`error_code` `max_steps` or `max_turns`). |
| `error_cancelled` | 1 | **ext** The last turn was cut (`error_code` `cancelled`). The agent may report a cut as a turn that finished with the stop reason `cancelled` or as a failure with the code `cancelled`; both give this subtype. |
| `error_max_tokens` | 1 | **ext** The model hit its output limit, so the last reply is incomplete (`error_code` `max_tokens`). |
| `error_refusal` | 1 | **ext** The provider declined to answer (`error_code` `refusal`). `error` is the provider's explanation when it gave one. |
| `error_configuration` | 2 | **ext** Settings, credentials or arguments are wrong. `error_code` is one of `usage_error`, `config_error`, `invalid_settings`, `no_home`, `bad_model_ref`, `no_credentials`, `auth_failed`, `unknown_model`, `routing_error`. |

The result describes the main agent's **last** turn. When several messages were sent and an
earlier turn failed, that failure is in the stream as a `turn_failed` line, not in the result.

A turn that failed stays failed. If the stream holds a `turn_failed` line and then a
`turn_finished` line for the same turn (an agent may report both), the result is the failure.
Only a new turn clears it.

`success` means the agent reported the last turn as finished and not cut, refused or out of
output. It does not mean the work is right. Check `stop_reason` too: a turn can finish with
`tool_use`, `pause_turn` or a reason this version does not know, and still count as `success`.

```json
{"type":"result","subtype":"success","is_error":false,"duration_ms":5210,"num_turns":2,"result":"The limit is `MAX_RETRIES = 3` in src/retry.rs.","stop_reason":"end_turn","usage":{"input_tokens":3400,"output_tokens":82,"cache_read_input_tokens":null,"cache_creation_input_tokens":null,"reasoning_tokens":null},"total_cost_usd":0.01244,"total_cost_micro_usd":12440,"permission_denials":[],"session_id":"tk_01k742sg00040g2081040g2081"}
```

```json
{"type":"result","subtype":"error_during_execution","is_error":true,"duration_ms":930,"num_turns":1,"result":null,"error":"the reply stream ended early; the outcome of the request is unknown","error_code":"outcome_unknown","retryable":false,"stop_reason":null,"usage":null,"total_cost_usd":null,"total_cost_micro_usd":null,"permission_denials":[],"session_id":"tk_01k742sg00040g2081040g2081"}
```

## Extension messages

All of these are **ext**. Each is `{"type":"system","subtype":...}` and carries `session_id` and
`parent_tool_use_id` like every other line. A reader that only knows the common format skips any
`system` line whose `subtype` is not `init`.

### `gate`

The gate ruled on a tool call. A call that waits for a person's approval gets an `asking` line
first and the ruling after it.

| Field | Type | Meaning |
| --- | --- | --- |
| `tool_use_id` | string | The `id` of the `tool_use`. |
| `tool_name` | string, optional | The tool's name. |
| `verdict` | string | `allowed`, `modified` (the input was rewritten before the tool ran), `blocked` (the tool did not run; the model was told why), `synthesized` (a pedal answered in place of the tool), `asking` (waiting for a person). |
| `by` | string, optional | What decided. With `modified`, `blocked`, `synthesized`. |
| `code` | string, optional | A stable code. With `blocked`. |
| `message` | string, optional | What the model was told. With `blocked`. |

```json
{"type":"system","subtype":"gate","tool_use_id":"c1","tool_name":"execute_command","verdict":"blocked","by":"floor","code":"guarded_file","message":"Cargo.lock is guarded; the agent may not delete it","parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
```

### `tool_started`

A call passed the gate and is about to run. `input` is what the tool is given. After a `modified`
verdict it differs from the `input` in the `tool_use` block, which is what the model asked for.

| Field | Type | Meaning |
| --- | --- | --- |
| `tool_use_id` | string | |
| `name` | string | |
| `input` | object | |
| `effect` | string | `read_only`, `idempotent_effect` or `non_idempotent_effect`. |

```json
{"type":"system","subtype":"tool_started","tool_use_id":"c2","name":"write_file","input":{"path":"tests/flaky.rs","content":"#[test]\nfn steady() {}\n"},"effect":"idempotent_effect","parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
```

### `meter`

Totals after a model request.

| Field | Type | Meaning |
| --- | --- | --- |
| `usage` | usage | The request that just finished, or all `null` for a final total reconciliation with no new completed request. |
| `total_usage` | usage | Running total, as the agent counts it. |
| `total_cost_usd` | number or null | Cost so far. `null` when any request had no known price. |
| `total_cost_micro_usd` | integer or null | The same, in millionths of a dollar. |
| `context_used` | integer or null | Tokens the model read on the last request. |
| `context_window` | integer or null | The window they must fit in. |

The CLI emits a meter after each completed main-model request, including one whose content was
withheld. Its `context_used` is the sum of fresh input, cache read and cache write only when all
three were reported and the sum fits; otherwise it is `null`. The build's context window can be
unknown or outdated. With missing counts, the sum of the reported input components is only a
lower bound, not an exact size. Totals use the shared request budget and can be unknown while helper calls
are in flight or after an uncertain outcome. Of a resumed take the token totals are unknown. The CLI
may send a final reconciliation meter when totals changed after the last completed request; this
can clear a formerly known total. The cost is calculated from the counts and the prices this build
knows, helpers included, and is not the provider's bill. For a resumed take it is what all of the take has cost,
and `null` when a part of that is not known.

```json
{"type":"system","subtype":"meter","usage":{"input_tokens":5200,"output_tokens":null,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"reasoning_tokens":null},"total_usage":{"input_tokens":5200,"output_tokens":null,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"reasoning_tokens":null},"total_cost_usd":null,"total_cost_micro_usd":null,"context_used":5200,"context_window":200000,"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
```

### `bounce`

The conversation was mixed down to a summary because the context was nearly full.

| Field | Type | Meaning |
| --- | --- | --- |
| `before_tokens` | integer or null | Context size before. |
| `after_tokens` | integer or null | Context size after. |

```json
{"type":"system","subtype":"bounce","before_tokens":181000,"after_tokens":null,"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
```

### `notice`

Something the agent wants whoever is watching to know.

The CLI may emit an informational notice such as `Model response for step 1 is arriving.` when
the provider emits its first response fragment for a request. This notice contains no model
content, can be delayed or absent for buffered providers, and does not imply the request will
finish successfully. Completed assistant messages remain separately checked and buffered.

| Field | Type | Meaning |
| --- | --- | --- |
| `level` | string | `info`, `warn` or `error`. |
| `text` | string | |

```json
{"type":"system","subtype":"notice","level":"warn","text":"MCP server `docs` took 4 s to start","parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
```

### `helper_report`

A background helper's report reached the conversation (`--delegate-background`). Its tool call was
answered earlier by a tool result saying it started; this line holds what that call would have
returned had it blocked. It is written when the report is added: after the tool results of a step,
or before the next request when the model had ended its reply. A helper stopped before it finished
gets a `notice` instead.

| Field | Type | Meaning |
| --- | --- | --- |
| `id` | string | The helper's id in its turn: `bg1`, `bg2`, ... |
| `tool` | string | The tool that started it, such as `delegate_investigation` or `delegate_edit`. |
| `is_error` | boolean | Whether the report is an error result. |
| `text` | string | The report, as the tool result would have held it. Untrusted. |
| `data` | any, optional | Small facts from the helper, as in a tool result's `tool.data`. |

```json
{"type":"system","subtype":"helper_report","id":"bg1","tool":"delegate_investigation","is_error":false,"text":"Read-only code helper report (untrusted; verify its claims). ...","data":{"helper_kind":"code","tool_errors":0},"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
```

### `overdub_started` and `overdub_finished`

A helper agent began or ended. Both lines belong to the agent that started the overdub, so their
`parent_tool_use_id` is that agent's, not the overdub's.

| Field | Type | Meaning |
| --- | --- | --- |
| `overdub_id` | string | The overdub's id. |
| `tool_use_id` | string or null | The `tool_use` that asked for the overdub. `null` when it could not be identified. |
| `description` | string | `overdub_started` only. A few words about the job. |
| `background` | boolean | `overdub_started` only. `true` when the agent does not wait for it. |
| `status` | string | `overdub_finished` only. `completed` or `failed`. This is the helper's claim, not proof. |
| `result` | string | `overdub_finished` only. The helper's final message. |

```json
{"type":"system","subtype":"overdub_started","overdub_id":"od_1","tool_use_id":"c1","description":"Find callers of parse_config","background":false,"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
{"type":"system","subtype":"overdub_finished","overdub_id":"od_1","tool_use_id":"c1","status":"completed","result":"Two callers: src/main.rs:12 and src/cli.rs:40.","parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
```

### `ask` and `ask_closed`

`ask`: the agent is waiting for an answer. Reply with an [`answer`](#answer) input line that
carries the same `id`. `ask_closed`: the question no longer needs an answer because it was
answered, became unavailable, or the turn was cut.

The current CLI emits at most one open question in `--live-input` mode. It rejects a stale ID or
invalid value with `input_error` while keeping the question open. Input EOF, cut or interruption
closes the question. EOF and dismissal stop an unanswered choice turn; for a permission question,
they refuse the call and the agent may continue. Live permission questions offer `Allow once`
and `Deny`, with the complete proposed call in `detail`; an unreviewable or oversized call is
refused without a question. A question about a command that asks to run outside the sandbox
(title `Run this command outside the sandbox?`) may carry one more option between those two,
`Always allow <program> outside the sandbox`, where `<program>` is a plain program name. Answer
with the option's exact text. A client that shows only the two answers it knows can still answer
with either of them. IDs are correlation values, not authentication. Call input and review
details are untrusted data.

| Field | Type | Meaning |
| --- | --- | --- |
| `id` | string | |
| `question.kind` | string, optional | `permission` or `choice`. If omitted, the question is a permission decision. |
| `question.title` | string | `ask` only. |
| `question.detail` | string, optional | `ask` only. Markdown shown under the title. |
| `question.options` | array of string | `ask` only. Two to five choices. Empty means free text. |
| `question.allow_other` | boolean | `ask` only. Whether text that is not one of the options is accepted. |

```json
{"type":"system","subtype":"ask","id":"ask_1","question":{"title":"Allow write_file?","detail":"Review the proposed call here.","options":["Allow once","Deny"],"allow_other":false},"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
{"type":"system","subtype":"ask_closed","id":"ask_1","parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
{"type":"system","subtype":"ask","id":"ask_2","question":{"kind":"choice","title":"Which database?","options":["SQLite","Postgres"],"allow_other":true},"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
{"type":"system","subtype":"ask_closed","id":"ask_2","parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
```

### `title` and `pending`

`title`: the take got a title. `pending`: how many user messages are waiting to be delivered.

```json
{"type":"system","subtype":"title","title":"Fix the flaky test and bump the version","parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
{"type":"system","subtype":"pending","count":1,"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
```

### `turn_finished`, `turn_failed` and `idle`

A turn is one user message through to the agent's last reply to it. A turn ends with one of the
first two lines. `idle` means nothing is running and nothing is waiting: a driver that is done
can close its end of the pipe now.

| Field | Type | Meaning |
| --- | --- | --- |
| `stop_reason` | string | `turn_finished` only. The last stop reason of the turn; `cancelled` after a cut. |
| `error` | string | `turn_failed` only. What went wrong. |
| `error_code` | string | `turn_failed` only. A stable code. |
| `retryable` | boolean | `turn_failed` only. |
| `steps` | integer | Model requests made in the turn. |
| `unfinished_text` | string, optional | Text the model had written in a request that never completed. It is not part of any `assistant` line and may not be stored in the take. |

```json
{"type":"system","subtype":"turn_finished","stop_reason":"cancelled","steps":2,"unfinished_text":"Two tests fail. I will start with","parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
{"type":"system","subtype":"turn_failed","error":"the reply stream ended early; the outcome of the request is unknown","error_code":"outcome_unknown","retryable":false,"steps":1,"unfinished_text":"Let me check","parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
{"type":"system","subtype":"idle","parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
```

### `input_error`

An input line could not be used. The line was skipped and the run carries on.

| Field | Type | Meaning |
| --- | --- | --- |
| `line` | integer or null | 1-based number of the input line. Blank lines count. |
| `error` | string | What is wrong with it. It never repeats the line at length: an unknown `type` is quoted up to 64 characters, with control characters replaced by U+FFFD. |
| `error_code` | string | See [Input errors](#input-errors). |

```json
{"type":"system","subtype":"input_error","line":4,"error":"input line 4: unknown message type `dance`","error_code":"unknown_type","parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
```

## Nested work

An overdub is a helper agent with its own conversation. The main agent starts one by calling a
tool. Everything the helper does is written to the same stream, in the same shapes, with
`parent_tool_use_id` set to the `id` of the `tool_use` block that started it:

```json
{"type":"assistant","message":{"id":"msg_01k742sg02081040g2081040g2","type":"message","role":"assistant","model":"studio-1","content":[{"type":"tool_use","id":"c1","name":"overdub","input":{"description":"Find callers of parse_config","prompt":"List every call site of parse_config with file and line."}}],"stop_reason":"tool_use","usage":null},"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
{"type":"system","subtype":"overdub_started","overdub_id":"od_1","tool_use_id":"c1","description":"Find callers of parse_config","background":false,"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
{"type":"assistant","message":{"id":"msg_01k742sg030c1g60r30c1g60r3","type":"message","role":"assistant","model":"studio-1","content":[{"type":"tool_use","id":"c9","name":"search_code","input":{"pattern":"parse_config\\("}}],"stop_reason":"tool_use","usage":null},"parent_tool_use_id":"c1","session_id":"tk_01k742sg00040g2081040g2081"}
{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"c9","content":"src/main.rs:12\nsrc/cli.rs:40","is_error":false}]},"tool":{"name":"search_code","duration_ms":18},"parent_tool_use_id":"c1","session_id":"tk_01k742sg00040g2081040g2081"}
{"type":"system","subtype":"overdub_finished","overdub_id":"od_1","tool_use_id":"c1","status":"completed","result":"Two callers: src/main.rs:12 and src/cli.rs:40.","parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"c1","content":"Two callers: src/main.rs:12 and src/cli.rs:40.","is_error":false}]},"tool":{"name":"overdub","duration_ms":2400},"parent_tool_use_id":null,"session_id":"tk_01k742sg00040g2081040g2081"}
```

- Lines with `parent_tool_use_id` `null` are the main agent's. To follow only the main
  conversation, drop every line where it is not `null`.
- An overdub has its own turn, so it writes its own `turn_finished` or `turn_failed`, and its own
  `meter` lines. None of them touch the `result`.
- A background overdub outlives the tool call that started it. Its lines keep the same
  `parent_tool_use_id` after that call's `tool_result` has been written.
- An overdub inside an overdub points at the `tool_use` in its parent overdub.
- If it cannot be told for sure which `tool_use` started an overdub,
  `overdub_started.tool_use_id` is `null` and the nested lines carry the `overdub_id` as
  `parent_tool_use_id`. It is never `null` for nested work, and it is never a guess: a reader
  can rely on a `tool_use_id` that is there. See [Limits](#limits) for when it is missing.

## Input

With line in on, stdin is read as one JSON object per line. Blank lines are skipped. Unknown
fields are ignored. Repeated keys in any object, including nested objects, are rejected as
`bad_json` so different readers cannot interpret the same input differently.

### `user`

A user message.

| Field | Type | Meaning |
| --- | --- | --- |
| `type` | string | `user` |
| `message.role` | string, optional | `user`, if present. |
| `message.content` | string or array of block | A string is one text block. |
| `delivery` | string, optional | `punch_in`: deliver after the step in progress, or at once if the agent is idle. `line_up`: wait until the turn in progress has ended. Default: `line_up`. |
| `steer` | boolean, optional | The same choice in the spelling other agents use: `true` is `punch_in`, `false` is `line_up`. Sending both fields is fine if they agree. |

The default is `line_up` because messages piped in one after another are separate prompts, each
to be answered in turn. This differs from the terminal UI, where the default is punch-in.

In the current CLI's live-input mode, `punch_in` is selected after the current model reply and all
its tool results have been recorded. It does not cancel an in-flight request or tool. A queued
`line_up` message waits for the whole turn, and does not block a later `punch_in`. A message
processed after the turn ends starts a new turn. See the CLI reference for limits, unsend and
request-budget behavior.

Blocks:

| `type` | Fields |
| --- | --- |
| `text` | `text`: string |
| `image` | `source`: `{"type":"base64","media_type":"image/...","data":string}` or `{"type":"url","url":string}` |
| `document` | `source`: `{"type":"base64","media_type":string,"data":string}`, `name`: string, optional |

`data` is standard base64: the alphabet `A-Z a-z 0-9 + /`, padded with `=`, no line breaks. A
message must hold some text that is not blank, or an image, or a document.

```json
{"type":"user","message":{"role":"user","content":[{"type":"text","text":"what is 2+2?"}]}}
{"type":"user","message":{"role":"user","content":"and now in words"},"delivery":"punch_in"}
{"type":"user","steer":true,"message":{"role":"user","content":[{"type":"text","text":"What does this show?"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo="}}]}}
{"type":"user","message":{"role":"user","content":[{"type":"text","text":"Summarize this."},{"type":"document","source":{"type":"base64","media_type":"application/pdf","data":"JVBERi0="},"name":"spec.pdf"}]}}
```

### `cut`

Request that the turn in progress stop now. Running tools are cancelled. The CLI does not
automatically resume a saved turn once it has started and been cut; earlier side effects remain.

```json
{"type":"cut"}
```

### `stop_turn`

**ext** Request that the turn in progress stop now, and stay for the next message. Running tools are
cancelled, an open question is closed, and messages that wait are not run. The turn then ends with
[`turn_finished`](#turn_finished-turn_failed-and-idle) and `stop_reason` `cancelled`, not with an error. The next message
begins another turn of the same conversation. By then the model has what it had said, a result for
every call of its last reply, and a note that it was stopped. When no turn is running, a notice says
so and nothing changes.

```json
{"type":"stop_turn"}
```

### `reread_memory`

**ext** Read the list of the project's latest conversations again. It is a part of the system prompt, and the agent reads
it once, when it starts, so that the prompt stays the same. With another list the next request has another prompt, and
what the provider had cached of the conversation is of no use to it. Only between two turns: while one is running, the
answer is an `input_error`.

```json
{"type":"reread_memory"}
```

### `answer`

Answer an `ask` line. Send `value`, or `dismissed: true` to close the question without
answering. Not both.

| Field | Type | Meaning |
| --- | --- | --- |
| `id` | string | The `id` of the `ask` line. |
| `value` | string, optional | One of the options, or free text where the question allows it. |
| `dismissed` | boolean, optional | `true` to close the question unanswered. |

```json
{"type":"answer","id":"ask_1","value":"Yes"}
{"type":"answer","id":"ask_1","dismissed":true}
```

### `unsend`, `bounce`, `pause`, `resume`, `shutdown`, `shutdown_after_turn`

| Message | Fields | Meaning |
| --- | --- | --- |
| `unsend` | `index`: integer | Take back a message that has not been delivered yet. `index` counts the waiting messages from 0, oldest first. |
| `bounce` | | Mix the conversation down to a summary now. |
| `pause` | | **ext** Suspend the active turn before its next model step or tool call without cancelling it. |
| `resume` | | **ext** Continue a paused turn from where it suspended. |
| `shutdown` | | Stop after the step in progress and close the take. |
| `shutdown_after_turn` | | **ext** Discard queued user messages, finish the active turn, then close the session; answers and cut remain available. |

```json
{"type":"unsend","index":0}
{"type":"bounce"}
{"type":"pause"}
{"type":"resume"}
{"type":"shutdown"}
{"type":"shutdown_after_turn"}
```

The current CLI implements `shutdown` only when idle. Its `shutdown_after_turn` may finish further
model requests and tool calls in the current turn; it reports an error if the turn fails or is cut.
An already selected steering message may still be delivered. A notice reports when the command was
processed and how many queued messages were discarded; it does not promise a successful turn.

### End of input

When stdin ends, the agent finishes the turn in progress and every message still lined up, waits
for background overdubs, then writes `result` and exits. Messages already discarded by
`shutdown_after_turn` are not run. A driver that wants several turns keeps stdin open and watches
for `idle`.

### Input errors

A line that cannot be used is skipped. The agent writes an [`input_error`](#input_error) line
and carries on with the next line. Nothing else happens: a bad line never ends the run.

| `error_code` | Meaning |
| --- | --- |
| `bad_json` | The line is not JSON. |
| `not_an_object` | The line is JSON but not an object. |
| `missing_field` | A required field is absent. The message names it, for example `message.content[1].source.data`. |
| `bad_field` | A field has the wrong type or a value that is not allowed. |
| `unknown_type` | `type` is not an input message of this version. |
| `unknown_block` | A content block has a `type` a user message cannot hold. |
| `empty_message` | A user message with no content. |
| `line_too_long` | The line is longer than the reader accepts (32 MiB unless configured otherwise). |
| `bad_utf8` | The line is not UTF-8. |

Unknown input **types** are an error rather than ignored, so a driver finds out that what it
sent was not understood.

## Ordering

These hold for every stream.

1. **`init` is the first line.** Anything the agent reports before the take is open is held and
   written right after `init`.
2. **An `assistant` line comes before everything its tool calls cause**: the `gate`,
   `tool_started` and `tool_result` lines for a `tool_use` come after the `assistant` line that
   holds it.
3. **`result` is the last line and there is exactly one**, on success and on failure, including a
   failure before any take exists. In that case the stream is `init` with `session_id` `null`,
   possibly some notices, then `result`.
4. Lines of one agent are in the order things happened. Lines of the main agent and of overdubs
   are interleaved as they happen.
5. With partial messages on, the `stream_event` lines of a reply come before its `assistant` line.

Not promised:

- The order of `tool_result` lines for calls that run in parallel. They are written as they
  finish.
- That every `tool_use` gets a `tool_result` line. A blocked call may have only its `gate` line.
- That `init` appears only once. If the agent moves to a different take in the same run, a new
  `init` with the new `session_id` is written and later lines carry that id. One-shot mode does
  not do this in v1; a reader that sees a second `init` should follow it.

## Exit codes

The exit code of one-shot mode follows the `result` line.

| Code | Meaning | `result.subtype` |
| --- | --- | --- |
| 0 | Success. | `success` |
| 1 | The agent ended with an error. | any `error_*` except `error_configuration` |
| 2 | Usage or configuration error. | `error_configuration` |

An argument error found before line out starts (an unknown flag, for example) prints a message on
stderr, writes nothing on stdout, and exits 2. If the process is killed there may be no `result`
line; treat a stream that ends without one as failed.

## Stability

`recode-line@v1` will change only in ways that keep a careful reader working:

- New fields may appear in any object. **Readers must ignore fields they do not know.**
- New message types, new `system` subtypes, new content block types, new `stream_event` event
  types and new `result` subtypes may appear. **Readers must skip what they do not know.** An
  unknown `result` subtype with `is_error` `true` is an error.
- New string values may appear where this document lists a set: `stop_reason`, MCP `status`,
  `verdict`, `display.kind`, `effect`, error codes.
- Fields documented here keep their name, type and meaning. A field that is `T or null` stays
  present. An optional field may become always present.
- Error codes never change meaning.
- Anything that breaks these rules gets a new name: `recode-line@v2`.

For input, the agent ignores unknown fields and rejects unknown message types and block types.

## Limits

- **Blocked calls.** A `tool_use` the gate blocked has a `tool_result` line only if the agent
  reports one. Its `gate` line and `result.permission_denials` always say so.
- **Overdub links can be missing.** The agent's event for a starting overdub does not name the
  tool call, so the link is worked out, and written only when it is certain. Only tool calls
  that are running count (a blocked call never ran). The overdub is linked to the one running
  call whose `description` input equals the overdub's description; if several have that
  description, to the one of them that has no overdub yet; if none has it, to the only running
  call. In every other case `tool_use_id` is `null`. In practice: an `overdub` call is linked;
  two parallel `overdub` calls with the same description are not; a helper started by a tool
  with no `description` input (`needle`, `second_ear`) is linked only when no other tool runs
  beside it. An overdub whose start is reported after its tool call returned is not linked, or,
  if exactly one other tool is running at that moment, is linked to that one: the agent must
  report the start while the starting tool runs.
- **Totals are the agent's.** `result.usage` and the costs are copied from the main agent's last
  `meter` line. Whether overdub usage is included is the agent's decision, not this format's.
- **`result.result` on errors** may be a reply from before the failure. Check `is_error` first.
- **No live tool output.** A command's stdout and stderr are not streamed; the `tool_result`
  line has the output when the call ends.
- **No tool input deltas.** Partial messages stream text and reasoning, not tool arguments.
- **Images in user messages are not echoed**, and image bytes in tool results are left out
  unless inline media is on. With it on, a line can be many megabytes long.
- **Input media is not decoded.** `data` is checked for base64 shape only. The declared media
  type is not compared with the bytes.
- **No request ids.** A `request_id` on an input line is ignored. Sending the same line twice
  sends the message twice.
- **Held lines.** If the agent reports a tool result for a call that no `assistant` line has
  shown, the line is held until that `assistant` line is written, or until the turn, the overdub
  or the run ends. At most 256 events are held while waiting for the take to open; after that the
  stream starts with a `null` session id and a second `init` follows when the take opens.
- **Order is the agent's.** The encoder enforces the rules under [Ordering](#ordering). It cannot
  repair an agent that reports things in a wrong order in any other way.
- **One result per run.** There is no per-turn `result`. Use `turn_finished`, `turn_failed` and
  `idle` to follow turns.

## What was verified

- Every example line in this document is checked by a test: output examples must read back with
  the crate's types without losing a field, and input examples must decode
  (`crates/recode-line/tests/spec.rs`).
- The ordering rules, the null-not-zero rule and the exit codes are checked on fixed scenarios
  and on 400 shuffled event sequences (`crates/recode-line/tests/properties.rs`).
- Every input message, a table of malformed lines covering every rule under
  [Input](#input), and mangled copies of valid lines are checked
  (`crates/recode-line/tests/decode.rs`). No input makes the decoder panic.
- An independent review added `crates/recode-line/tests/review.rs`: a failure is not turned into
  a success by a later turn end; overdub links are never guessed; `data:` addresses do not carry
  bytes into the stream; errors do not repeat hostile input; reasoning does not leak with
  thinking off; a known zero stays `0`; no text can break or forge a line; one `result` wherever
  the run is cut short.

Not verified: no reader written for another agent's stream-json was run against this output. The
shapes of the four basic messages follow that format's published description; `stream_event`
follows the Anthropic Messages stream from memory. The command-line flags and the behaviour
described under [End of input](#end-of-input) and [Exit codes](#exit-codes) are the `recode`
binary's to implement; this crate provides the encoder, the decoder and the codes.

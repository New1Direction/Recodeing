# recode-llm: the interface in a page

Model providers over raw HTTP. Everything here implements or serves `recode_core::Provider`.
This page is for the people building on the crate next: the agent loop, the binary's `doctor`
command, and the author of the Gemini adapter, which is still a placeholder.

What was verified, and how: `cargo test -p recode-llm` runs the unit tests in `src/` and one
integration program in `tests/it/` against a local scripted server (`tests/it/common.rs`). No test
talks to a real provider. Neither the Anthropic nor the OpenAI adapter has been tested against a
live API from this checkout.

## Getting a provider

```rust
let router = Router::from_process_env(&settings);          // or Router::new(&settings, &env_fn)
let main   = router.for_gain(Gain::Warm)?;                 // Resolved
let needle = router.for_channel(Channel::Needle, &main)?;  // Resolved
let named  = router.for_model(&ModelRef::parse("openai/gpt-6-sol")?, Some(Effort::Low))?;
println!("{}", router.describe());                         // what was decided, and why
```

| Item | What it gives you |
| --- | --- |
| `Router::new(&Settings, &dyn Fn(&str) -> Option<String>) -> Router` | Reads the environment once through the function you pass. Never fails; a broken connection is reported when it is used and by `describe` |
| `Router::from_process_env(&Settings)` | The same, reading the real environment |
| `router.with_http_options(HttpOptions)` | Replace timeouts and retry policy (tests use short ones) |
| `router.with_provider(Arc<dyn Provider>)` | Register a ready-made provider under `provider.connection()`. This is how a test hands in a `MockProvider` built in code; route to it with `gain.modes.<gain>.model = "<name>/<anything>"` |
| `router.for_gain(Gain) -> Result<Resolved, LlmError>` | `gain.modes.<gain>` if set, else the default connection's built-in row |
| `router.for_channel(Channel, &Resolved) -> Result<Resolved, LlmError>` | `routing.channels.<name>` if set, else the built-in row of the main route's connection, else the main route's own model. `Channel::Main` and `Channel::Bounce` return the main route: only `ear` and `needle` are routed |
| `router.for_model(&ModelRef, Option<Effort>) -> Result<Resolved, LlmError>` | A model named directly (players) |
| `router.provider(name) -> Result<Arc<dyn Provider>, LlmError>` | The provider for one connection, built on first use and shared |
| `router.describe() -> RouteReport` | Every connection, gain and channel with its reason or its error. `Display` prints a table; it also serializes to JSON. It never contains a key |
| `router.mock(name) -> Option<MockProvider>` | The scripted provider behind a `mock` connection from settings |
| `router.connection(name)`, `connection_names()`, `default_connection()` | Read-only views |
| `routing::builtin_needle(Choice) -> Option<(&str, Effort)>` | The built-in Needle model and effort for a session on that connection kind; `None` for the plan connections, `openrouter` and `local` |

`Resolved { provider: Arc<dyn Provider>, model: ModelRef, effort: Option<Effort>,
max_output_tokens: Option<u32>, reason: String }`. Put `model.model` in `ModelRequest::model`.

Errors from resolution: `LlmError::NoCredentials` (the hint names the variable to set),
`LlmError::Routing` (no such connection; a connection whose definition is broken; no model for a
gain, with the variables that would provide one). There is no
fallback at request time and none at resolve time: a route that names a connection without a key
is an error even when another connection has one.

Built-in connections, the precedence rules and the built-in model tables (with the reasoning for
each row) are in the module documentation of `routing.rs`. Two environment variables besides the
keys are read: `ANTHROPIC_BASE_URL`, and `RECODE_ANTHROPIC_REFUSAL_FALLBACK` (see below).

## Sending a request

```rust
let stream = resolved.provider.stream(request, cancel).await?;   // Err: nothing streamed
let completion = recode_llm::drain(stream).await?;               // or poll the stream yourself
let check = recode_llm::check_tool_calls(&completion);           // which calls may run
```

Errors arrive in two places and callers must handle both:

- `stream()` returns `Err` for everything known before the reply starts: `NoCredentials`,
  `Auth`, `InvalidRequest`, `ContextOverflow`, `UnknownModel`, `RateLimited` / `Overloaded` /
  `Server` and `NotConnected` (after the allowed retries), `Network`, `Timeout`, `Cancelled`.
  `NotConnected` says that nothing was sent; after `Network` nobody knows.
- The stream's last item is `Err` for everything after: `Incomplete` (ended before the final
  event; outcome unknown; never re-send automatically), `Timeout` (idle too long), `Stream`
  (malformed frame, provider protocol error, or an error event after the reply began),
  `Cancelled`, and for Anthropic an error event before the reply began mapped to `Overloaded`,
  `RateLimited`, and so on.

A successful stream always ends with `StreamEvent::Done`, and nothing follows it. Nothing follows
an `Err` either. Dropping the stream closes the connection. Nothing runs in the background.

| Helper | What it does |
| --- | --- |
| `drain(EventStream) -> Result<Completion, LlmError>` | Reads to the end. A stream that ends without `Done` is `Incomplete` |
| `drain_with(stream, FnMut(&StreamEvent))` | The same, handing you each event as it arrives |
| `check_tool_calls(&Completion) -> ToolCallCheck { run, refused }` | The one place that decides what may run. `run`: calls with an object input from a reply that ended with `ToolUse`. `refused`: everything else, each with a reason. Refused calls still need a tool result with `is_error` in the next request |
| `estimate_tokens(&ModelRequest) -> u64` | Bytes to be sent, divided by four, plus 1,500 per image. For use before the first real usage figure. Can be off by half |
| `worst_case::input_token_bound(&ModelRequest) -> u64` | The most input tokens a request can count as: a token a byte of text, 5,000 an image, 16 for each system part and message, 1,000 when it offers tools |
| `worst_case::worst_case_cost_micro_usd(model, &ModelCaps, &ModelRequest) -> Option<u64>` | That input at the dearer of the input and cache-write rates, plus the longest reply at the output rate: the most the request can cost, held against a spend ceiling while it is in flight. The longest reply is `max_output_tokens`, or the model's own maximum when the connection does not send it (`ModelCaps::ignores_output_cap`: the ChatGPT plan, Claude Code and Gemini CLI connections). `None` with no price, or with no known maximum on such a connection. Server tools that bill per use are not in it |
| `SUGGESTED_LOCAL_CONTEXT_TOKENS` | 32,768: the smallest context window to give a local model server. OpenAI Chat replies from a server on this machine that read under two thirds of a request's text fail with `ContextOverflow` naming it |

### The tool-input rule (all adapters follow it)

`Block::ToolCall::input` is a JSON **object** exactly when the input parsed. An input that did
not parse (or parsed to a non-object) is a JSON **string** holding the raw text. Empty input is
`{}`. A reply that stopped with `MaxTokens` may contain a call that was cut short and still
parses, so the stop reason matters as much as the input: use `check_tool_calls`.

## The Anthropic adapter (`anthropic.rs`)

`AnthropicProvider::new(ConnectionSpec, &HttpOptions) -> Result<Self, LlmError>`, then optionally
`.with_options(AnthropicOptions { refusal_fallback })`. The router does both.

`anthropic::build_request(&ModelRequest, &AnthropicOptions) -> WireRequest { body, betas }` is
pure and public: it is the exact JSON that would be sent. Use it to see or test a request without
a server. The module documentation has the full mapping table; the points other crates rely on:

- An assistant message whose `origin.family` is `anthropic` is sent as `origin.wire`, untouched,
  whatever its normalized blocks say and whichever Anthropic model wrote it. Any other assistant
  message is rebuilt from its text and tool-call blocks; reasoning and opaque blocks are left out.
- All user messages between two assistant messages go out as one user message, tool results
  first. `Role::System` messages in that stretch are sent after it as `{"role":"system"}`
  messages. So the agent may store results, punch-ins and harness notes as separate messages in
  any order. One thing the agent must not do: leave a `Role::System` message in a stretch with
  no user message at all (straight after an assistant message, with the request sent before any
  user message follows). It is sent where it stands and the API rejects that placement with a
  400; the adapter does not invent a user turn to carry it.
- An assistant message with nothing sendable (for example a refused turn with empty content) is
  left out, and its neighbours merge.
- `Completion::message.origin.wire` is the `content` array as received. Store it and hand it
  back; do not rebuild it.
- `Completion::served_by` is `Some(model)` only when another model answered: a `fallback` block
  names it, or the reply's model id is not the requested id. An alias and its dated snapshot
  count as the same model (`claude-opus-5-5` / `claude-opus-5-5-20260921`); `claude-opus-5-5`
  answered by `claude-opus-5` does not (that is a documented fallback pair).
- After a server-side fallback inside one reply, tool calls made before the `fallback` block are
  `Block::Opaque`, not `Block::ToolCall`: the API has them left out when the turn is replayed, so
  `message.tool_calls()` and `check_tool_calls` offer only what the next request will contain.
- The stream fails with `LlmError::Stream`, rather than guess, when the provider starts the same
  content block twice, sends a delta for a block that already ended, or ends a reply that never
  began.
- A connection whose extra headers carry a credential (`ConnectionSpec::auth_header()`) is sent
  with that header only; no key is added even if the key variable is set.
- `Completion::message.meta.usage` and `.stop` are filled in; `created_ms` is left at 0 for the
  store to stamp.
- Stream events: `Start`, then `Usage` (running totals, replaced not added), `Text`, `Thinking`,
  `ToolCallStart` / `ToolCallInput` for client tool calls only, `BlockEnd` for text, thinking and
  tool-call blocks, `Repair`, `Done`. `index` is the block's position in the reply.
- Refusal fallback (another model answering a declined request) is **off** unless
  `RECODE_ANTHROPIC_REFUSAL_FALLBACK` is `1`, `true`, `on` or `yes`.

## The mock provider (`mock.rs`)

For the whole product's tests. Family `mock`. Deterministic, no network.

```rust
let mock = MockProvider::new("mock", MockScript::new()
    .rule(MockRule::when_user_says("list the files", MockStep::tool("list_files", json!({"path": "."}))))
    .rule(MockRule::when_tool_result_has("main.rs", MockStep::text("One file: main.rs.")))
    .step(MockStep::text("first unmatched request gets this"))
    .step(MockStep::echo()));
let router = Router::new(&settings, &env).with_provider(Arc::new(mock.clone()));
// ... run the agent ...
assert_eq!(mock.request_count(), 2);
let seen: Vec<ModelRequest> = mock.requests();
```

| Item | Meaning |
| --- | --- |
| `MockProvider::new(name, MockScript)`, `with_steps(name, Vec<MockStep>)` | Build in code |
| `MockProvider::from_json(name, &str)`, `from_file(name, &Path)` | Load a script. `from_file` does blocking I/O; the router calls it while it is being built |
| `requests()`, `request_count()`, `last_request()`, `remaining_steps()` | What was received. Clones of the provider share one record |
| `MockStep::text(..)`, `::echo()`, `::tool(name, input)`, `::fail(MockError)`, `::fail_with(&LlmError)` | Starting points |
| `.with_reasoning(..)`, `.tool_call(name, input)`, `.tool_call_with_id(id, name, input)`, `.with_usage(Usage)`, `.with_stop(StopReason)`, `.after_ms(n)`, `.chunk_every_ms(n)`, `.in_chunks(n)` | Builders |
| `MockRule::when_user_says(text, step)`, `::when_tool_result_has(text, step)`, `.times(n)` | Rules. They look only at the last user message of the request |

How a request is answered: the first rule that matches (and has uses left) wins; otherwise the
next unused step. When neither exists the request fails at once with `LlmError::Stream` whose
message says the script ran out. A reply streams as `Start`, reasoning deltas, text deltas, then
each tool call (`ToolCallStart`, input fragments, `BlockEnd`), `Usage` if the step has one, and
`Done`. Text is cut into three deltas unless `chunks` says otherwise. Usage that the script does
not give is unknown (`None`), not zero. A tool call whose `input` is a JSON string is streamed as
that raw text and reported as an invalid call, which is how to test that path.

### Script file format: `recode-mock@v1`

A `mock` connection in settings names the file: `{"routing": {"connections": {"fake": {"kind":
"mock", "script": "path/to/script.json"}}}}`. A relative path is relative to the process's
working directory. A full example is `tests/fixtures/mock-script.json`. Unknown keys are errors.

```json
{
  "format": "recode-mock@v1",
  "caps": {"context_window": 200000, "max_output_tokens": 8000, "vision": false,
           "tools": true, "efforts": ["low", "medium", "high"], "brisk": false},
  "rules": [
    {"user_contains": "ping", "reply": {"text": "pong"}},
    {"tool_result_contains": "permission denied", "times": 1, "reply": {"text": "I stopped."}}
  ],
  "steps": [
    {"reasoning": "One call will do.", "text": "Listing.",
     "tool_calls": [{"id": "call_1", "name": "list_files", "input": {"path": "."}}],
     "usage": {"input": 1200, "output": 45}},
    {"text": "You said: ", "echo": true},
    {"text": "cut off", "stop": "max_tokens", "chunks": 5},
    {"stop": {"reason": "refusal", "category": "cyber"}},
    {"error": {"code": "overloaded", "status": 529}},
    {"delay_ms": 20, "chunk_delay_ms": 1, "text": "late"}
  ]
}
```

| Key | Where | Meaning |
| --- | --- | --- |
| `format` | top | Required. Must be `recode-mock@v1` |
| `caps` | top | Optional. What `Provider::caps` answers for every model. When it is present `vision`, `tools`, `efforts` and `brisk` are required; `context_window`, `max_output_tokens` and `price` may be left out and are then unknown |
| `rules[]` | top | `user_contains` and/or `tool_result_contains` (both must hold; neither means always), optional `times`, and `reply` (a step) |
| `steps[]` | top | Used once each, in order |
| `text`, `reasoning` | step | Strings |
| `echo` | step | `true` appends the last user message's text to `text` |
| `tool_calls[]` | step | `name`, optional `id` (default `mock_call_<request number>_<position>`), optional `input` (default `{}`). A string in `input` that is exactly `"$review_id"` is replaced by a review ID, as described below |
| `usage` | step | Any of `input`, `output`, `cache_read`, `cache_write`, `reasoning` |
| `stop` | step | A name (`end_turn`, `tool_use`, `max_tokens`, `pause_turn`, `refusal`, `cancelled`, or any other name, which becomes `Other`) or the full `StopReason` object. Default: `tool_use` if there are tool calls, else `end_turn` |
| `error` | step | `code` (one of `LlmError`'s stable codes, listed in `mock::ERROR_CODES`), optional `message`, `status`, `retry_after_ms`, `unsent` (for `network_error`: there was no connection, so nothing was sent), and `mid_stream` (`true`: the stream starts, sends about half the reply, then fails) |
| `delay_ms`, `chunk_delay_ms`, `chunks` | step | Wait before the reply; wait before each delta; how many deltas per text |

#### Applying a previewed patch: `"$review_id"`

Applying a `patch` needs the review ID from a `patch` dry run earlier in the same run. A script
cannot know that ID in advance, so it writes `"$review_id"` where the ID goes. Before the call is
sent, the mock replaces every string in the call's `input` that is exactly `"$review_id"` with the
review ID in the tool results of the request's last user message. It finds the ID after the
`Review ID: ` line that a `patch` dry run prints. A typical script reads the files, previews in
one step, and applies in the next:

```json
{"tool_calls": [{"name": "patch", "input": {"dry_run": true, "edits": [...]}}]},
{"tool_calls": [{"name": "patch", "input": {"dry_run": false, "review_id": "$review_id",
                                           "edits": [...]}}]}
```

`examples/mock-multifile-edit.json` is a full example. If that message holds no review ID, or
two different ones, the request fails with `stream_error` and a message that names
`$review_id`. The placeholder is never sent as it is.

**Limits:** Only the last user message is searched, so the preview must be in the step right
before the apply. A string that only contains `$review_id` among other text is left as it is, and
so is a tool call whose whole `input` is a string. The mock does not check that the ID came from
a `patch` call; any tool result that prints `Review ID: ` and 64 lowercase hexadecimal characters
counts. No other value from an earlier tool result can be copied into a call.

## Models offered by name (`offers.rs`)

`offers::offers(Choice)` lists the models of one connection for a menu, `offers::default_model(Choice)` is
the one meant when nobody names one, and `offers::pick_first(Choice)` is what the dashboard switches to
when an account was just connected. A name in a menu, a default or a page that is in none of its lists
fails `tests/it/offered_models.rs`. Limits: it is a starting point and not what an account can use.

## The models of now (`live_models`)

A front end asks in the background and draws its menu from what is saved, so a menu never waits.

| Item | What it is |
| --- | --- |
| `live_models::questions(&Settings, &Lookups, &Dirs)` | Every connection that is set up, each as a `Question` or the reason it cannot be asked. `settings` are the trusted ones, as for `connect` |
| `Question::ask_and_save().await -> Result<Refreshed, AskError>` | Asks once, for ten seconds at most, and saves the list in `Dirs::model_lists_file()` (`recode-model-lists@v1`). A plan's program is asked through `claude_agent::refresh` and `gemini_agent::refresh`, which keep their own file |
| `Menus::read(Option<&Dirs>, &Settings)` | What is saved, for the addresses in force now |
| `Menus::rows(Choice, chosen) -> Vec<Row>` | The menu of one connection: the rows of `offers`, then what else the provider lists, newest first, one row for a model. `chosen` are the ids in use, which keep their spelling |
| `Menus::is_same(Choice, a, b)` | Whether two names mean one model, such as `opus` and its full name |

## Model facts (`caps.rs`)

| Item | Meaning |
| --- | --- |
| `caps::lookup(model) -> Option<&'static ModelInfo>` | The table row, by exact id |
| `caps::caps(model) -> ModelCaps` | Caps as `recode-core` defines them. Empty for an unknown model: every limit `None`, no price |
| `caps::caps_for_vendor(Vendor, model)` | The same, only if the model belongs to that vendor |
| `caps::cost_micro_usd(model, &Usage, Tempo) -> Option<u64>` | Cost of one request. Applies long-prompt rates and dated price changes. `None` when anything needed is unknown, including every `Tempo::Brisk` request |
| `ModelInfo::price(&Usage, Tempo, now_unix)`, `ModelInfo::caps(now_unix)` | The same with the clock passed in |
| `caps::clamp_effort(wanted, accepted) -> Option<Effort>` | The effort to send for a model's accepted list |

`ModelCaps::price` (from `Provider::caps`) is the short-prompt, standard-speed rate. For Haiku 5.5,
several OpenAI models, Gemini 3.1 Pro and xAI a long prompt costs more: use `cost_micro_usd` for
the meter, not `ModelCaps::price` directly.

## OpenAI Responses

`OpenAiResponsesProvider` supports text and function calls through the stateless Responses API.
It requests encrypted reasoning for replay and preserves provider output items in `Origin::wire`.
Replies are buffered, not streamed live; images, documents, server-side tools, readable reasoning
summaries and non-default request tempos are not supported.
The adapter has local HTTP round-trip tests but has not been verified against the live service.

`Effort::Persistent` is the persistent mode of GPT-6.3 Astra. `caps` lists it only for that model at
OpenAI itself: with an API key (the connection `openai`), and with a ChatGPT plan when there is a Codex
program (below). A request in it with an API key has `reasoning.experimental.persistent` with the deadline "24h" and no `reasoning.effort`. The caller
offers `ServerTool::Clock`, which OpenAI runs; its items come back in `Origin::wire` and are sent again
with the rest. When the person writes again after a finished answer, OpenAI begins a new day by
itself. After a turn that did not finish (stopped, cut off or out of time) the adapter puts a
`configuration_update` item before the message, which sets the time anew. It reads that from the
conversation alone, so a saved chat gives the same request again. A reply that ends because the day is over has `StopReason::OUT_OF_TIME`.

## ChatGPT plan (`chatgpt/`)

"Continue with ChatGPT": the `chatgpt` connection sends Responses requests with a ChatGPT plan's
access token instead of an API key. `docs/CHATGPT_PLAN.md` is the guide for people; this is the
part other crates build on.

```rust
let auth = ChatGptAuth::new(Endpoints::openai(), dirs.chatgpt_auth_file(), &http)?;
let (attempt, url) = auth.begin_sign_in("http://127.0.0.1:1455/auth/callback").await?;
// ... open `url` in the browser; a loopback listener receives the redirect ...
auth.complete_sign_in(&attempt, &CallbackParams { state, code, error, client_id }).await?;
let provider = ChatGptProvider::new(auth.clone(), &http)?;   // connection "chatgpt"
```

| Item | What it gives you |
| --- | --- |
| `chatgpt::Endpoints::openai()` | OpenAI's addresses. `Endpoints::at(auth_base, api_base)` is the seam for tests; `.with_api_base_url(url)` is for a gateway named in the user's own settings. No environment variable changes an address |
| `ChatGptAuth::begin_sign_in(redirect_uri)` | Saves a host id if there is none, then returns a fresh `Attempt` (state, nonce, PKCE verifier) and the authorize address |
| `ChatGptAuth::complete_sign_in(&attempt, &params)` | Checks the state first, then exchanges the code, checks the ID token (RS256 signature against the JWKS, issuer, audience, expiry, nonce) and the granted scope, and saves the tokens. `StateMismatch` means nothing was sent |
| `ChatGptAuth::access_token()` | The bearer. Refreshes when under five minutes are left, never before `earliest_refresh_at` while the token works, one refresh at a time across tasks and processes |
| `ChatGptAuth::models()` | `.models[]` entries with `visibility == "list"`, in order |
| `ChatGptAuth::disconnect()` | Revokes when it can, removes the tokens either way, keeps the host id and issued client id. Returns `Revocation` |
| `ChatGptAuth::account()` | The stored account's email, without a request |
| `ChatGptProvider` | Family `openai-responses`, connection `chatgpt`. Price is unknown. The tools go as one `namespace` named `recodeing`, as OpenAI's pages ask; calls come back with their plain names |
| `ChatGptError` | `Coded`. `into_llm_error()` turns a missing or ended sign-in into `NoCredentials` for `chatgpt` |
| `chatgpt::testkit::FakeOpenAi` | Feature `testkit`: a local fake of the sign-in and API hosts |

Errors a caller will see from `ChatGptProvider::stream`: `NoCredentials` (not signed in, sign-in
ended, plan scope missing), `Plan` with code `plan_refused` (usage limit, not eligible, plan
usage refused; also when it arrives as `response.failed` after the stream began), and the usual
ones. A `Plan` error is never retried.

`ChatGptProvider::with_codex(codex::find())` gives the connection the person's Codex program. Then a
request with `Effort::Persistent` goes to it over the program's app server (`codex app-server`), and every
other request goes to OpenAI as before. `ModelCaps::persistent_without_server_tools` says that no tool of the
provider may be offered with that effort. The program belongs to the chat that `ModelRequest::take` names
and runs on from one request to the next; one chat has it at a time, and a request of another channel than
`Main` gets one of its own. The model is told that the task ends at `ModelRequest::until_ms`, or a day after the message that gave it. While Codex asks OpenAI
again by itself, the stream gives `StreamEvent::Waiting`. A failure before anything was sent is
`NoCredentials` (Codex is not signed in, or to another account), `NotConnected`, or `Plan` with a code
that begins with `codex_`. `chatgpt::codex::testkit::CodexProgram` (feature `testkit`) is a stand-in for the
program. The module's own description has the limits.

The router does not build this connection: it has no sign-in file to read. Hand it one with
`router.with_provider(Arc::new(ChatGptProvider::new(auth, &http)?))` and route to
`chatgpt/<model>`. A `routing.connections.chatgpt` entry in settings read by the router is an
ordinary connection with its own key; it never receives the plan's token. The `recode` binary
builds the provider itself for `--provider chatgpt`.

**Limits:** Against OpenAI's real service only signing in, a few short chats and one small task in the persistent mode were
tried (2027-01-01). The plan route rejects
`max_output_tokens`, so the caller's output limit is not sent. There is no fallback to an API
key and none to another connection. Extra headers from settings are not sent. The tokens are
plain text in a `0600` file. The ID token is not kept, so `id_token_hint` is never sent.

## Claude plan (`claude_agent`)

`claude_agent` lets a person use their existing Claude Pro/Max/Ultra subscription inside Recodeing
by running the user's locally installed `claude` CLI (`claude auth login`) over its
`--output-format stream-json --input-format stream-json` NDJSON control protocol (`docs/CLAUDE_AGENT.md`).

```rust
let probe = recode_llm::claude_agent::probe(&ClaudeAgentConfig::default()).await?;
let provider = ClaudeAgentProvider::new(ClaudeAgentConfig::default()); // connection "claude-agent"
```

| Item | What it gives you |
| --- | --- |
| `claude_agent::probe(&cfg)` | Zero-token `initialize` handshake reporting version, account info, and advertised models |
| `claude_agent::StateStore` | Non-secret `recode-claude-agent@v1` state file (`claude-agent.json`) |
| `ClaudeAgentProvider` | Family `claude-agent`, connection `claude-agent`. Price is unknown (`None`) |
| `ClaudeAgentError` | `Coded`. Maps missing binary, outdated version, or missing login to `NoCredentials` |
| `claude_agent::testkit::FakeClaude` | Feature `testkit`: local fake `claude` executable for deterministic tests |

**Limits:** Requires a local `claude` binary (`>= 2.1.248`) already signed in via
`claude auth login`. Never reads `~/.claude/.credentials.json` directly and never falls back to
`ANTHROPIC_API_KEY`. Claude Code's built-in tools, settings, memory, hooks, and auto-compaction
are disabled; Recodeing's tools are bridged over SDK MCP (`mcp__recode__*`).

## OpenAI-compatible Chat Completions

`OpenAiChatProvider` sends text and function calls using a non-streaming Chat Completions request.
It keeps the returned assistant message unchanged in `Origin::wire` and replays it for the same
family. Missing token counts remain unknown; when cached prompt tokens are not separately reported,
fresh input tokens are also unknown. A different reported model is identified in `served_by`.
The agent stops before showing or using a substituted model's reply. Tests use a scripted loopback
server and cover tool round trips, malformed replies, auth and lost responses.

**Limits:** Responses are buffered up to 16 MiB. Images, documents, legacy function calls,
server-side tools, reasoning controls and non-default tempo are rejected. Provider and model
compatibility, billing, unreported routing changes, and behavior against real services have not
been verified. The adapter does not infer whether a server's model alias identifies the requested
model; a differing reported name is treated as a substitution.

## For the author of the Gemini adapter

`gemini.rs` is a placeholder. It has the final type name and
`new(ConnectionSpec, &HttpOptions) -> Result<Self, LlmError>` signature the router calls, and its
`stream` returns `LlmError::Routing("adapter not built")`. Keep the `gemini` family name and
constructor signature when replacing it.

Reuse these. They carry the rules of `AGENTS.md`, so an adapter that goes through them cannot
break the send-once rule by accident:

| Need | Use | Notes |
| --- | --- | --- |
| The key | `spec.require_key()?.expose()` | Gives `NoCredentials` with the right hint. First check `spec.auth_header()`: when it is `Some`, settings gave the connection its own credential header (`authorization`, `x-api-key`, `x-goog-api-key`, `api-key`), `spec.ready()` passes without a key, and you must not add a second credential. For a keyless server (`local`) call `spec.ready()?` and use `spec.key` if present |
| Headers | `http::set_header(&mut map, name, value, sensitive)`, `http::set_extra_headers(&mut map, &spec.headers, &[skip])` | Mark credentials sensitive: that is also what gets them removed from error text. Put keys in headers, never in the URL (Gemini: `x-goog-api-key`) |
| Sending | `transport.post_json(url, &headers, Bytes, &classify, &cancel).await?` | Serialize the body once and pass the bytes. Retries only on connect failure, 429 and 5xx; honours `retry-after` and `x-should-retry`; maps timeouts and cancellation. The error body your `classify` sees has had every sensitive request header value (8 characters or more) replaced by `[redacted]` (`http::scrub`); use `scrub` yourself on error text you take from inside a 200 stream |
| Error mapping | `http::classify_generic(&HttpFailure) -> Verdict`, `http::looks_like_context_overflow(&str)` | Wrap `classify_generic` and special-case what your provider needs. `Verdict::retry = false` vetoes a retry (billing 429s); it cannot force one |
| Reading the stream | `http::decode_sse(body, decoder, cancel) -> EventStream` with `impl FrameDecoder` | You get whole frames with `payload` already parsed: `SsePayload::Json(value)` or `SsePayload::Done` (`[DONE]`). Push `StreamEvent`s onto `out`; push `Done` and return `Flow::Finished` at the end. Invalid frames never reach you (the stream fails with `Stream`). Idle timeout, cancellation, `Repair` events and `Incomplete` are handled for you |
| A stream that ends at EOF (Gemini) | Override `FrameDecoder::eof` | Push `Done` there if you have seen the finish reason; otherwise return `Err(LlmError::Incomplete)` |
| One JSON reply instead of a stream | `body.collect(limit, &cancel).await?` | |
| Tool-call input fragments | `json::ToolInputBuffer` (`push`, `finish`) and `json::ToolInput` (`parse`, `from_value`, `block_input`, `wire_input`) | `block_input()` is what goes in `Block::ToolCall::input`. Gemini and Ollama send objects: use `ToolInput::from_value` |
| Replaying another family's tool call | `json::object_or_wrapped(&input)` | Turns an invalid (string) input into `{"INVALID_JSON": "..."}` |
| Limits, efforts, prices | `caps::caps`, `caps::lookup`, `caps::clamp_effort` | OpenAI, Google and xAI rows are in the table; check them against your reading of research file 08 |
| Tests | `tests/it/common.rs`: `TestServer::start(vec![Reply::sse(bytes, piece_size), Reply::json(status, body), ...])` | Add `mod your_adapter;` to `tests/it/main.rs`. The server records requests and can cut a stream, hang, or hang up |

Things `anthropic.rs` does that the others should match so the agent sees one behaviour:
`Start` first; `Usage` events carry running totals; `BlockEnd` after each text, thinking and
tool-call block; unknown provider items become `Block::Opaque { family, raw }` and stay in
`Origin::wire`; an error inside a 200 stream after output began is `LlmError::Stream` (not
retryable); `message.meta.usage` and `.stop` are set.

`sse::SseFramer` can also be used on its own (`push(&[u8]) -> Result<Vec<SseItem>, LlmError>`,
`finish() -> Vec<SseItem>`); the repair rules and labels are in its module documentation. It
accepts newline-delimited JSON and pretty-printed JSON with no `data:` prefixes (one
`bare_json_without_data_prefix` repair), in time linear in the body. A single line, or the data
of a single event, longer than 64 MiB ends the stream with `LlmError::Stream`.

## Not done

- The Gemini adapter. Routes to that connection resolve, but requests fail with
  `routing is not configured: adapter not built`.
- OAuth token refresh for Anthropic, and reading the `ant` CLI's profile files. An Anthropic
  token is taken from the environment once. (The ChatGPT plan sign-in does refresh; see above.)
- `count_tokens`, the models list, cache pre-warm, compaction, context editing, mid-conversation
  tool changes, per-message effort, turn-scoped system messages, structured output and
  `tool_choice`: none of these Anthropic features is wired up.
- Recovery from a 400 that names an unknown `anthropic-beta` value, and from the
  "bound to a different conversation" thinking-signature 400. Both are returned as
  `InvalidRequest` with the provider's message.
- Rate-limit headers (`anthropic-ratelimit-*`) are not parsed.
- Credentials are removed from HTTP error bodies only. Error text inside a 200 stream (an SSE
  `error` event) is passed on as the provider wrote it.
- The router trusts the settings it is given. It cannot tell which file a connection came from,
  so a project settings file that changes a built-in connection's `base_url`, or adds a header
  holding `${ANY_VARIABLE}`, would send the user's key or that variable to an address the
  project chose. Whoever merges settings files must not take `routing.connections` from a
  project the person has not approved. Nothing warns about a plain `http://` base URL on
  another machine either.
- Server-tool activity produces no stream events (there is no `StreamEvent` for it).
- The counts of a reply only grow while it arrives. For Anthropic the output is known only from
  `message_delta`; the number in `message_start` is from before the reply. The cases, shared with
  Solo, are in `crates/recode-tape/tests/recode-reply-counts-v1.json`.
- `usage.iterations` (fallback and compaction betas) is not summed into `Usage`.
- Fast-tier (`Tempo::Brisk`) requests have no price, so their cost is reported as unknown.
- Nothing here has been run against a live provider.

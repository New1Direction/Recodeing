# Use a ChatGPT plan instead of an API key

Recodeing can send its model requests through your ChatGPT plan. You sign in with ChatGPT in your
browser, and the requests are counted against the plan. No API key is involved.

This is the provider `chatgpt`. It is separate from `openai`, which uses an API key. Recodeing
never switches between the two on its own.

What was verified, and how: every step below is covered by tests that run against a local stand-in
for OpenAI's sign-in and API servers (`cargo test -p recode-llm chatgpt`,
`cargo test -p recode-server chatgpt`, `cargo test -p recode --test chatgpt_cli`). On 1 January 2027
a real plan was tried too: signing in, a few short chats with GPT-6.3 Astra, and one small task in
its [persistent mode](PERSISTENT_MODE.md). See [Limits](#limits).

## Connect

1. Start the dashboard (see [the dashboard guide](DASHBOARD.md)).
2. Open **Models** and choose **Continue with ChatGPT**.
3. Your browser opens OpenAI's sign-in page. Sign in and allow plan usage for Recodeing.
4. The browser shows a short page saying the sign-in finished. Close the tab.

The Models panel then shows the account's email and the models your plan offers.

The first sign-in needs port 1455 on your computer to be free, because OpenAI sends the browser
back to `http://127.0.0.1:1455/auth/callback`. If another program holds the port, the panel says
so; close that program and try again.

A sign-in waits ten minutes for the browser. Starting a new one cancels the one before it.

**Limits:** The browser must run on the same computer as Recodeing. There is no code to type on
another device, so this does not work over SSH without port forwarding. One ChatGPT account can be
connected at a time.

## Use it

In the dashboard, pick one of the plan's models in the Models panel.

From the command line, after signing in once through the dashboard or with `recode setup`:

```sh
recode --provider chatgpt --model gpt-6.1-sol --gate ask --booth required
```

`--model` is required. Use a model id from the Models panel; which ones exist depends on your
plan. The desktop app's settings file accepts `provider=chatgpt` in the same way.

The [persistent mode](PERSISTENT_MODE.md#with-a-chatgpt-plan) of GPT-6.3 Astra goes through OpenAI's
Codex program, because OpenAI refuses it with a plan to every other one. It needs Codex on your
computer, signed in to the same account.

If you are not signed in, the command stops and says so. It does not use `OPENAI_API_KEY`, even
when that is set.

**Limits:** `recode setup` needs a browser on the same computer too. Model ids are not checked before
the first request.

## What is sent where

| What | Where it goes |
| --- | --- |
| Your browser, to sign in | `https://auth.openai.com/api/accounts/authorize` |
| The one-time code, and later the refresh token | `https://auth.openai.com/api/accounts/oauth/token` |
| A request for OpenAI's public signing keys | `https://auth.openai.com/.well-known/jwks.json` |
| The access token, the conversation, tool definitions and tool results | `https://api.openai.com/v1/responses` |
| The access token, to list your plan's models | `https://api.openai.com/v1/models` |
| In the persistent mode: the conversation, tool definitions and tool results | To the `codex` program on your computer, which sends them to OpenAI with its own sign-in |
| The refresh token, when you disconnect | The revocation address named by `https://auth.openai.com/.well-known/openid-configuration`, and only if it is on `auth.openai.com` |

The sign-in uses PKCE and no client secret. Recodeing sends a random id for this install
(`ext_agent_host_id`) and the app name `Recodeing`. The id is made once and says nothing about you
or your computer.

Every request to `/v1/responses` has `store: false`, `stream: true`, a session-scoped
`prompt_cache_key`, and a matching `session_id` header for sticky prompt-cache routing. The system
prompt goes in `instructions` (or as a leading `developer` message in `input` for GPT-6.2+ models
so it stays inside the cached prefix). Recodeing's tools go as one group with the name `recodeing` (a `namespace`), since
OpenAI's pages ask other programs to send them that way; web search stands beside the group. These
fields are never sent, because the plan route rejects them: `background`,
`conversation`, `max_output_tokens`, `max_tool_calls`, `metadata`, `moderation`, `multi_agent`,
`previous_response_id`, `prompt`, `prompt_cache_retention`, `safety_identifier`, `service_tier`,
`temperature`, `top_logprobs`, `top_p`, `truncation`, `user`.

The access token is sent only to OpenAI's API address. A project's settings file cannot change
that address. Only your own settings file (`~/.config/recode/settings.json`) can, by setting
`routing.connections.chatgpt.base_url`, for a gateway you run yourself. Extra headers from
settings are not sent on this connection.

**Limits:** The conversation leaves your computer, as with any hosted model. Recodeing asks
OpenAI not to store responses; what OpenAI keeps is governed by OpenAI's terms, not by this
program. The dashboard reads your own settings file once, the first time the sign-in is used; a
changed address needs a restart.

## Where the sign-in is kept

One file: `~/.local/share/recode/chatgpt-auth.json` (under `RECODE_HOME/data` when that is set).
It is readable only by your user (`0600`) and is replaced in one step when it changes. It holds:

| Field | What it is |
| --- | --- |
| `host_id` | The random id for this install |
| `client_id` | The id OpenAI issued to this install at the first sign-in |
| `tokens` | The access token (about an hour), the refresh token (about thirty days, replaced at every refresh), the granted scopes, the account's id and email, and the expiry times |

Nothing is written to a project. No token is printed, logged, shown in the dashboard or sent to
the browser.

The access token is refreshed when it has less than five minutes left, and not before the time
OpenAI names in `earliest_refresh_at`. Only one refresh runs at a time, across the dashboard and
any `recode` commands, so the refresh token is never used twice.

**Limits:** The tokens are plain text in that file, protected by file permissions only. There is
no operating-system keychain. Anyone who can read your files as your user can read them. The ID
token is checked and then discarded; the email is kept only to show which account is connected.

## Disconnect

In the Models panel, choose **Disconnect** on the ChatGPT plan. Recodeing asks OpenAI to revoke
the refresh token and removes the tokens from the file. The install id and the issued client id
stay, so signing in again reuses the same registration.

If OpenAI does not confirm the revocation in eight seconds, the tokens are still removed from
your computer and the panel says that the revocation was not confirmed. To be sure, remove
Recodeing under connected apps in your ChatGPT settings.

**Limits:** Disconnecting does not delete the registration at OpenAI. To forget the install id
and client id as well, delete `chatgpt-auth.json`.

## When something goes wrong

| What you see | What it means | What Recodeing does |
| --- | --- | --- |
| "The sign-in was declined in ChatGPT" | You, or OpenAI, said no on the consent page | Stops. Nothing is stored |
| "did not allow plan usage for this app" | The sign-in worked, but the permission to use the plan (`chatgpt.tokens.use.direct`) was not granted | Stops. The account is not treated as connected |
| "The sign-in timed out" | No browser came back in ten minutes | Closes the listener |
| "The ChatGPT sign-in has ended" | OpenAI refused the refresh token for good (`invalid_grant` and similar) | Removes the tokens. Sign in again |
| "the ChatGPT plan's usage limit is reached" (`plan_refused`) | `subscription_sharing_usage_limit_exceeded` | Stops the turn. Does not retry. Does not use an API key. Check ChatGPT settings, Usage |
| "may not use its plan in this app" (`plan_refused`) | `subscription_sharing_user_not_eligible` | Stops the turn. Does not retry |
| "plan usage is not available right now" | `subscription_sharing_usage_unavailable` | Before any reply: a small number of spaced retries, as for any overloaded server. After the reply began: stops |
| A network error during refresh | OpenAI could not be reached | Keeps the tokens. Uses the current token while it still works |

A reply counts as finished only when OpenAI sends `response.completed`. A stream that ends
without it is reported as an unknown outcome and is not sent again.

A plan refusal that arrives after the model began its reply, such as the usage limit reached
part-way through, is reported with the same words as a broken stream (`stream_error`), not as
`plan_refused`: the reply may have been billed, so a [spend ceiling](REFERENCE.md#spend-ceiling)
counts its cost as unknown. Before any output it is `plan_refused` and costs nothing.

**Limits:** The wording of OpenAI's error bodies is not fully documented. A plan error in a shape
this program does not expect is reported by its HTTP status instead of by the plain-words message
above. No HTTP 429 is ever retried on this connection.

## Limits

- **Preview.** OpenAI describes ChatGPT plan usage in other apps as a preview. OpenAI can change
  or end it, and can change which requests it accepts, without notice here.
- **Plans.** OpenAI's material names Plus and Pro. Other plans are not known to work.
- **Eligibility is unverified.** Whether OpenAI accepts this app, your account or your region is
  known only when a real account tries it. If it is refused, the Models panel says so.
- **Hardly tested against the real service.** Only signing in, a few short chats with GPT-6.3 Astra and
  one small task in its persistent mode were (on 1 January 2027). For everything else, such as a plan
  that is used up, a sign-in that has run out, pictures and web search, the tests use a local stand-in
  that follows OpenAI's published pages. They show that Recodeing does what those pages say. They cannot
  show that the service does.
- **ID token signature.** The ID token's RS256 signature is checked against the keys at
  `https://auth.openai.com/.well-known/jwks.json`, along with its issuer, audience, expiry and
  nonce. That address and the algorithm come from OpenAI's general "Sign in with ChatGPT" page;
  the plan-usage pages do not name them. If the plan flow signs differently, sign-in fails
  rather than skipping the check. Keys are fetched at each sign-in and are not pinned.
- **`earliest_refresh_at`** is read as a time in Unix seconds. OpenAI's pages name the field
  without giving its type.
- **No device-code flow.** A browser on the same computer is required.
- **Port 1455** must be free for the first sign-in.
- **Output limit.** The plan route rejects `max_output_tokens`, so a reply's length is whatever
  the model decides.
- **Cost.** A plan has no price for a token. Recodeing counts the tokens at OpenAI's list price, as it
  does with a Claude plan: what the same work would cost with an API key, not what you pay. A
  [spending limit](REFERENCE.md#spend-ceiling) counts the same way. Since a reply can be as long as the
  model decides, each request is held at the longest one before it is sent. With GPT-6.3 Astra that is
  a little more than $5, so a limit below that sends nothing.
- **Switching between `openai` and `chatgpt`** in one conversation may fail: reasoning that one
  wrote is sent back encrypted, and the other may refuse it.
- **Images and web search** are sent the same way as for `openai`. Whether your plan and model
  accept them is OpenAI's decision.

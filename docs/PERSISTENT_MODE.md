# The persistent mode of GPT-6.3 Astra

You give the agent one task, and the model decides itself how long it works on it: for minutes or for
hours, up to a day. It plans, tries, looks at what came out and starts over where it has to, without
asking you to go on.

It is a mode of the model. OpenAI calls it
[persistent reasoning](https://developers.openai.com/api/docs/guides/persistent-reasoning) and offers
it as a beta. Recodeing has it with an OpenAI API key, and with a
[ChatGPT plan](#with-a-chatgpt-plan) when OpenAI's Codex program is on your computer.

## Turn it on

| Where | How |
| --- | --- |
| The app and the dashboard | Choose GPT-6.3 Astra, then **Persistent** in the effort menu beside the message box. The choice is there only when the chat's model has the mode |
| The terminal UI | `/effort persistent` |
| The command line | `--effort persistent` |

```sh
recode --full-auto --provider openai --model gpt-6.3-astra --effort persistent --max-cost 20 \
  -p "Move the billing code to the new API and make every test pass."
```

A model without the mode gets no request: Recodeing says so, and nothing is sent or saved. When you
change to such a model later, the effort goes back to the usual one, and a notice says that.

## With a ChatGPT plan

On a plan, OpenAI has this mode only in its own programs. So Recodeing sends the requests of this mode
through one of them: [Codex](https://github.com/openai/codex), which you install and sign in to once.

```sh
npm install -g @openai/codex
codex login
```

Sign in with the same ChatGPT account as in Recodeing. Then **Persistent** is in the effort menu of
GPT-6.3 Astra, and the command line has it too:

```sh
recode --full-auto --provider chatgpt --model gpt-6.3-astra --effort persistent \
  -p "Move the billing code to the new API and make every test pass."
```

Codex is only the line to the model. The agent is still Recodeing:

- The model gets Recodeing's instructions and tools, and no tool of Codex. Recodeing runs each call
  itself, in its sandbox and with your permission settings, and **Undo** works as ever.
- Your settings, skills and `AGENTS.md` for Codex stay out of it. Recodeing starts the program outside of
  your project, and without any variable of your terminal whose name says that it holds a key, a token or a
  password.
- Codex uses its own sign-in. Recodeing does not read it, and does not give Codex its own.
- A message with any other effort goes to OpenAI directly, as before, also in the same chat.

Some things are different from the mode with an API key:

- **When the line breaks off, Codex asks OpenAI again by itself**, and the turn goes on. The app says
  **Waiting** until then. What the lost part of the reply used is not told, so the cost of that reply
  is unknown. Under a spending limit no further request is sent then, and the turn ends.
- **A spending limit needs more than $5 of room for each request.** With a plan, OpenAI takes no limit on
  the length of a reply, so every request is held at the longest one before it is sent. What is counted
  afterwards is what it used, [at OpenAI's list price](CHATGPT_PLAN.md#limits).
- **The model cannot search the web in this mode.** With any other effort it can.
- **A chat with a PDF in it cannot go this way.** Recodeing says so, and nothing is sent.
- **The Codex program stays open between the messages of a chat** and takes about 100 MB of memory. It
  ends with the chat, and when you go on with another effort.
- **When OpenAI is too busy, Codex asks again for about half a minute.** After that Recodeing waits, as it
  does [with an API key](#what-is-different).

Recodeing takes the `codex` program that your terminal finds. It also looks in `~/.local/bin`,
`~/.npm-global/bin`, `~/.bun/bin`, `/opt/homebrew/bin` and `/usr/local/bin`. If yours is somewhere
else, name it in `RECODE_CODEX_PATH`.

## What is different

- **The 24 hours begin with your message.** What you add while the agent works does not make them
  longer. Your next message after its answer begins 24 new ones. When they are over the turn ends,
  what was done stays, and your next message goes on from there.
- **A message has room for 10,000 requests** in place of 100. A limit that you set, with
  `--max-requests` or [`limits.max_steps`](REFERENCE.md#turn-limits), still holds. Failed requests
  count too. When no requests are left, the agent stops without waiting for the connection.
- **The model can look at the time and wait**, for a long build for example. The clock is a tool that
  runs at OpenAI. With a ChatGPT plan the model is told the time instead, and waits with a command.
- **A reply can be as long as the model can make it**: 128,000 tokens with what it thinks. Under a
  spending limit it is as long as there is room for.
- **It waits when OpenAI cannot be reached.** When there is no connection for the next request, or
  OpenAI is too busy to take it, nothing was done with that request. The agent says so, asks again after
  two seconds and then less often, at least once a minute, and goes on when it gets an answer. The app
  says **Waiting** until then, and **Stop** ends it. It waits only after the first answer to your
  message: before that, you see the failure at once.
- **The Mac does not go to sleep by itself** while such a turn runs.

A chat that gets too long for the model is made shorter while the agent works, as in every other mode.
What you wrote stays word for word: see [Compaction](MEMORY_AND_VAULT.md#compaction).

The rest is as ever: what the agent may do, the sandbox, **Undo**, the [Thread Debugger](DEBUGGER.md),
and **Stop**, which works at any moment.

## What it costs

OpenAI says that the mode uses more tokens than the other efforts. How many is up to the model. Set a
[spending limit](REFERENCE.md#spend-ceiling), such as `--max-cost 20`: a request that could go over it
is not sent.

## Limits

- **A beta.** OpenAI writes that the API may change.
- **With an API key, a connection that drops in the middle of a reply ends the turn.** A request to a
  model is sent once: nobody knows how far the reply had come, or what it cost. What was done stays, and
  your next message goes on from there.
- **Under a spending limit, an error of OpenAI's servers (HTTP 500 and above, except 503 and 529) ends
  the turn too**, because what that request cost is not known.
- **A saved chat that you open again is on Auto**, as with every other effort. Choose **Persistent**
  again before you go on.
- **The computer has to stay on.** A Mac still sleeps when its lid is closed or its battery is empty.
  On Linux nothing keeps the computer awake.
- **Helpers have an effort of their own** and do not take over this one.
- **A [branch in the debugger](DEBUGGER.md) ends after 45 minutes**, in this mode too.
- **Only at OpenAI itself.** The same model from another provider, such as OpenRouter, has no persistent
  mode here.
- **With an API key, the model may think that it has more time than it has.** When a long chat was made
  shorter, OpenAI counts its 24 hours anew and tells the model so. Recodeing still ends the turn 24 hours
  after your message.
- **With a ChatGPT plan, only through Codex.** Sent directly, OpenAI refuses the clock that the mode needs
  ("Unsupported tool type: clock"), and without it the mode ("Include a hosted clock"). That was tried
  with a real plan on 1 January 2027.
- **Recodeing compares the e-mail address of the two sign-ins, and not the workspace.** With more than one
  workspace, Codex uses the one that it is signed in to.
- **Codex can change.** Recodeing's part was written for Codex 0.180.0, and the exact counts of a reply
  come from events that OpenAI calls internal. A version that no longer tells them, or brings tools of
  its own, ends the turn with an error that says so. That a connection broke off for the first time is only
  in the log of Codex. Without it, a call would wait for half a minute after such a break.
- **What was verified, and how:** with a ChatGPT plan the mode was tried for real on 1 January 2027, with
  Codex 0.180.0. In one small task the agent read a file, changed it, checked it with a command and
  answered. In a chat of four short messages, the third had another effort and went to OpenAI directly,
  and each answer needed the one before it. Nothing longer was tried. With an API key, the mode has not
  been tried at OpenAI's real service yet. For all else the tests use local stand-ins: one checks each
  request against OpenAI's published pages (`cargo test -p recode-llm persistent`,
  `cargo test -p recode-agent persistent`, `cargo test -p recode --test persistent_cli`), and one
  says what the Codex program says (`cargo test -p recode-llm codex`,
  `cargo test -p recode --test chatgpt_cli`).

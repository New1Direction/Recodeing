# The persistent mode of GPT-6.3 Astra

You give the agent one task, and the model decides itself how long it works on it: for minutes or for
hours, up to a day. It plans, tries, looks at what came out and starts over where it has to, without
asking you to go on.

It is a mode of the model. OpenAI calls it
[persistent reasoning](https://developers.openai.com/api/docs/guides/persistent-reasoning) and offers
it as a beta. Recodeing has it with an OpenAI API key and with a [ChatGPT plan](CHATGPT_PLAN.md).

## Turn it on

| Where | How |
| --- | --- |
| The app and the dashboard | Choose GPT-6.3 Astra, then **Persistent** in the effort menu beside the message box. The choice is there only when the chat's model has the mode |
| The terminal UI | `/effort persistent` |
| The command line | `--effort persistent` |

```sh
recode --full-auto --provider chatgpt --model gpt-6.3-astra --effort persistent \
  -p "Move the billing code to the new API and make every test pass."
```

A model without the mode gets no request: Recodeing says so, and nothing is sent or saved. When you
change to such a model later, the effort goes back to the usual one, and a notice says that.

## What is different

- **The 24 hours begin with your message.** What you add while the agent works does not make them
  longer. Your next message after its answer begins 24 new ones. When they are over the turn ends,
  what was done stays, and your next message goes on from there.
- **A message has room for 10,000 requests** in place of 100. A limit that you set, with
  `--max-requests` or [`limits.max_steps`](REFERENCE.md#turn-limits), still holds.
- **The model can look at the time and wait**, for a long build for example. The clock is a tool that
  runs at OpenAI.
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

OpenAI says that the mode uses more tokens than the other efforts. How many is up to the model.

- **With an API key** you can set a [spending limit](REFERENCE.md#spend-ceiling), such as
  `--max-cost 20`. A request that could go over it is not sent.
- **With a ChatGPT plan** the requests count against the limits of your plan. They have no price, so a
  spending limit cannot be used. When the plan's limit is reached, the turn ends and says so.

## Limits

- **A beta.** OpenAI writes that the API may change.
- **A connection that drops in the middle of a reply ends the turn.** A request to a model is sent once:
  nobody knows how far the reply had come, or what it cost. What was done stays, and your next message
  goes on from there.
- **Under a spending limit, an error of OpenAI's servers (HTTP 500 and above, except 503 and 529) ends
  the turn too**, because what that request cost is not known.
- **A saved chat that you open again is on Auto**, as with every other effort. Choose **Persistent**
  again before you go on.
- **The computer has to stay on.** A Mac still sleeps when its lid is closed or its battery is empty.
  On Linux nothing keeps the computer awake.
- **Helpers have an effort of their own** and do not take over this one.
- **A [branch in the debugger](DEBUGGER.md) ends after 45 minutes**, in this mode too.
- **Only at OpenAI itself.** The same model from another provider, such as OpenRouter, has no
  persistent mode here.
- **What was verified, and how:** the tests use a local stand-in that checks each request against
  OpenAI's published pages (`cargo test -p recode-llm persistent`,
  `cargo test -p recode-agent persistent`, `cargo test -p recode --test persistent_cli`). They show
  that Recodeing does what those pages say. Nothing has been sent to OpenAI's real service yet, and
  its pages do not say whether a ChatGPT plan accepts this mode from another program. If it does not,
  the message says so, and another effort works.

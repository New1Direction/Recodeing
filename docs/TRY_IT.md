# Quickstart

**The frontier coding agent you actually own.** This guide takes you from nothing to a first task in the terminal or the Mac app, on macOS or Linux.

> **Quick summary**
> 1. **Install:** `curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh`
> 2. **Connect:** Run `recode` (auto-detects your signed-in Claude, ChatGPT, or Gemini plan, or run `recode setup`)
> 3. **Build:** Open **Recodeing.app** (macOS), run `recode` in any repo, or run `recode desktop` for the Browser Studio.

## 1. Install

```sh
curl -fsSL https://raw.githubusercontent.com/New1Direction/Recodeing/main/install.sh | sh
```

This puts `recode` in `~/.local/bin` and adds one line to your shell's startup file. On a Mac it
also puts `Recodeing.app` in `~/Applications`. Open a new terminal and check:

```sh
recode --version
```

## 2. Look around with no API key

```sh
recode desktop --demo
```

A window opens (in Chrome, Edge, Arc or Chromium if you have one, or your browser). If nothing
opens, open the link the terminal prints. Click **Build TTL cache & rate limiter**. The replies
are scripted and no model is contacted, so this shows the interface, not how good the agent is.
Watch the tool calls, the diff and the receipt at the end of the turn. Press Ctrl-C in the
terminal when you are done; that also removes the demo's temporary project.

No terminal handy? The [browser version](https://new1direction.github.io/Recodeing/app/) runs a
sample project in the tab.

**The Mac app** opens the same demo until you give it a project and a model
([how](DASHBOARD.md#the-mac-app)). The copy the installer puts in `~/Applications` opens
normally. The app is not notarized by Apple yet, so a copy you download from the Releases page
in a browser is blocked the first time: try to open it, then go to System Settings, Privacy &
Security, and click **Open Anyway**.

## 3. Connect a model

Usually there is nothing to do. The first time you run `recode`, it looks for a plan you are
already signed in to on this computer: a Claude plan through Claude Code (`claude`), a ChatGPT
plan Recodeing was signed in to before, or a Gemini plan through the Gemini CLI (`gemini`). It
connects each one it finds, keeps the first as your default, and says which. With none found, it
asks one question:

```text
Sign in to Recodeing:
  1) Claude plan   Claude Code is not signed in: run `claude` and log in
  2) ChatGPT plan  sign in with your browser
  3) Gemini plan   the Gemini CLI is not installed
  4) API key       paste a key from Anthropic, OpenAI, Google, DeepSeek or OpenRouter
Choose 1-4 (Enter to stop):
```

`recode setup` asks the same question whenever you want to change. The ChatGPT choice opens your
browser once. An API key does not show as you paste it and goes to a file only you can read; you
can set the usual environment variable instead (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`,
`GEMINI_API_KEY` or `OPENROUTER_API_KEY`). `recode setup --check` lists providers, keys and local
model servers (Ollama on port 11434, LM Studio on 1234) without asking anything.

A ChatGPT sign-in that belongs to another program, such as Codex, is not borrowed: when one of the
two renewed it, the other would be signed out. A Claude or Gemini plan is used through its own
command-line tool; Recodeing runs the tool and never reads its credentials.

| You have | Start with |
| --- | --- |
| An Anthropic key | `recode` (the model defaults to `claude-sonnet-5-5`) |
| An OpenAI key | `recode --provider openai --model MODEL` |
| A Gemini key | `recode --provider gemini` (the model defaults to `gemini-4-hydrogen`) |
| An OpenRouter key | `recode --provider openrouter --model PROVIDER/MODEL` |
| A local server | `recode --provider local --model MODEL_ID` ([below](#a-local-model)) |
| A Claude plan | `recode` finds it; `--provider claude-agent` picks it by hand (model `opus` unless you name one) ([setup](CLAUDE_AGENT.md)) |
| A Google / Gemini plan | `recode --provider gemini-agent` ([setup](GEMINI_AGENT.md)) |
| A ChatGPT plan | `recode setup`, then choose it, or the dashboard's Models panel ([setup](CHATGPT_PLAN.md)) |

The local provider uses `http://localhost:11434/v1` unless you set `RECODE_LOCAL_CHAT_URL` to
another port on this machine. Model calls are billed by your provider, or count against your plan.

### A local model

No key and no plan: run the model on this machine with [Ollama](https://ollama.com).

```sh
OLLAMA_CONTEXT_LENGTH=32768 ollama serve   # leave it running
ollama pull qwen3:8b                       # then, in a second terminal
recode setup --check                       # lists the models Ollama has
recode --provider local --model qwen3:8b
```

Give the model a context window of at least 32,768 tokens. Recodeing's instructions and tools
come to about 5,000 tokens before your task, and Ollama's default window can be as small as
4,096. A server whose window is too small keeps only the end of each request, and says nothing.
The model then answers without the instructions or your task. Recodeing compares what the server
reports it read with what it sent, and stops with `context_overflow` when most of the request
was dropped. With the Ollama app, set the context length in its settings instead of the
variable. In LM Studio, raise the model's context length before loading it.

A small model is slower and makes more mistakes than a hosted one. On a 16 GB M4 Mac,
`qwen3:8b` fixed a one-line off-by-one with `--full-auto` in about eight minutes, after three
edits that did not apply. A model that has no price in Recodeing's table has no known cost, so
under a [spend ceiling](REFERENCE.md#spend-ceiling) none of its requests is sent. To keep a
ceiling for your hosted models and still run local ones, tell Recodeing that local requests are
free in your settings file:

```json
{ "routing": { "connections": { "local": { "kind": "openai-chat", "price": { "input": 0, "output": 0 } } } } }
```

## 4. Give it one real task

Pick a project you know, with a clean `git status`, and make a branch:

```sh
cd /path/to/your/project
git switch -c try-recodeing
recode
```

By default it edits files and runs commands inside the project without asking, and commands run in
the OS sandbox with no network. Start it with `recode --gate ask` to approve each change and each
command. Ask for something small you can check, for example:

> Find one function with no test, write a test for it and run the tests.

At the end of the turn, read the receipt: it says whether a check ran and whether it passed.
Then read `git diff` and `git status` yourself. `/quit` leaves. To throw the work away:

```sh
git stash -u              # sets aside every uncommitted change, new files too
git switch -
git branch -D try-recodeing
```

`git stash drop` deletes the set-aside copy once you are sure.

Prefer a visual window, full-stack **✨ New App** builder, **remote agents**, or **📱 QR Phone Pairing**? Open `Recodeing.app` on macOS or run `recode desktop` in your project folder — see [App Studio, remote agents & Phone](STUDIO_AND_CLOUD.md).

## 5. Tell us how it went

Fill in the [first-run form](https://github.com/New1Direction/Recodeing/issues/new?template=first-run.yml).
It takes a minute. The most useful answers are where you got stuck, the exact error line, and
whether you would use it again. `recode --doctor` makes no model call and reports your setup;
read its output before you paste it. For a security problem, follow
[SECURITY.md](../SECURITY.md) instead of filing an issue.

## Remove it

Delete `~/.local/bin/recode` and, on a Mac, `~/Applications/Recodeing.app`. Remove the line under
`# Added by the Recodeing installer` from your shell's startup file. Saved conversations and keys
are in `~/.local/share/recode`, settings in `~/.config/recode`, and a cache in `~/.cache/recode`.
The Mac app keeps its settings in `~/Library/Application Support/Recodeing`.

## Limits

- The demo is scripted. It shows the interface and the receipt, not model quality.
- The sandbox limits writes and network, not reads. Your model provider receives the
  conversation and the project context it needs. See [Safety](SAFETY.md).
- The local and OpenRouter connections were tested against a scripted server, not real
  services. Reports from real model servers are welcome.
- `recode setup` hides the key by turning the terminal's echo off, and turns it back on when it
  finishes, fails or gets Ctrl-C. If the terminal cannot turn echo off, setup refuses and asks
  you to set the environment variable. If setup is killed some other way while it waits for the
  key, run `stty echo` to see what you type again.
- No Windows build. The Mac app is signed ad hoc, not notarized.
- How this guide was checked: each command was compared with the help text of `recode` 0.9.0,
  and `recode dashboard --demo` was started on macOS with a scratch home folder and served its
  page. The steps that call a real model were not run for this guide.

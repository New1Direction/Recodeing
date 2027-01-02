# Settings and environment variables

Every setting with its default, and every `RECODE_*` environment variable. The guides explain the
features; this page is for looking up a name.

Your settings are in `~/.config/recode/settings.json` (or `$RECODE_HOME/config/settings.json`). The file
is JSON, and comments are allowed. Every setting may be left out, and an empty file works. A project can
have its own `.recode/settings.json`, and its values win over yours, except those that
[wait until you trust the file or are never applied](REFERENCE.md#trust-a-projects-settings-file).

In the tables, `ui.theme` means `{"ui": {"theme": …}}`. `<name>` is a name that you choose, and `[]` is one
entry of a list. The default is what holds when the file does not say, written as in the file. "Not set"
means that there is no value; the text then says what happens. "Required" means that an entry without it
stops the settings from loading. "No effect" means that this version reads the setting and does nothing
with it; a run says so when you set one.

## Models and connections

The names under `routing.connections` that are read are `anthropic`, `openai`, `gemini`, `openrouter`,
`deepseek`, `local` and `chatgpt`. For `chatgpt` only `base_url` is read.

| Setting | Default | What it does |
| --- | --- | --- |
| `routing.connections.<name>.kind` | required | What the server speaks: `anthropic`, `openai-responses`, `openai-chat`, `gemini` or `mock`. It has to be there, but the name of the connection decides, whatever this says |
| `routing.connections.<name>.base_url` | not set | Where requests go. Not set: the provider's own address, or `http://localhost:11434/v1` for `local`. A variable such as `ANTHROPIC_BASE_URL` or `RECODE_LOCAL_CHAT_URL` comes first |
| `routing.connections.<name>.key_env` | not set | The name of one more environment variable that holds the key. `openrouter` and `local` do not read it |
| `routing.connections.<name>.headers` | `{}` | More HTTP headers. `${NAME}` in a value stands for an environment variable |
| `routing.connections.<name>.script` | not set | The file of a scripted connection. No connection of this version reads it; use `--mock` |
| `routing.connections.<name>.price.input` | required | What a million input tokens cost, in millionths of a dollar, for a model without a known price ([spend ceiling](REFERENCE.md#spend-ceiling)). `price` itself may be left out |
| `routing.connections.<name>.price.output` | required | The same for output tokens |
| `routing.connections.<name>.price.cache_read` | not set | The same for tokens read from the provider's cache. Not set: as `input` |
| `routing.connections.<name>.price.cache_write` | not set | The same for tokens written to the provider's cache. Not set: as `input` |
| `routing.channels.<name>.model` | required | The model for one use, as `connection/model`. The name is `needle`, for helpers that search code, or `ear`, which has no effect |
| `routing.channels.<name>.effort` | not set | How hard that model thinks: `none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`, or `persistent`, which only [GPT-6.3 Astra](PERSISTENT_MODE.md) has |
| `routing.channels.<name>.max_output_tokens` | not set | The longest reply of that model, in tokens. At least 1 |
| `routing.needle` | `false` | Helpers use a small fast model of the same provider when `routing.channels` names none. Also `--needle` |
| `routing.on_refusal` | not set | The model that answers when yours declines: a connection or `connection/model` ([on refusal](REFERENCE.md#on-refusal-another-model-answers)). Not set: the turn ends |
| `anthropic.api_version` | not set | The `anthropic-version` header. Not set: `2023-06-01`. `ANTHROPIC_API_VERSION` comes first |
| `anthropic.thinking.mode` | not set | How Claude models think over the API: `adaptive`, `budget_tokens` (also `enabled`) or `off` (also `disabled`). Not set: as the model does by default, or `budget_tokens` when a budget is set |
| `anthropic.thinking.budget_tokens` | not set | How many tokens the mode `budget_tokens` may think. At least 1024, and less than the longest reply |
| `gain.default` | `"warm"` | No effect. How much model a new conversation gets: `clean`, `warm`, `hot` or `overdrive` |
| `gain.modes.<name>.model` | required | No effect. The model of one of those four |
| `gain.modes.<name>.effort` | not set | No effect. Its effort: `none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max` or `persistent` |
| `gain.modes.<name>.max_output_tokens` | not set | No effect. Its longest reply |

## Permissions

| Setting | Default | What it does |
| --- | --- | --- |
| `gate.mode` | `"ask"` | What the agent does without asking: `ask`, `workspace` or `free`. A run with no `--gate` and no `gate.mode` in your own file uses `workspace`, not `ask`. `bypass` is refused |
| `gate.rules[].tool` | required | The tool a rule is about. `*` stands for any characters. The first rule that matches decides |
| `gate.rules[].action` | required | `allow`, `ask`, `reject`, or `delegate` to a program |
| `gate.rules[].matches` | `{}` | Fields of the call that have to match: a text with `*`, a `/regular expression/`, a value or a list of them |
| `gate.rules[].context` | not set | `main` for the main agent only, `overdub` for helpers only. Not set: both |
| `gate.rules[].to` | not set | The program that a `delegate` rule asks. Its exit status decides: 0 allows, 1 asks, 2 or more rejects |
| `gate.rules[].message` | not set | What a `reject` rule tells the model |
| `gate.hooks[].event` | required | When [a hook](REFERENCE.md#hooks) runs: `UserPromptSubmit`, `PreToolUse`, `PostToolUse` or `Stop` |
| `gate.hooks[].command` | required | The shell command, run outside the sandbox |
| `gate.hooks[].matcher` | not set | A regular expression for the whole tool name. Not set: every tool |
| `gate.hooks[].timeout_ms` | `30000` | How long the hook may take, in milliseconds |
| `gate.guarded_files` | `[]` | More files the agent may never write, as patterns, on top of the built-in list |
| `gate.unguarded_files` | `[]` | Patterns taken off the built-in list |
| `gate.deny_secret_reads` | `false` | The agent may not read or search files that hold secrets. Also `--no-secret-reads` |
| `gate.hide_credentials` | `true` | On macOS, commands in the sandbox cannot read the credential stores in your home folder, such as `~/.ssh` |
| `gate.dev_allowlist` | `false` | In `workspace` mode, common read-only and test commands run without a question and other commands ask. `--gate dev` is this |
| `gate.block_git_push` | `false` | Refuse `git push` and other commands that send commits away. Also `--no-push` |
| `gate.block_giant_dumps` | `false` | Refuse commands with endless output, such as `env` or `cat` on a lock file |

## Sandbox for commands

| Setting | Default | What it does |
| --- | --- | --- |
| `booth.mode` | `"required"` | `required`: a command runs in the sandbox or not at all. `auto`: without it where there is none, and the run says so. `off`: with your ordinary permissions |
| `booth.network` | `"deny"` | What commands in the sandbox may reach: `deny` nothing, `loopback` this computer, `allow` everything. [Your answer for a folder](REFERENCE.md#network-of-a-folder) stands above it |
| `booth.writable` | `[]` | More folders that commands may write, besides the project and the temp folders. They have to exist |
| `booth.env_allow` | `[]` | More [environment variables for commands](REFERENCE.md#more-variables-for-commands), by exact name |
| `booth.report_shell_changes` | `true` | Tell the model which files a command added, changed or deleted |
| `booth.protect_git_dir` | `false` | On macOS, commands cannot write in `.git`, so they cannot commit. On Linux a run with it does not start |

## Tools and the web

| Setting | Default | What it does |
| --- | --- | --- |
| `tools.disable` | `[]` | Tools to take away, with `*` for any characters. `builtin:` in front leaves the tools of MCP servers alone |
| `tools.enable` | `[]` | Offer only these tools. Empty: all of them. `tools.disable` wins |
| `tools.output_head_bytes` | `16384` | How much of a command's output the model gets from its start. While this and `output_tail_bytes` are both at their defaults and no maximum is set, a run keeps 12 KiB in all: 4 from the start and 8 from the end |
| `tools.output_tail_bytes` | `49152` | How much it gets from the end |
| `tools.max_command_output_bytes` | not set | The most it gets in all, a third from the start and the rest from the end. At least 512. Also `--max-output-bytes` |
| `tools.command_yield_ms` | `120000` | No effect. When a command would move to the background |
| `tools.read_max_bytes` | `262144` | No effect. The largest file `read_file` would return |
| `web.search` | `"provider"` | The search service of the riff tool `search_web`: `brave`, `tavily`, `exa` or `searxng`. `provider` and `none` name no service. `provider`, only when you write it out, asks the model provider for its own paid search tool ([web search](TOOLS.md)) |
| `web.search_key_env` | not set | The name of the environment variable that holds the search service's key |
| `web.search_url` | not set | The address of the search service. `searxng` needs it |
| `web.allow_private_addresses` | `false` | `fetch_page` may also read addresses of your own computer and network |
| `web.fetch_max_bytes` | `5242880` | The most `fetch_page` downloads (5 MiB) |

## MCP servers

See the [MCP guide](MCP_GUIDE.md). A server has either `command` or `url`.

| Setting | Default | What it does |
| --- | --- | --- |
| `mcp.servers.<name>.command` | not set | The program of a server on this computer |
| `mcp.servers.<name>.args` | `[]` | Its arguments |
| `mcp.servers.<name>.env` | `{}` | Its environment variables. `${NAME}` and `${NAME:-default}` stand for yours |
| `mcp.servers.<name>.url` | not set | The address of a server that is reached over HTTP |
| `mcp.servers.<name>.headers` | `{}` | HTTP headers for it, with `${NAME}` as above |
| `mcp.servers.<name>.include_tools` | `[]` | Offer only these of its tools, with `*` for any characters. Empty: all of them |
| `mcp.servers.<name>.disabled` | `false` | Keep the definition; a run that selects the server is refused |
| `mcp.servers.<name>.deferred` | `false` | Meant for finding its tools on demand, which this version cannot do: a run that selects the server is refused |
| `mcp.startup_timeout_secs` | not set | How long a server may take to list its tools, from 1 to 120 seconds. Not set: 30 |
| `mcp.start` | `"on_demand"` | When a selected server starts: `on_demand`, at the first call of one of its tools if they are known from the last day, or `now`, before the first request |

## Riffs

See [Riffs](RIFFS.md).

| Setting | Default | What it does |
| --- | --- | --- |
| `riffs.builtin` | `true` | Offer the built-in riffs and their tools. Also `--builtin-riffs on` or `off` |
| `riffs.suggest` | `true` | Tell the model, or you, when a request fits a riff |
| `riffs.web` | `false` | Offer `search_web` and `fetch_page`. Also `--riff-web on` or `off` |
| `riffs.images` | `"auto"` | Where pictures come from: `gemini`, `drawn` on this computer, or `auto`, which is Gemini when there is a key |
| `riffs.image_key_env` | not set | The name of the environment variable that holds the image key. Not set: `GEMINI_API_KEY`, then `GOOGLE_API_KEY` |
| `riffs.image_model` | not set | Another image model |
| `riffs.image_url` | not set | A gateway for pictures that speaks the same format |
| `riff_dirs` | `[]` | More folders to look for riffs in |

## Limits of a run

| Setting | Default | What it does |
| --- | --- | --- |
| `limits.max_steps` | not set | [Model requests in one turn](REFERENCE.md#turn-limits). Not set: 100, which some modes and `--max-requests` raise. A number here holds against all of them |
| `limits.max_parallel_tools` | `8` | Tool calls at the same time. `--ultraspeed` makes it at least 16 |
| `limits.max_overdub_depth` | `1` | `0` allows no helper agents. A number above 1 changes nothing |
| `limits.idle_timeout_ms` | `300000` | Give up a request when the provider sends nothing for this long, in milliseconds |
| `limits.max_identical_failures` | not set | End the turn when the same call has failed this often in a row. Not set: never |
| `limits.max_cost_micro_usd` | not set | [The spend ceiling](REFERENCE.md#spend-ceiling) of a conversation, in millionths of a dollar. Not set: none |
| `limits.dashboard_ask_timeout_ms` | `15000` | How long the dashboard's Oracle and Librarian wait for a model before they answer from a local search |
| `bounce.enabled` | `true` | Shorten the older part of a conversation when it nearly fills the model's context |
| `bounce.threshold_percent` | `90` | How full it is then, in percent. Also `--compact-at`. `--ultraspeed` uses 65 when no settings file sets this or `bounce.enabled` |
| `bounce.mode` | `"deterministic"` | `deterministic`: pointers into the saved conversation, without a model. `llm`: a summary by a model. Also `--compact-mode` |

## Thread Debugger

| Setting | Default | What it does |
| --- | --- | --- |
| `debugger.record` | `true` | Write down when each step of a saved conversation happened, which the [Thread Debugger](DEBUGGER.md) shows. It stays on this computer. `false`: the timeline has only what the conversation itself has |
| `debugger.keep_gb` | `5` | How much room all recordings together may take, in GiB. When it is more, those that nobody used for the longest time are [deleted](DEBUGGER.md#what-is-kept-and-where), once a day. `0`: only that of the conversation at hand stays. The conversations themselves are never deleted |

A project's own settings file has no say in these.

## Helpers and checks

| Setting | Default | What it does |
| --- | --- | --- |
| `ui.subagent_provider` | not set | The provider of helper agents. Both this and the model have to be set. Not set: helpers use the main model |
| `ui.subagent_model` | not set | The model of helper agents |
| `ui.verify_command` | not set | A shell command that checks the work of a helper that edits, in its temporary copy, for at most 60 seconds. `auto` picks one by the project's files. Not set: no check |
| `ui.verify_max_retries` | not set | How often the helper may try again after a failed check, 1 to 3. Not set: 2 |
| `ui.verify_in_sandbox` | `false` | Whether that check runs in the sandbox. Where the sandbox cannot be had, it does not run, and the turn ends and says why. `false`: on your machine as you, with the variables that commands get |
| `ui.escalation_provider` | not set | The provider of the model that tries when the helper's work still fails. Both this and the model have to be set |
| `ui.escalation_model` | not set | That model |
| `ui.external_cli_worker` | not set | Give helpers' work to another program: `claude` or `codex` |
| `ui.decider_url` | not set | A service on this computer that chooses how a prompt is handled in the dashboard's Auto mode. Not set: `http://127.0.0.1:8000/v1/systemone` |
| `ui.decider_threshold` | not set | How sure it has to be, from 0.50 to 0.99. Not set, or out of range: 0.75 |
| `players.<name>.description` | `""` | No effect. One line about a named agent |
| `players.<name>.model` | not set | No effect. Its model, as `connection/model` |
| `players.<name>.effort` | not set | No effect. Its effort: `none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max` or `persistent` |
| `players.<name>.instructions` | `""` | No effect. What it is told |
| `players.<name>.replace_prompt` | `false` | No effect. Whether that replaces the usual instructions |
| `players.<name>.tools` | not set | No effect. The tools it may use |

## Terminal and dashboard

| Setting | Default | What it does |
| --- | --- | --- |
| `ui.default_provider` | not set | The provider when you name none. The Models panel and `recode setup` write it. Read from your own file only |
| `ui.default_model` | not set | The model when you name none, for that provider. Read from your own file only |
| `ui.custom_models[].provider` | required | The provider of a model that you add to `/model` and the dashboard's list |
| `ui.custom_models[].model` | required | Its ID |
| `ui.custom_models[].label` | not set | The name to show for it |
| `ui.theme` | not set | [The theme](THEMES_AND_MODS.md), by its ID. Not set: `prism` |
| `ui.font` | not set | The dashboard's font: `clean-sans`, `geometric`, `editorial` or `studio-mono`. Not set: the theme's |
| `ui.show_thinking` | `true` | Show the model's thinking in the terminal UI. Elsewhere it is shown only when a file says `true`, or with `--thinking` |
| `ui.check_updates` | `true` | Look for a new version at most once a day, in sessions with a person |
| `ui.recent_workspaces` | not set | Projects opened lately. The dashboard writes the list |
| `ui.worktree_auto_prune_days` | not set | How many days a clean worktree is left alone before `recode worktrees prune` removes it. Not set: 7. Read from your own file only |
| `ui.delivery` | `"punch_in"` | No effect. When a message sent during a turn arrives: `punch_in` after the current step, `line_up` after the turn |
| `ui.notifications` | `true` | No effect. Desktop notifications |
| `ui.sound` | `false` | No effect. Sounds |
| `ui.leader` | `"ctrl+x"` | No effect. The first key of a key sequence |
| `ui.keymap[].keys` | required | No effect. The keys of a binding |
| `ui.keymap[].command` | required | No effect. The command they run |

## Other settings

| Setting | Default | What it does |
| --- | --- | --- |
| `tape.enabled` | `true` | No effect. Conversations are recorded, whatever this says; `--no-save` turns it off for a run |
| `tape.redact` | `true` | No effect. Text that looks like a credential is taken out before a conversation is saved, whatever this says |
| `tape.hmac_key_env` | not set | No effect. The name of the variable with a key to seal the record |
| `rack_dirs` | `[]` | No effect. More folders with tools |
| `pedals.<name>.command` | `[]` | No effect. The program of a pedal, which would see and change tool calls |
| `pedals.<name>.env` | `{}` | No effect. Its environment variables |
| `pedals.<name>.disabled` | `false` | No effect. Leave it out |
| `pedals.<name>.override` | `false` | No effect on a run. Two definitions of one name stop the settings from loading unless the second says `true` |

## Environment variables

A flag comes before its variable, and a variable before the setting.
Commands that the agent runs do not get these variables. The keys and addresses of providers, such as
`ANTHROPIC_API_KEY`, have their own names, which [the guides](README.md) give.

### Variables you may set

| Variable | What it does |
| --- | --- |
| `RECODE_HOME` | One folder for settings, data and cache (`config`, `data` and `cache` in it), in place of the usual three |
| `RECODE_MODEL` | The model, as `--model` |
| `RECODE_FAST_MODEL` | The model of helper agents and of summaries, as `--fast-model` |
| `RECODE_SUBAGENT_PROVIDER`, `RECODE_SUBAGENT_MODEL` | As `ui.subagent_provider` and `ui.subagent_model`. The dashboard's agents get what is chosen on the page instead |
| `RECODE_SECOND_EAR` | `1` has a second model review what a turn changed, as `--second-ear`. The dashboard does so whenever helpers have another model, unless this is `0` |
| `RECODE_SECOND_EAR_PROVIDER`, `RECODE_SECOND_EAR_MODEL` | The second model of that review. Not set: the model of helpers |
| `RECODE_VERIFY_CMD`, `RECODE_VERIFY_MAX_RETRIES` | As `ui.verify_command` and `ui.verify_max_retries` |
| `RECODE_VERIFY_SANDBOX` | As `ui.verify_in_sandbox`: `1` or `true` |
| `RECODE_ESCALATION_PROVIDER`, `RECODE_ESCALATION_MODEL` | As `ui.escalation_provider` and `ui.escalation_model` |
| `RECODE_EXTERNAL_WALKAWAY` | By default Walk Away uses the built-in `recode` agent. Setting this to `1` before starting the dashboard allows `claude`, `codex` and `opencode`. External programs cannot guarantee the same sandbox or spending limits. |
| `RECODE_EXTERNAL_CLI_WORKER` | As `ui.external_cli_worker` |
| `RECODE_MAX_COST_MICRO_USD` | A spend ceiling, in millionths of a dollar. The lower of this and `limits.max_cost_micro_usd` holds. Set for the dashboard, it also bounds each remote agent and Walk Away run. A value that is no such number stops the run |
| `RECODE_ANTHROPIC_THINKING`, `RECODE_THINKING` | As `anthropic.thinking.mode`. The first of the two that is set counts |
| `RECODE_THINKING_BUDGET` | As `anthropic.thinking.budget_tokens` |
| `RECODE_ANTHROPIC_REFUSAL_FALLBACK` | `1` lets Anthropic answer a declined request with another of its models. The answer says so |
| `RECODE_LOCAL_CHAT_URL` | The address of the `local` connection, on this computer only. Not set: `http://localhost:11434/v1` |
| `RECODE_CLAUDE_PATH`, `RECODE_GEMINI_PATH`, `RECODE_CODEX_PATH` | Where the `claude`, `gemini` or `codex` program is, when it is not on your `PATH`. Codex is used only for the [persistent mode with a ChatGPT plan](PERSISTENT_MODE.md#with-a-chatgpt-plan) |
| `RECODE_CHROME_BIN` | The Chrome, Chromium or Edge that looks at pages. Not set: one that is installed. One in the project or a temporary folder is used only when it is named here |
| `RECODE_NODE_BIN` | The Node.js, 24 or newer, that runs [Linux sandboxes](SANDBOX.md) |
| `RECODE_MEMORY_DIR` | Where conversations are written as text files, as `--memory-dir`. Not set: `memory` in the data folder |
| `RECODE_PREFERENCES_DIR` | Where the dashboard saves which of several results you kept. Not set: `preferences` in the data folder |
| `RECODE_APPS_DIR` | Where the dashboard puts new apps. Not set: `~/RecodeingApps` |
| `RECODE_PROJECTS_DIR` | Where the dashboard puts repositories that it downloads. Not set: `~/projects` |
| `RECODE_NO_UPDATE_CHECK` | `1` stops the daily look for a new version. So do `CI` and `GITHUB_ACTIONS` |
| `RECODE_NO_MODEL_CHECK` | `1` stops the dashboard and the terminal from asking your connected accounts for their models by themselves. **Refresh** in the Models panel still asks. See [which models are offered](DASHBOARD.md#which-models-are-offered) |
| `RECODE_PRESS_AUTOSTART` | `0` keeps the Pressings server from being started when it is needed |
| `RECODE_BOTS` | `0` turns bots off in the dashboard. They are on in a real session and off in a demo, where `1` turns them on |
| `RECODE_BOTS_FASTDB` | `1` turns on the fail-open `fastDB` shadow mirror (`<data>/bots/bots.fastdb`) for `bot_runs` and `bot_events`. Off by default; SQLite `bots.db` stays primary |
| `RECODE_BOTS_FASTDB_SYNC` | Sync mode for the `fastDB` shadow mirror: `normal` (default; flushes at checkpoints) or `full` (`F_FULLFSYNC` / `fdatasync` on every commit) |
| `RECODE_LABS` | `1` or `0` turns the features on the Labs page on or off for this run. The page cannot change it then |
| `RECODE_COMPUTER_USE` | `1` turns on capability-gated background macOS window capture without changing `<data>/computer-use.json` |
| `RECODE_MAX_CONCURRENT_AGENTS` | How many agents the dashboard runs at once, from 1 to 32. Not set: 4 |
| `RECODE_BIND_ADDR` | The IP address that the dashboard listens on, as `recode cloud serve --bind`. Not set, or not an address: `127.0.0.1`. Any other lets other computers reach it, where the token is all that keeps them out |
| `RECODE_ALLOWED_ORIGINS` | The `https://` addresses under which a browser may open the dashboard, with commas between them |
| `RECODE_TOKEN_FILE` | The file with the dashboard's token. It is made when there is none, and holds at least 32 hexadecimal digits |
| `RECODE_FLEET_URL` | The address of a hosted fleet for remote agents, when the dashboard has none saved |
| `RECODE_NOTIFY_URL`, `RECODE_NOTIFY_TOKEN` | Where bots send alerts, and a token for it. `cloud.env` in the settings folder comes first ([Cloud](CLOUD.md)) |
| `RECODE_BOTS_WEBHOOK_SECRET` | The name that the page suggests for a webhook's secret. It is read when you give a bot this name |
| `RECODE_UI_DIR` | A folder with the dashboard's own files, to [change the page](DASHBOARD.md) without a new build |

The installers, the npm package and, for the last one, a build from source read these:

| Variable | What it does |
| --- | --- |
| `RECODE_VERSION` | The release to install, such as `v1.31.0`. Not set: the latest; for the npm package, its own |
| `RECODE_INSTALL_DIR` | Where `recode` goes. Not set: `~/.local/bin` |
| `RECODE_APP_DIR` | On a Mac, where the app goes. Not set: `~/Applications` |
| `RECODE_NO_APP` | `1` leaves the app out on a Mac |
| `RECODE_NO_MODIFY_PATH` | `1` leaves your `PATH` alone |
| `RECODE_WSL_DISTRO` | On Windows, the Linux distribution to use. Not set: the default one |
| `RECODE_DOWNLOAD_URL` | A copy of a release to install from. The checksum comes from there too, so it has to be a place you trust |
| `RECODE_REPO` | On Windows and for the npm package, the GitHub repository to download from |
| `RECODE_NATIVE_SANITIZE` | Check the C and C++ parts with these sanitizers, such as `address,undefined` |

### Variables that your programs get

| Variable | Who gets it |
| --- | --- |
| `RECODE_AGENT` | Every command that an agent runs: `recode`, or `recode-solo` from [Solo](SOLO.md) |
| `RECODE_BOX_SLUG` | An app that a bot keeps running: its short name |
| `RECODE_RELEASE_COMMIT` | A bot's `stage_command`: the commit to release |
| `RECODE_DEPLOYMENT_ID` | A bot's `promote_command`: what `stage_command` named |
| `RECODE_PREVIOUS_DEPLOYMENT_ID` | A bot's `rollback_command`: what to go back to |

### Internal variables

Recodeing's own parts and tests use these. They can change in any version, so do not set them.

| Variable | Why it is internal |
| --- | --- |
| `RECODE_SWARM_API_URL`, `RECODE_SWARM_API_TOKEN`, `RECODE_SWARM_ID`, `RECODE_SWARM_MEMBER` | The dashboard tells its agents how to reach it, and which member of a swarm they are |
| `RECODE_CHAT_VISUALS` | The dashboard tells its agent that the page draws charts and diagrams |
| `RECODE_INITIAL_TAKE` | The dashboard that `/web` in the terminal starts opens the same conversation |
| `RECODE_BOT_RUN_DIR` | The folder of one run of a bot, for the shell that starts it |
| `RECODE_ORB_PROMPT`, `RECODE_ORB_MAX_COST`, `RECODE_ORB_BRANCH`, `RECODE_ORB_BUNDLE_IN`, `RECODE_ORB_BUNDLE_OUT`, `RECODE_ORB_BEGAN`, `RECODE_BUNDLE_B64` | What a remote agent is given in its container |
| `RECODE_ORB_WORK`, `RECODE_ORB_PATIENCE` | The folder of a remote agent and the seconds it has to stop. Only tests set them |
| `RECODE_ORBD_PROXY`, `RECODE_EGRESS_PROFILE` | Given to the program that does a walk-away run. No part of Recodeing reads them |
| `RECODE_WALKAWAY_RUN_ID` | The same. With it `recode` ends with an error when something was refused because nobody could be asked, also at a level that was chosen |
| `RECODE_SOLO_RUN` | Solo marks what it starts, to find what is left over |
| `RECODE_INSTALL_CHANNEL` | The npm package sets it. Nothing reads it |
| `RECODE_INPUT_ALLOWED_ASSOC`, `RECODE_INPUT_COMMENT_ON_PR`, `RECODE_INPUT_MAX_REQUESTS`, `RECODE_INPUT_MAX_USD`, `RECODE_INPUT_MODE`, `RECODE_INPUT_MODEL`, `RECODE_INPUT_PROMPT`, `RECODE_INPUT_PROVIDER`, `RECODE_INPUT_PUSH_CHANGES`, `RECODE_INPUT_SANDBOX`, `RECODE_INPUT_VERIFY` | How the GitHub Action hands its inputs to its script. Set the inputs of the Action |
| `RECODE_SANDBOX_DRIVER` | Another program in place of the one that runs Linux sandboxes, for tests |
| `RECODE_LIVE_STREAM_DIR` | Another folder for the live output of commands. The agent and the dashboard need the same one |
| `RECODE_BOX_NO_SYSTEMD` | Keeps a bot's app from being a systemd service, to try that case on Linux |
| `RECODE_DETECT_HOME`, `RECODE_DETECT_CLAUDE_BIN`, `RECODE_DETECT_CODEX_BIN`, `RECODE_DETECT_OPENCODE_BIN` | Stand-ins for the home folder and the programs in which the dashboard looks for a sign-in |
| `RECODE_TEST_CLAUDE_BIN`, `RECODE_TEST_CODEX_BIN`, `RECODE_TEST_PI_BIN`, `RECODE_TEST_CLI_DIRECT` | Stand-ins for the programs that the dashboard's page for other agents starts, and no terminal around them |
| `RECODE_UPDATE_TEST_LATEST_TAG`, `RECODE_UPDATE_TEST_INSTALLER`, `RECODE_UPDATE_ALLOW_TEST_RELAUNCH` | An update that asks no server, to try one out |
| `RECODE_MACOS_TEST_HOME` | The home folder of the Mac app's window tests |

## Limits

- Tests compare the names, the defaults and the choices on this page with the program. What a line says a
  setting or a variable does is written by hand. A test finds that a setting has no effect only when
  nothing reads it.
- The default is the one of the settings file. Where a run does something else when nothing is set, the
  line says so, and no test checks that part.
- [Solo](SOLO.md) has settings of its own.

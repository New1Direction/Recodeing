# Upgrading Recodeing

## Trying the unreleased build after 1.35.0

**Use a separate `RECODE_HOME` to try this branch.** Opening an existing conversation database
with the new build applies schema 8 for background helper reports. Before upgrading your normal
data, quit all Recodeing processes and back up the entire data directory, including any SQLite
WAL files. Keep that backup outside the active data directory.

**Limits.** Version 1.35.0 cannot open a schema 8 database. To return to 1.35.0,
close the new build and use your untouched original data or restore the backup to a separate
directory. A restored backup lacks later conversations. Never change the schema number by hand.

## Earlier upgrade notes for 1.31.0

The following notes apply to the original upgrade from 1.31.0. See the
[changelog](../CHANGELOG.md) for changes in later releases.

## Before you update

**If you use bots, copy their database first.** This version changes `bots.db` when it first opens it, and an older
Recodeing then refuses the file (`bots_store_too_new`). Conversations are not affected.
[Where the file is, and how to copy it](BOTS.md#storage).

## What may now stop, that did not before

Each of these was written down as a limit or a rule, and did not hold.

| If you | Then now | To change it |
| --- | --- | --- |
| Set a dollar cap for a cloud project, or a daily cap for a bot | It holds on this computer too, and counts what running workers may still spend, so fewer start at once | Raise the cap ([how](CLOUD.md#spend-caps)) |
| Start remote agents with a cap | The cap stops them. An image whose `recode` is too old to keep it does not start | Raise the cap, or build the image again ([how](STUDIO_AND_CLOUD.md#what-a-run-may-spend)) |
| Use the provider's own web search under a spend ceiling | A request offers only the searches that still fit. A model whose context window is not known, and the ChatGPT plan, get none | Raise or remove the ceiling, or use Recodeing's own search ([how](REFERENCE.md#spend-ceiling)) |
| Push from Recodeing (bots, the dashboard, Walk Away, `recode ci fix --push`, `recode config push`) | Everything that would be sent is searched for credentials, also commits that were undone later. A find stops the push | Take the key out of the commits and replace it ([how](SAFETY.md#before-anything-is-pushed)) |
| Push commits that belong to submodules along (`push.recurseSubmodules`, `submodule.recurse`) | A push of Recodeing stops and names the submodule that was not pushed | Push it from its own folder first ([why](SAFETY.md#before-anything-is-pushed)) |
| Push from Recodeing over `ssh` with a key that asks for its passphrase | Nobody is asked, so the push fails | Add the key to the agent: `ssh-add` |
| Commit through Ship on a branch | A name that Git refuses is an error, and a branch that is there already is gone to and not reset. If your changes do not fit on it, nothing is committed | Commit or undo the changes first, or choose another name |
| Commit through Ship while a merge or rebase waits, or with a folder that has a Git repository of its own | Nothing is committed, and the answer names what is there. The marks of the conflicts, or an empty folder, used to go out | Finish the merge; for the folder see [what Ship does not commit](STUDIO_AND_CLOUD.md#what-ship-does-not-commit) |
| Use **Commit** in the Changes panel, or `recode ci fix --push`, with conflicts to solve or a folder that has a Git repository of its own | Nothing is committed, by the same rules as in Ship. A merge with every conflict solved can still be ended with the button | The same ([what is refused](STUDIO_AND_CLOUD.md#what-ship-does-not-commit)) |
| Run `recode proof` in a shallow clone, or without a change | A diff that Git cannot make is an error, and without a change `--pr` refuses | Fetch the base branch (`fetch-depth: 0`), or pass `--base` ([how](TEAM_AND_PROOF.md#3-proof-first-pr-receipts-recode-proof)) |
| Let a bot release while you have its base branch checked out | The checkout goes along. With changes that are not committed, the release waits for you before it is pushed, also with `auto_deploy` | `git stash` them and approve in **Needs you** ([how](CLOUD.md#a-release-and-your-checkout)) |
| Let a bot release while you commit to its base branch | The release stops before it is pushed. It used to take your commit off the branch | The branch of the task still has the work: merge it yourself, or give the bot the task again |
| Use `--worktree-task` with `--max-requests`, `--max-requested-output` or `--max-reserved-micro-usd` | The limit holds, for all tasks together. It did nothing before | Raise the limit ([how](REFERENCE.md#local-swarm)) |
| Publish an app with a key that everyone could read | You are asked once for each key | Answer once ([how](SAFETY.md#keys-in-an-app-that-you-publish)) |
| Have names in `tools.disable` | Those tools are really off, also for helpers and swarms | Take the name out ([how](TOOLS.md#switching-tools-off)) |
| Run with `--no-push` or `--full-auto` | `git subtree push`, `git send-pack`, `hg push`, `gh repo create --push` and others count as a push | Run them yourself ([the list](SAFETY.md#what---no-push-refuses)) |
| Use `/mode plan`, or Plan in the dashboard | Every change is asked about while Plan is on | Leave Plan; your own level comes back |
| Have a settings file that is not valid JSON, or that cannot be read | A run does not start, and names the file and the line. It used to go on without that file, so without its spend ceiling, rules and hooks. The dashboard starts, and asks before every change | Fix the file ([how](REFERENCE.md#a-settings-file-that-cannot-be-used)) |
| Have the check of a helper's proposal run in the sandbox (the box in **Orchestration**, `RECODE_VERIFY_SANDBOX`), or use `--until-sandboxed` with `--booth off` or `auto` | It runs there, and not at all where there is no sandbox. It used to run on your machine without a word | Clear the box or leave the flag out to run it on your machine ([settings](SETTINGS.md)) |
| Have a check of a helper's proposal (`ui.verify_command`) that needs a variable of yours | It gets the variables that commands get, so no keys and passwords | Name the variable in `booth.env_allow` ([how](REFERENCE.md#more-variables-for-commands)) |
| Use `/undo` while another `recode` works in the same project | It waits, or says that it is refused | Let the other turn end |
| Have a model saved that its maker shut down, such as `gpt-5`, `gpt-5-mini`, `o3` or `o4-mini` | It is not replaced, except in the page's own chat: the maker refuses the request. The lists no longer offer it | Choose one with `/model` or in the dashboard |
| Use an OpenAI model with a window of 1,050,000 tokens under a spend ceiling | A prompt above 272,000 tokens is counted at the maker's higher rate. Seven models were counted too low | Raise the ceiling, or compact earlier |
| Start Walk Away runs through the API | A `provider` that does not exist is refused. It used to start `recode` | Send `claude`, `codex`, `opencode` or `recode` ([how](STUDIO_AND_CLOUD.md#7-walk-away-races-the-tests-decide)) |
| Name a model with `--fast-model`, `RECODE_FAST_MODEL` or `--pair` that cannot be used, for example without its key | The run ends before anything is sent, and names the model and the reason. It used to go on with the main model at its price | Set the key, or leave the option out ([how](REFERENCE.md#which-model-helpers-use)) |
| Start background threads in a project where Git cannot make a worktree | The thread is not started, and the page says why. It used to work in your own files | Do what Git's message says. Projects without Git, or without a commit, work as before |
| Use `recode-solo` | It refuses what `recode` refuses, such as `rm -rf ~` and writing `.envrc` | Run it yourself ([the rules](SOLO.md#using-it)) |

**Reload any open dashboard before using Run now.** If you call the automations API, send the
`run_revision` from the job you reviewed. A missing or stale revision returns HTTP 409.
[How to review and run a job](DASHBOARD.md).

## What looks different

- **A damaged file is an error, not an empty list.** The dashboard names the file, leaves it as it is and offers to set
  it aside under a dated name ([how](DASHBOARD.md#when-a-file-of-recodeings-is-damaged)).
- **A cost that nobody knows says so.** It used to be shown as $0. In `--output-format json`, `spent_micro_usd` is then
  `null`, so a script that adds costs up has to expect that.
- **`spent_micro_usd` of a resumed run is what that run cost.** It was what the whole conversation had cost, so adding
  runs up counted the first ones again and again. The whole is now `take_spent_micro_usd`
  ([how](REFERENCE.md#spend-ceiling)).
- **`model` in `--output-format json` is the model's name.** It was always `"default"`. It is `null` when the provider
  answered with a model nobody asked for.
- **What was not looked at is not called clean.** `recode config status --json` has `secret_check` and `not_scanned`
  beside `secret_findings`. In `recode proof --json`, `secret_findings` is `null` when there was no change, and the
  GitHub Action then writes `not_checked`. `commit_sha` in the answer of Ship (`git-pr`) is `null` when Git does not say
  it. A push that was stopped has the code `git_push_unknown`: it may have arrived.
- **What `recode capabilities` prints is `recode-cli-capabilities@v59`** (it was `v56`): a `build` section says which parts the
  program has, and the section of a part that was left out is not there.
- **Settings that do nothing are named** when a session starts, such as `gain` and `pedals`, and so is a name that no
  setting has, with its line. They are still accepted.
- **Two projects whose folders have the same name** no longer share the data of an app. Two that do already go on with
  it, whichever saves first; the other starts empty.

## If you build it yourself

`cargo build --release -p recode` makes the same program as before, with every part. Smaller builds are new:
`--no-default-features` gives the terminal agent alone, and `--features standard` adds editors, the dashboard and the
tools of riffs, without remote agents, Walk Away and the features behind the Labs switch
([what each has](REFERENCE.md#smaller-builds)). A command whose part was left out says so, with exit code 2 and the code
`feature_not_built`.

A script that checks the repository can rely on the same commands. `scripts/check.sh` runs more checks than before
([the list](ARCHITECTURE.md#what-keeps-it-so)).

## Limits

[`scripts/upgrade_check.py`](../scripts/upgrade_check.py) lets an earlier release save conversations and settings and
opens them with this version, then opens them with the earlier one again. In the dashboard it does the same with what a
person saves: appearance, lessons, pins, automations, browser notes and routines, bots, and the settings and triggers of
remote agents. It starts no bot, remote agent or Walk Away run, so what such a run leaves behind is not covered, and
neither is the Mac app.

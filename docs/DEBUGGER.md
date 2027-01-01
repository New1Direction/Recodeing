# Thread Debugger

See what an agent did in a chat, step by step: when, for how much, with what in front of it, and where it went wrong. Go
back to an earlier step, or go on from there in up to 30 other ways at once and keep the one that turns out best.

It is part of the [dashboard and the Mac app](DASHBOARD.md). Everything it shows and keeps stays on this computer. The agents
of branches ask their models as every agent does, so what they are given goes to the provider of the model.

**To open it:** press `⌘J` (`Ctrl+J` on Linux), choose **Debugger** in the menu **More**, or **Debug this chat** in the
command palette. It opens above the chat, and the chat stays as it is. `⌘J` closes it again. Nothing of it is loaded before that.

- [The timeline](#the-timeline)
- [What a step was](#what-a-step-was)
- [What the model was given](#what-the-model-was-given)
- [Where time and money went](#where-time-and-money-went)
- [What went wrong](#what-went-wrong)
- [Go back](#go-back)
- [Go on in other ways](#go-on-in-other-ways)
- [Compare branches and keep one](#compare-branches-and-keep-one)
- [What is kept, and where](#what-is-kept-and-where)
- [How it is built](#how-it-is-built)
- [Limits](#limits)

## The timeline

Every step has its real place in time. There is a lane each for you, the agent, its helpers, requests to models, tools,
questions to you, commands and changed files. Things that ran at the same time lie below one another. Time in which nobody
worked, such as the night between two turns, is folded, and a mark says so. A chat with more than two minutes of work opens at its last
turn, and a shorter one with all of it.

**Looking changes nothing.** Playing and moving the playhead only read what was recorded. No tool runs again, no request is
sent, nothing is approved and no file is touched.

| Key | What it does |
| --- | --- |
| `←` `→` | One step back or on |
| `Shift` with `←` `→`, or `[` `]` | To the previous or next failure |
| `Space` | Play or pause, at the speed of the work or up to 50 times as fast |
| `+` `-` `0` | Nearer, farther, all of it |
| `L` | Go live: follow what the agent does now |
| `R` | Mark the time of the step you are at. The profile then counts only that |
| `/` | Search the steps |
| `Esc` | Take the mark away, or go to the message box |

With the mouse: a click goes to a step, and two clicks show it as large as it fits. Drag the time scale to move the playhead and the
lanes to move along. Turn the wheel with `⌘` or `Ctrl` to zoom, and drag with `Shift` to mark a part.

The list below has the same steps in words, each under what started it. It can be searched, and narrowed to an agent, a tool, a kind of
step or how it went. A click on a message or a call in the chat goes to its step, and **Show in chat** goes the other way.

A chat that is still at work is shown live. One that was interrupted shows what nobody knows the end of as not known.

## What a step was

**Step** has the input and what came back, how long it took and how long it waited before that, whether it failed and why, the files
it changed as a diff, what started it, and what it started. For a command there are its exit code, the processor time and the most
memory that it used, and whether it ran in the sandbox.

## What the model was given

**Context** shows what one request carried: the instructions, the rules of the project, the messages, results and excerpts of files,
what it remembers, the tools and the settings, and how full the window was. It is compared with the request before, or with any other
one, also of another branch: what is new, what is gone, what a summary took the place of, and what was cut.

It says whether a request was written down as it was sent or put together afterwards from the saved chat, which knows the messages
and not the instructions. What a model thought is not shown. Recognized credentials are taken out before anything is written down.

## Where time and money went

**Profile** counts the whole chat or the part you marked: tokens as the provider reported them, cost, time to the first word, speed of
the replies, tools, waiting (for you, for another call, for the first word), processor and memory of commands, room on the disk, each
agent by itself, what was done more than once, and how much ran side by side. **What the turns waited for** is the longest chain: making
something faster that is not in it does not make the turn faster.

- No provider says what a request cost. Every cost is worked out from the price list and the reported tokens, and says so.
- What nobody reported is not known, never 0. A sum says how many requests it is without.
- Work that ran at the same time counts once in the time of a turn.
- With more than a hundred agents, the hundred that worked longest are told one by one, and the others together.

## What went wrong

**Problems** finds these by itself: calls, checks, helpers and requests that failed, an edit that was refused because the file had
changed, the same call that failed again, a tool that failed again and again, long silence, messages that no summary stands for,
a call without a result, a request that cost far more than the others, and a turn that was interrupted.

The first of a turn is marked. From a failure you can follow what led to it, back to your message, and what failed after it. Where the
recording proves a link, it is named as the cause. Where only the order of things speaks for it, it says **suspected**.

Each has **Inspect**, **Compare** (what the model was given when it went wrong and when it went well), **Fork before this** and **Retry in a
copy**. Nothing is tried again by itself. Where nobody knows whether something did its work, it says to look first.

## Go back

**Go back…** at a step makes the project's files what they were just before it, and **Put it back…** does that for one file. The sheet
names each file first. The files as they are now are saved before anything changes, and **Undo** brings them back.

- A file that somebody else has changed since then is named, and stays unless you say that it may be replaced.
- A file without a copy is named and stays. So does what is only known in part, and what a command moved, packed or made of a file without a copy:
  it can be all that is left of it.
- Only the files go back. The chat stays as it is, and so do commits, the index of Git, installed programs, and everything outside the
  project: messages that were sent, databases, deployments, payments. What a step did there is listed.

## Go on in other ways

An agent can go on from a **checkpoint**: a request of the main agent, or a message of yours. They are diamonds in the list. At any other
step, **Fork before this…** begins at the decision before it.

**Fork from here…** asks for:

- what to do, and 1, 5, 10 or 30 ways of doing it, or any number up to 30. Each can have a model, an effort and tools of its own;
- the files as they were then, or as they are now;
- a check, such as `npm test`;
- how many work at the same time, and what all of them together may spend. Nothing starts before you have agreed to that.

Each **branch** is a chat of its own that knows what the agent knew then. It works in a copy of the project of its own, always in the
sandbox, without the network and without `git push`. It does not have what you approved in this chat, and cannot see the other branches.
The chat you come from goes on meanwhile, and your files stay as they are.

- **The limit is one for all.** A branch has a share of it and room for the most that its next request can cost. A request is only sent
  when that much is left, so the sum stays below what you agreed to.
- **A few work at a time**, four unless you say otherwise. No other one starts while the computer is short of memory or the disk has less than
  2 GB. The branches go on when you close the page.
- **Stop** ends one or all of them. One that was stopped can go on, or begin afresh in a new copy. When only its check is missing, that
  runs by itself and costs nothing.
- **When the dashboard ends**, also when it is killed, its agents end. What they had done is there when you open it again.
- **The check is Recodeing's own.** It runs in a new copy that has only what the branch changed, so nobody has to take the agent's word, and
  nothing that an agent built out of sight can make it pass. A branch that changed tests is marked.

What does not come along to a branch is named before it starts: files that Git ignores, private ones such as `.env`, large new files, and the
history of a repository inside the project. In a folder without Git, what a `.gitignore` in it names stays behind too, and is named once
the branches have begun. Installed dependencies do come along.

## Compare branches and keep one

**Branches** has all of them in one table: how the check ended, cost, time, tokens, failed calls, most memory, changed files. It can be sorted
by each of them and narrowed. A passed check comes before what an agent says of itself.

**Compare…** puts any two side by side: what they were told, model and settings, their timelines, tests, files that differ (in one column or
two), what they cost, and what a request of each was given.

**Bring into the folder…** brings what a branch changed into your project, all of it or the files you tick. A checkpoint of your files is made
first, and **Undo** goes back to it. Your other changes stay. A file that somebody changed since the branch began is named, and stays unless you
say that it may be replaced. What this chat changed after the fork goes back too, unless you untick it, because without that the project is not
what the check ran on. No branch is ever brought in by itself.

## What is kept, and where

In Recodeing's data folder, for you alone:

| Place | What is in it |
| --- | --- |
| `takes/<chat>/trace.jsonl` | When each step happened. See [its format](../spec/recode-trace-v1.md) |
| `takes/<chat>/bodies.jsonl`, `contents` | Texts that are saved nowhere else, and versions of the project's files |
| `takes/<chat>/index.db` | An index for the timeline. It is made when you open the debugger, and again when it is gone |
| `branches/<group>/` | What you asked for, and the copies in which branches work |
| `checkpoints/<project>.git` | What each branch made, beside the project's [checkpoints](DASHBOARD.md#checkpoints) |

Turn the recording off with `"debugger": {"record": false}` in your [settings](SETTINGS.md). A chat that is not saved is never recorded.

**What goes by itself, and when.** Your chats never do.

- **Recordings**, when all of them take more than 5 GiB (`debugger.keep_gb`). An agent looks once a day, after a turn. Indexes go first, and then the
  recordings that nobody wrote into or looked at for the longest time. The recording of the chat at hand stays, and so does one that another agent
  writes into.
- **The copy of a branch**, when its agent is done. What it changed is kept. One that failed or was stopped keeps its copy for a week, so that it can go
  on. A copy in which somebody changed something since stays until you delete the branches.
- **What a dashboard that was killed left**, a minute after the start of the next one: copies that were only needed at work, and programs of branches
  that still run.

A chat without a recording can still be opened, also one from before there were any. It has what the saved chat knows: times to the millisecond, no
helpers, no first words, no files.

Only the page with your own session token can read any of this. Guests of a [shared room](STUDIO_AND_CLOUD.md) and paired phones cannot.

## How it is built

- **The agent writes, and does nothing else for it.** Each event is one line, written with one system call when it happens, so what a killed
  process had written is there. There is no queue and nothing to lose when much happens at once. What the model is sent does not change.
- **The database of chats stays the authority** for what was said, how things ended, tokens and cost. The recording has the times. Its schema did
  not change, so an earlier version still opens your chats.
- **The index is a cache.** It reads on from where it stopped. A question about a step, or about the part that is in sight, is answered from it with a
  page of results, so the time for it does not grow with the length of the chat. The sums of all of it, a search for a word and the first look at it do take
  longer the longer a chat is.
- **Files are kept once.** A version is named by its content and kept as the part that differs from the one before. What Git already has is only named.
  The looks at the project are the ones that [undo](DASHBOARD.md#take-back-a-file-a-hunk-or-a-line) takes anyway.
- **A branch's folder is a clone.** On a Mac's disk it shares its data with the first copy until something is written.
- **The page draws what is in sight.** The timeline is one canvas, and the list has only the rows that can be seen. While the page follows an agent the
  server waits for the recording to grow, and asks for nothing in between.

| Part | Where |
| --- | --- |
| Recording, index, and every question about them | `crates/recode-debugger` |
| What the agent tells it | `crates/recode-agent/src/recorder.rs` |
| Routes below `/api/debugger/` | `crates/recode-server/src/debugger_api.rs` and its folder |
| Trees, copies, bringing in, going back | `crates/recode-server/src/changes_api/moment.rs`, `branch.rs` and their folders |
| The page | `crates/recode-server/ui/debugger*.js` and `.css` |

## Limits

**What is recorded**

- One process records a chat at a time. A turn that runs while another one has it shows only what the saved chat knows.
- A power cut can take the last lines. When the disk is full, how many are missing is noted as soon as there is room.
- Files that Git ignores are not looked at. There is no copy of a file that can hold credentials by its name, or has something in it that looks like one.
- Files that Git does not have as they are can be copied when a turn begins: up to 2 MiB each and 32 MiB in all, and 2 MiB in all in a folder without a
  repository. After a call it is up to 16 MiB. Of the others the size and the time are known, so one that nobody changed since is still the same.
- What is not known is named where it is missing, and never taken for nothing. A line of the recording that is damaged or could not be written has a step
  of its own, **Not recorded**, and no step after it in that turn counts as one whose files are known exactly.
- Recognized credentials are taken out. That does not find every secret.

**Going back**

- With more than 500 changed files, single ones cannot be left out.
- A file without a copy that a command moved is known by its size and its time, and does not go back to its old place. When one is gone and nobody can say
  where to, all files that commands made or changed since then stay. Files out of one archive can be alike in both, so that is not enough to say where one is.
  One that the agent wrote stays then too when a command changed its permissions, or when it is not among the first three files of a patch.
- A file that was there at the step goes back to what it was, also when a command added to it what was in a file without a copy. **Undo** brings that back.
- What was staged is not restored. Git's attributes and sparse settings are those of now.
- Nothing goes back while an agent works in the folder, and not in your home folder.

**Branches**

- Not in your home folder, and not in a folder without a repository that is too large for a checkpoint.
- Models without a known price, such as the ones on your own computer, cannot be used: nobody could hold them to a limit.
- With a Claude, ChatGPT or Gemini plan the limit counts at list prices. Those connections do not let Recodeing set how long a reply can be, so each
  request is held at the longest one before it is sent: one to five dollars, and its input beside that. So few branches fit in a small limit.
- A branch works for at most 45 minutes, and its check for at most 10.
- What an agent installs or builds where Git ignores it is gone when it is done, and its check does not have it.
- Peak memory and processor time are those of the commands, not of the agent.
- When a request was cut off in the middle, nobody knows what it cost. It counts as all that it could have cost, and such a branch can only begin afresh.
- What is brought in opens a file to nobody new: one that a branch opened to others, or let run as its owner, stays as closed as it is in your folder.
- What a command left in the background is ended with the branch. A program that never was in the sandbox, such as an MCP server, is not found.

**Names**

- On a disk that does not tell upper and lower case apart, or the two ways to write an accent, a file can only have one of two such names. When only that
  changed, it is brought in, compared and undone with its content and its name. Git with `core.ignorecase` does not notice such a change by itself.

**Not tried yet:** 30 branches with a real model, and the debugger on Linux beyond its automated tests.

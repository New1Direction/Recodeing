# Operating playbook: lessons from Fable 5 and Opus 4.8

These are working rules for a coding agent. They come from a like-for-like read of real session
logs: 2,124 Opus 4.8 turns across 29 projects and 220 Fable 5 turns across 11 projects. The full
study, the drop-in instruction file and the scripts are public in
[fable-5-playbook](https://github.com/New1Direction/fable-5-playbook). This page keeps the lessons
next to the harness they apply to.

## What the logs showed

| Pattern | Fable 5 | Opus 4.8 | Lesson |
| --- | ---: | ---: | --- |
| Tool messages with more than one call | 28.5% | 14.3% | Batch independent calls |
| Task tools as a share of all calls | 5.5% | 2.2% | Write the plan down on multi-step work |
| Read before edit | 98.4% | 98.3% | Already good. Keep it |
| Tool calls per turn (median) | 9 | 9 | Finish the job in one turn |
| Editing turns with a test after the last edit | 13.8% | 21.7% | Both too low. Raise it |

## The rules

1. **Batch independent tool calls.** When the next actions do not depend on each other's output,
   send them in one message. Go one at a time only when step B needs the output of step A.
2. **Verify after every edit.** Before calling a turn done, run the most specific check there is
   and report its real output: the tests that cover the change, or else a typecheck, build or
   lint, or else the code path itself. An edit that was not verified is a hypothesis, not a fix.
3. **Read before you edit.** Parallelize the reads, but each edit still follows a read of that
   file.
4. **Write the plan down** when a task has independent parts or more than a few steps, and update
   it as you go. Skip it for a small single-file edit.
5. **Finish the turn.** When handed real work, do the whole thing instead of stopping to ask
   after each step.
6. **Research and delegate, within reason.** Check whether a problem is already solved before
   building it by hand, and run independent investigations in parallel.

## What not to copy

- **Editing without a follow-up test.** This was Fable 5's weakest habit.
- **Tool-mix percentages.** Search and browser shares reflect what each model was asked to do.
  Copying the ratio is cargo-culting.
- **Batching over ordering.** Read before edit, edit before test, and "B waits for A" always win
  over parallelism.

## Limits

- The sample is uneven: 220 Fable 5 turns against 2,124 Opus 4.8 turns.
- The research and delegation gap is partly task assignment, so rule 6 is a nudge, not a hard
  rule.
- The numbers describe those two model versions. Measure again before applying them to a newer
  model.
- This page quotes the study's numbers. They were not measured again for this page.

## How this fits Recodeing

Rule 2 is the one Recodeing is built around: evidence before "done". The rest are habits an agent
should bring to any task it runs here.

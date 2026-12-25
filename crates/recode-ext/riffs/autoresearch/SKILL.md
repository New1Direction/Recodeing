---
name: autoresearch
description: Improves one measured number by running experiments. Proposes a hypothesis, changes the allowed files, measures, keeps the change only if it beats the noise, records everything and re-checks the winner at the end. For speed, accuracy, size or cost that a command can measure.
argument-hint: "<what to improve and how to measure it>"
license: Apache-2.0
disable-model-invocation: true
metadata:
  recode-version: "1"
  recode-triggers: "!autoresearch; run + experiment; run experiment; optimize + score; optimise + score; optimize + metric; improve + metric; improve + score; improve + accuracy; improve + benchmark; maximize; minimize; !hyperparameter; tune + parameter; tune; hypothesis; hypotheses; make + faster + benchmark; reduce + error; lower + error; reduce + loss; ablation; keep improving; best possible + score; -minimize the window; -fine tune the wording"
  recode-sections: "measuring: noisy; noise; benchmark; latency; faster; speed; random; seed; flaky; timing; variance; runs | ideas: accuracy; score; model; parameter; heuristic; tune; algorithm; error; loss; stuck"
---
# Autoresearch

Improve one number, honestly. `run_trial` measures, decides, keeps or undoes, and writes the record. You think of what to try and why.

1. **Understand the measure.** Read the scoring code and the data it uses. What does it reward? Where does the current version lose points? Look at the worst cases, not only the total.
2. **Start the study** with `run_trial` action `start`: the goal, the command that prints the number, which files may change, which must not, guards that must still pass (tests), and a `final_check` on data you do not tune on when there is any. It measures the starting point.
3. **Loop.** Each round: one hypothesis with a reason and a predicted effect; the smallest change that tests it; then action `try`. It runs the guards and the measure, keeps the change only if it beats the best so far by more than the noise, and otherwise restores the files.
4. **Learn from every result.** A failed idea that was well reasoned rules out a direction: say what it taught before the next. After two failures in a row on one idea, change the idea, not its numbers.
5. **Finish** with action `finish`. It measures the first and best versions again side by side and runs the final check once. Report that result, not the best number seen on the way.

## Always

- Change the thing being measured, never the measure: no edits to scoring, tests or data, no special cases for the test inputs, no reading of answers. If a gain looks too good, find out why before keeping it.
- One change per trial. Two changes at once teach nothing.
- Look at the record first (`status`) when a study already exists, and do not repeat what was tried.
- Stop at the goal, when the budget is spent, or when the last several well-chosen ideas gave nothing. Then say what limits further gains.

- Wait for every command. Do not leave one running and end your turn: nothing wakes you when it finishes. A measurement that takes minutes needs a smaller sample or a longer time-out.
- Finish while there is time. A good result that is written down beats a better one that is not.

Report: start, finish, how each was measured, what worked and why, what did not, and what you would try next. If the task asks for a report file, write it from what `finish` returned, with those numbers.

Sections to load when needed: `measuring` (noise, timing, repeats), `ideas` (what to try when stuck).

{{tool:run_trial}}

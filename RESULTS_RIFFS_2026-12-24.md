# The built-in skills, with and without, 24 December 2026

**Result: on Claude Opus 5.6 the five built-in skills cost about a fifth more and did not measurably raise the share of correct answers.** Over 47 tasks run twice, 96% of answers were correct with and without them. Quality checks went from 95% to 97%, a difference of +2 points with a 95% interval from 0 to +5. Time was the same. The mean task cost $0.38 instead of $0.33.

The picture differs by skill:

| Skill | What was measured |
| --- | --- |
| `/visualize` | On the ten tasks of round 2, 30% faster at the same cost, all correct. On four later unseen tasks no faster and 26% dearer. A blind judge saw no difference |
| `/cinematic` | The first version made pages the judge liked less, 1 to 12. It was reworked. On five unseen tasks the judge preferred the new version 6 to 1, with 3 ties: promising, not proven (p = 0.125). The checks show no difference there |
| `/design` | The judge preferred it 11 to 6 (p = 0.33). The checks show no gain ([corrected](#correction-25-december-2026)), and it cost 30% more |
| `/research` | No gain: Opus 5.6 answers these questions without it. It cost 33% more |
| `/autoresearch` | No gain in results. It cost 61% more |
| None of them | In ordinary coding tasks no skill was loaded, and nothing got slower or dearer |

On ten unseen tasks run once, Claude Sonnet 5.6 was no better with the skills (90% correct both ways) and 44% dearer. Claude Haiku 5.5 got 8 instead of 7 of 10 right and was 69% dearer, which for Haiku is $0.016 instead of $0.008 a task.

**What changed because of this:** in all four rounds the model could load every skill by itself. Since then `/research` and `/autoresearch` run only when a person types the name.

"Skill" and "riff" mean the same here. How they work is in [docs/RIFFS.md](docs/RIFFS.md).

## What was run

Both sides are the same Recodeing program with the same model, effort (medium), words, files and permissions. One has `--builtin-riffs off`, which sends byte for byte what Recodeing sent before the skills existed. The two runs of a pair start together, so load touches both. Each run gets an empty home and cannot see the graders or other runs. No prompt names a skill.

| Round | Program | Tasks | Runs | What it can tell |
| --- | --- | --- | ---: | --- |
| 1, 24 December, 15:36 to 16:32 UTC | first version | 41, once | 82 | Development. Its failures were used to mend the skills |
| 2, 24 December, 17:29 to 19:46 UTC | `10a7eff` | the 41 and 10 new ones, twice | 204 | The main comparison. Only the ten new tasks were unseen |
| 3, 24 December, 22:36 to 23:31 UTC | `09b740c` | 9 more new ones, twice | 36 | `/cinematic` and `/visualize` after their rework, on unseen tasks only |
| 4, 25 December, 00:49 to 01:13 UTC | `09b740c` | 10 of the 19 new ones, once, on Sonnet 5.6 and on Haiku 5.5 | 40 | A first look at smaller models. None of the ten had been used to mend the skill it tests |

The text of `/research`, `/design` and `/autoresearch` has not changed since round 2. The page check that `/design` also uses gained a ride through scroll pages after it.

"Correct" means that every required check of a task passed: the numbers in a chart match the data, an answer names the clause in force, a score on hidden data is reached. "Quality checks" is the share of the other checks that passed. All checks are programs; none asks a model. Differences are paired by task, with 95% bootstrap intervals over tasks.

## Round 2: all five skills

| Tasks | n | Correct, without and with | Quality checks, without and with | Difference | Time | Cost |
| --- | ---: | --- | --- | --- | --- | --- |
| All five domains | 47 | 96%, 96% | 95%, 97% | +2 [0, +5] | 0.97x [0.84, 1.13] | 1.21x [1.11, 1.33] |
| The ten unseen ones | 10 | 90%, 90% | 92%, 96% | +4 [−1, +11] | 1.00x [0.80, 1.24] | 1.11x [0.95, 1.34] |
| Research | 10 | 100%, 100% | 97%, 97% | 0 [−3, +3] | 1.24x [1.18, 1.31] | 1.33x [1.22, 1.47] |
| Design | 10 | 100%, 95% | 95%, 91% | −4 [−11, +1] | 1.26x [1.14, 1.45] | 1.30x [1.14, 1.54] |
| Visualize | 10 | 95%, 100% | 98%, 100% | +2 [0, +5] | 0.70x [0.58, 0.86] | 0.95x [0.79, 1.14] |
| Cinematic, first version | 8 | 100%, 100% | 83%, 98% | +14 [+8, +20] | 0.53x [0.38, 0.71] | 0.95x [0.83, 1.09] |
| Autoresearch | 9 | 83%, 83% | 100%, 100% | 0 | 1.37x [0.97, 2.10] | 1.61x [1.31, 1.89] |
| Ordinary coding | 4 | 100%, 100% | 100%, 100% | 0 | 0.88x [0.81, 0.94] | 0.88x [0.80, 0.94] |

Time and cost are the usual ratio of a task, so one long task does not decide. The means behind them:

| Tasks | Seconds | Input tokens, cached ones included | Output tokens | Dollars at list price |
| --- | --- | --- | --- | --- |
| All five domains | 217, 175 | 150,034, 240,121 | 10,782, 10,893 | 0.328, 0.379 |
| Research | 14, 18 | 52,725, 65,541 | 1,582, 1,982 | 0.061, 0.081 |
| Design | 113, 149 | 129,562, 180,683 | 10,358, 12,011 | 0.303, 0.394 |
| Visualize | 31, 24 | 54,416, 75,345 | 3,532, 2,598 | 0.108, 0.107 |
| Cinematic, first version | 717, 369 | 452,342, 687,337 | 39,598, 32,169 | 1.196, 1.136 |
| Autoresearch | 318, 372 | 190,053, 403,200 | 10,262, 15,046 | 0.318, 0.505 |
| Ordinary coding | 13, 12 | 60,350, 50,454 | 1,419, 1,225 | 0.055, 0.048 |

**The +14 for the first `/cinematic` is mostly not a better page.** Two of its checks were not in any prompt: a length of 4 to 14 screens, and no figures that the brief does not have, which also counts the numbers a counter passes on its way. Without those two the difference is +5 [+1, +8]. And the judge, who saw the pages, preferred the plain ones.

## Round 3: the reworked `/cinematic` and `/visualize` on unseen tasks

| Tasks | n | Correct, without and with | Quality checks, without and with | Difference | Time | Cost |
| --- | ---: | --- | --- | --- | --- | --- |
| Cinematic | 5 | 90%, 100% | 82%, 85% | +3 [−3, +12] | 0.97x [0.79, 1.23] | 1.10x [0.97, 1.31] |
| Visualize | 4 | 100%, 100% | 94%, 100% | +6 [0, +12] | 1.08x [0.87, 1.52] | 1.26x [1.03, 1.72] |

| Tasks | Seconds | Input tokens, cached ones included | Output tokens | Dollars at list price |
| --- | --- | --- | --- | --- |
| Cinematic | 781, 734 | 851,724, 858,888 | 53,033, 58,187 | 1.707, 1.829 |
| Visualize | 39, 47 | 78,188, 121,129 | 4,343, 4,887 | 0.138, 0.187 |

The first version compiled a page from a list of scenes: fast, but plain. The new one lets a large model build the page by hand and checks the result, so the time it saved is gone. All of the +6 for `/visualize` is two notes that plain charts left out: that people who left are not counted, and that a dose model is not medical advice.

## Round 4: smaller models

| Model | n | Correct, without and with | Quality checks, without and with | Difference | Time | Cost |
| --- | ---: | --- | --- | --- | --- | --- |
| Sonnet 5.6 | 10 | 90%, 90% | 91%, 89% | −3 [−7, +2] | 1.23x [0.93, 1.58] | 1.44x [1.22, 1.67] |
| Haiku 5.5 | 10 | 70%, 80% | 79%, 85% | +6 [0, +13] | 1.58x [1.19, 2.12] | 1.69x [1.29, 2.30] |

| Model | Seconds | Input tokens, cached ones included | Output tokens | Dollars at list price |
| --- | --- | --- | --- | --- |
| Sonnet 5.6 | 139, 127 | 87,996, 192,356 | 6,500, 9,392 | 0.101, 0.167 |
| Haiku 5.5 | 58, 126 | 129,336, 385,902 | 9,560, 17,495 | 0.008, 0.016 |

Two tasks a skill say little about any one of them. What stands out:

- **Both models solved both `/autoresearch` tasks with the skill and one of two without.** It took them three to five times the input tokens. Sonnet's failure without it was a run that hit its time limit.
- **Sonnet drew two charts worse with `/visualize` on.** In one it numbered the days of a plan instead of giving the dates, so the opening on 15 April cannot be read. In the other the skill was not loaded, so its text cannot be the cause.
- **The scroll pages were preferred in all four comparisons,** and took 1.9 times as long on Sonnet and 3.3 times on Haiku.
- **One request was not recognised as a chart:** a histogram of waiting times for a clinic's notice board. Neither the word match nor the two models chose `/visualize` for it. Opus loaded it by itself.

## Round 1: the first version, before its faults were mended

Over 37 tasks run once, 97% were correct without the skills and 89% with them. Quality checks went from 93% to 90%, −2 [−12, +7]. Time was 1.08x [0.91, 1.29] and cost 1.33x [1.13, 1.56]. The judge preferred the skills 9 times, the plain answers 10 times, with 3 ties.

## The blind comparison

Claude Fable 5.2 saw pictures of both answers to one brief without knowing which was which, twice with the order swapped. A side wins only if it wins both times.

| Tasks | Skills better | Plain better | Tie | Sign test |
| --- | ---: | ---: | ---: | --- |
| Round 2, design | 11 | 6 | 3 | p = 0.33 |
| Round 2, visualize | 9 | 8 | 3 | p = 1.00 |
| Round 2, cinematic, first version | 1 | 12 | 3 | p = 0.003 |
| Round 3, cinematic, reworked, unseen tasks | 6 | 1 | 3 | p = 0.125 |
| Round 3, visualize, unseen tasks | 2 | 4 | 2 | p = 0.69 |
| Round 4, Sonnet 5.6 | 3 | 3 | 0 | p = 1.00 |
| Round 4, Haiku 5.5 | 4 | 1 | 1 | p = 0.375 |

## Finding the right skill

The model loaded the right skill, without being told of it, in 93 of 94 runs of round 2, 18 of 18 of round 3 and 18 of 20 of round 4. It loaded none in the 8 runs of ordinary coding. The text it loaded was 6.4 KB on average in round 2 and 9.4 KB in round 3.

## Corrections to the graders

Graders were corrected when a failed check turned out to be the grader's fault. Each correction was applied to both sides.

- **After round 1:** five. Layers drawn on a canvas were not seen, which failed three good plain pages; three right wordings were refused; and a page that never opened was left out of the average, which flattered whichever side had failed.
- **After round 2:** three. The total of a table may be named in a note; a quotation may drop its quotation marks; an unknown cost is unknown, not zero.
- **After round 3:** five, and they changed the result. A page that draws slowly was cut off after three minutes and scored zero. A figure that counts up lost its unit. Hills in haze did not count as a layer. A flame that moves by itself failed "scrolling back gives the same picture". "Three thin layers" was not read as three layers.
- **After round 4:** two. A figure written as a word ("every fifteen seconds") was not read as a figure, and buttons or phone links that a script adds were not counted. They changed nothing for Opus. For Sonnet they turned one plain page and one page with skills from failed to correct.

Before the five after round 3, that round showed `/cinematic` at +17 points [+2, +44] and 70% against 40% correct. After them it shows +3 and 100% against 90%. **The first figures would have been a false success**: most of the difference was plain pages that the grader failed wrongly. The scroll pages of round 2 were graded again with the same corrections, which took that difference from +20 to +14.

## What failed

- **Recodeing's own guard against secrets stopped three runs with skills** (`redaction_blocked`): two of the three runs of a sign-up form in rounds 1 and 2, and one headphone page in round 2. Such a run is graded on what it had written by then. See the correction below.
- **Ten runs of round 2 and one of round 3 hit their time limit:** seven without the skills, four with them. They are graded on what they left behind.
- **`/autoresearch` was slowest where a better answer was hardest to find.** It repeats measurements to tell a gain from noise. These tasks have little noise, so the care bought nothing.

### Correction, 25 December 2026

What stopped the sign-up forms was found after this report: the line `const MIN_PASSWORD = 10;`, which the guard took for a password. It was not chance. With four more runs each way, the guard stopped 5 of 7 forms made with the skill and none of 7 made without, because the skill's pages gave that limit a name.

It also explains the lower `/design` score. Without the sign-up task, both sides pass 96% of the quality checks (difference 0, 95% interval −3 to +3) and all answers are correct. The tables above are as first published. The guard has been changed since ([when text looks like a credential](docs/SAFETY.md#when-text-looks-like-a-credential)). What stopped the headphone page was not found: two more runs finished.

## Limits

- **The `/research` tasks were too easy to show a gain in correct answers.** The model got all of them right without it. Harder questions could give another result.
- **One author.** The same AI agent wrote the skills, the tasks and the graders. Tasks may favour what the skills check, even unseen ones.
- **Corrections stop where I stopped looking.** Fifteen faults were found by reading failed checks. Faults that let a bad answer pass are harder to notice, and there may be some.
- **Few tasks.** Eight to ten a skill cannot show a small difference. Round 3 has five and four. The sign tests count runs, and two runs of one task are not fully independent.
- **The judge is a Claude model,** and it sees still pictures, not movement.
- **Not all tasks were unseen.** 37 of the 47 tasks of round 2 had been used to mend the skills.
- **Time was measured on one shared machine** with 4 cores and up to six runs at once. Read it as a comparison, not as speed.
- **Dollars are list prices worked out from tokens.** The runs used a Claude plan. A run that was stopped reports no tokens, so its cost is unknown and left out.
- **Gemini pictures were not measured.** No key was set, so pages used drawn pictures only.
- **Counting speeds of movement on a drawn canvas is rough.** The check for three speeds can be off by one.

## Run it again

```bash
cargo build -p recode && python3 eval/riffs/run.py --program target/debug/recode --model claude-opus-5-6 --repeats 2 --out /tmp/riff-eval
```

What else it needs, and the graders' own tests, are in [eval/riffs/README.md](eval/riffs/README.md).

## Files

- [`eval/runs/2026-12-24-riffs`](eval/runs/2026-12-24-riffs): for each round one line per run (`trials.jsonl`), its checks (`grades.jsonl`, and `grades-before-corrections.jsonl` from before the corrections that followed the round) and the comparisons (`judgments.jsonl`). The pages themselves are not in the repository.
- [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md): what the skills owe to Google's DemoLab, and its licence.

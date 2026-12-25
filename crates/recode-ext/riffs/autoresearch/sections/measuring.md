# Measuring

- The command prints one line with the number, such as `score=0.8123` or `{"score": 0.8123}`. If it prints a report, name the number with `name`.
- Run it two or three times before starting. If results differ, set `repeats` to 5 or more and `least_effect` to the smallest gain worth having. If they do not, `repeats` 1 is right.
- For time, use the program's own work, not start-up: enough input that a run takes 0.2 to 2 seconds. Print the median of several runs. Nothing else heavy should run meanwhile.
- Random methods: fix the seed for comparisons, then check the winner with other seeds in `final_check`. A gain on one seed is luck until shown otherwise.
- With training and test data, tune on training or validation data only. The test data belongs in `final_check`, which runs once.
- Guards: the test suite, a limit on size or memory, or a check that output is unchanged. Without a guard a faster program may simply be wrong.

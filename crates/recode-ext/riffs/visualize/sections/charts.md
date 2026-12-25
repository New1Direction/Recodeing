# Charts

| Question | Kind |
| --- | --- |
| How much, across categories | `bar` (sorted, unless the order means something); `dot` when zero is far away or there are many |
| How it changes over an ordered scale | `line`; add `low` and `high` for a band |
| How two amounts relate | `scatter`, with `fit` when the title is about the relation |
| How values are spread | `histogram`; `dot` with `low` and `high` to compare groups |
| Two categories by one amount | `heatmap` |

Benchmarks: compare like with like (same machine, input, version) and say what was held fixed. Report the median with the spread, not the best run. Say whether higher or lower is better in the axis label. For speedups give the baseline as a reference line at 1. Many rows: show the top few and group the rest, or split into small figures.

Percentages hide size. When amounts matter too, put them in `columns` beside the bars, not in brackets after the names, and add a total if it says something.

Read data from the project's CSV with `data` rather than typing numbers in: typed numbers are where errors come from.

{{tool:make_chart}}

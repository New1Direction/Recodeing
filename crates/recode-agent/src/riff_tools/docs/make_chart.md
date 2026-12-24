**make_chart** draws a chart from values and checks the drawing against them. `out` ends in `.svg` (still) or `.html` (hover values and a data table).

```json
{"out": "docs/p99.svg", "spec": {
  "kind": "line", "title": "Batching cuts p99 latency by 38% at 64 clients",
  "data": {"csv": "bench/results.csv", "x": "clients", "y": ["p99_ms"], "group": "mode"},
  "x": {"label": "Clients", "scale": "log"}, "y": {"label": "p99 latency, lower is better", "unit": "ms"},
  "highlight": "batched", "source": "bench/results.csv, 5 runs, 2026-11-02"}}
```

- `kind`: `bar`, `stacked_bar`, `line`, `scatter`, `dot`, `histogram`, `heatmap` (series are rows, categories columns).
- Data comes from `data` (a CSV: `csv`, `x`, `y`, and optionally `group`, `low`, `high`) or is written in: `categories` and `series: [{"name", "values", "low", "high", "x"}]`. `null` is a missing value.
- Optional: `subtitle`, `note`, `source`, `highlight` (one series or category; the rest turn grey), `reference_lines: [{"value", "label"}]`, `x` and `y` (`label`, `unit`, `scale`: `linear` or `log`, `min`, `max`), `horizontal`, `bins`, `theme`: `light` or `dark`, `accent`, `width`, `height`.
- `"fit": "linear"` or `"power"` on a scatter plot computes the line, draws it and writes the equation, R² and n beside it. The result gives you the numbers to quote.
- Dates as `2024-03` or `2024-03-05` are spaced by time and shown as `Mar` or `5 Mar`. A short line shows its values, and a gap says "No data". Leave both to the tool.
- `"columns": [{"name": "2024", "values": ["139,000", "36,200"]}]`: up to three columns of text beside lying bars or dots, such as amounts, counts or sample sizes.
- `split_before: ["Sat"]` leaves a space before that row or column of a heatmap, to set groups apart. Name hours and the like as people say them (`6 am`).
- To change a chart you made, send `out` and `set` instead of `spec`: `{"out": "docs/p99.svg", "set": {"/title": "...", "/y/min": 0}}`. Keys are JSON pointers; `null` removes.

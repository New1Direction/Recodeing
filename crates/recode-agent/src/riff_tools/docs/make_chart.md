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
- To change a chart you made, send `out` and `set` instead of `spec`: `{"out": "docs/p99.svg", "set": {"/title": "...", "/y/min": 0}}`. Keys are JSON pointers; `null` removes.

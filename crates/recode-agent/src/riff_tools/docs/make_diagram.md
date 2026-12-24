**make_diagram** lays out boxes and arrows, or messages over time. `out` ends in `.svg` or `.html` (hover to follow links).

```json
{"out": "docs/ingest.svg", "spec": {
  "title": "How an upload becomes searchable", "direction": "right",
  "groups": [{"id": "w", "label": "Worker process"}],
  "nodes": [{"id": "api", "label": "Upload API", "detail": "axum", "ref": "src/api.rs:41"},
            {"id": "q", "label": "jobs", "shape": "store", "ref": "src/queue.rs:12"},
            {"id": "ix", "label": "Indexer", "group": "w", "emphasis": true, "ref": "src/index.rs:88"}],
  "edges": [{"from": "api", "to": "q", "label": "job id"}, {"from": "q", "to": "ix", "label": "job id", "style": "dashed"}],
  "note": "Dashed: asynchronous."}}
```

- `kind`: `flow` (default) or `sequence` (nodes are the parties, edges are messages in order).
- `shape`: `process`, `store`, `external`, `decision`, `terminal`. `direction`: `right` or `down`. `theme`: `light` or `dark`.
- `ref` is `path` or `path:line` in this project. The tool checks that it exists and lists what has none.
- Up to 60 nodes and 120 edges. Change one with `set`, as in `make_chart`: `{"out": "...", "set": {"/direction": "down", "/nodes/1/label": "queue"}}`.

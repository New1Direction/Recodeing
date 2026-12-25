**make_diagram** lays out boxes and arrows, or messages over time. `out` ends in `.svg` or `.html` (hover to follow links).

```json
{"out": "docs/ingest.svg", "spec": {
  "title": "How an upload becomes searchable", "direction": "right",
  "groups": [{"id": "w", "label": "Worker process"}],
  "nodes": [{"id": "api", "label": "Upload API", "detail": "axum", "ref": "src/api.rs:41"},
            {"id": "q", "label": "jobs", "detail": "Redis list", "shape": "queue", "ref": "src/queue.rs:12"},
            {"id": "ix", "label": "Indexer", "group": "w", "emphasis": true, "ref": "src/index.rs:88"}],
  "edges": [{"from": "api", "to": "q", "label": "job id", "step": 1}, {"from": "q", "to": "ix", "label": "job id", "step": 2, "style": "dashed"}],
  "legend": {"process": "Our service", "dashed": "Asynchronous"}}}
```

- `kind`: `flow` (default) or `sequence`: nodes are the parties, edges the messages in order. The tool numbers them. A message from a party to itself is work it does inside, such as checking a password. `dashed` is a reply. Put `"group"` on messages that belong together (not on parties) and they get a band with the group's name: use it for the one passage the title is about.
- `shape`: `process`, `store` (database, file), `queue` (queue, topic, stream), `external` (not ours), `decision`, `terminal`. Each has its colour, and a key appears when there are several. `legend` replaces its words, by shape or by `solid` and `dashed`.
- `step` numbers a link in the order things happen; links that happen side by side share a number. `direction`: `right` or `down`. `theme`: `light` or `dark`.
- `ref` is `path` or `path:line` in this project. The tool checks that it exists and lists what has none.
- Up to 60 nodes and 120 edges. Change one with `set`, as in `make_chart`: `{"out": "...", "set": {"/direction": "down", "/nodes/1/label": "queue"}}`.

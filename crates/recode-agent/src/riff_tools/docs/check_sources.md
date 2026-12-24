**check_sources** checks claims against the sources: that each quote is really there, that sums are right, and that conflicts are settled.

```json
{"question": "...", "sources": [{"id": "audit", "title": "2024 audit", "file": "docs/audit.md", "kind": "primary", "published": "2024-03-11"}],
 "claims": [{"id": "c1", "text": "Energy use fell 21%", "support": [{"source": "audit", "quote": "used 412 MWh, against 522 MWh in 2022"}],
   "calculation": "(522 - 412) / 522 * 100 = 21.07", "topic": "energy change", "value": 21, "confidence": "high",
   "against": [], "resolution": ""}], "open": []}
```

- A source has `file` (in the project) or `url` (read earlier with `fetch_page`). `kind`: `primary` or `secondary`.
- `quote`: the exact words, long enough to be found only once. Only claims the answer rests on need an entry; a handful is normal.
- Claims about the same quantity share a `topic`; if their `value` differs, give `against` and `resolution`.
- `report`: the finished text, or the path of a file, to list numbers in it that nothing backs. `save`: a path to keep the evidence as JSON.

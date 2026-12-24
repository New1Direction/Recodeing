# Working in parallel

Use helpers only when the question splits into parts that do not depend on each other and each needs several sources. For up to about six short documents, reading them yourself is faster and cheaper.

- Split into 2 to 5 parts that do not overlap. Give each one question, the places to look, and what would count as an answer.
- Helpers return claims with exact quotes. The program checks the quotes and drops a claim whose quote is not in the source; it lists what was dropped.
- Read the gaps and conflicts they report. Send one follow-up for the single most important gap, not a second round of everything.
- You settle conflicts and write the answer. Helpers only gather.

With many sources, keep the evidence as claims while you read, and check those before you write. `check_sources` takes them instead of a report:

```json
{"question": "...", "sources": [{"id": "audit", "title": "2024 audit", "file": "docs/audit.md", "kind": "primary", "published": "2024-03-11"}],
 "claims": [{"id": "c1", "text": "Energy use fell 21%", "support": [{"source": "audit", "quote": "used 412 MWh, against 522 MWh in 2022"}],
   "calculation": "(522 - 412) / 522 = 21.1%", "topic": "energy change", "value": 21.1, "confidence": "high",
   "against": [], "resolution": ""}], "open": [], "save": "evidence.json"}
```

A source has `file` or `url` (read with `fetch_page`); `kind` is `primary` or `secondary`. Claims about one quantity share a `topic`; when their `value` differs, put the losing quote under `against` and the reason in `resolution`. `report` works here too.

{{tool:research_parallel}}

{{tool:web}}

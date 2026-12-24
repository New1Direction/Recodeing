**research_parallel** sends up to 5 questions to helpers that read at the same time and return claims with exact quotes. The program checks every quote.

```json
{"question": "Should we move the archive to cold storage?",
 "parts": [{"question": "What does cold storage cost per TB-month, with retrieval, at our volume?", "where": ["docs/pricing/", "docs/usage-2025.csv"]},
           {"question": "How often were archived files read last year?", "where": ["logs/summary.md"]}]}
```

- `where`: files or folders, or addresses when web tools are on. A helper reads nothing outside its list, except pages it finds by searching.
- Each helper sees only its own part, so say everything it needs in `question`.
- `steps`: how many requests one helper may make (default by model, at most 16).
- The result lists per part: claims with their sources, conflicts, gaps, and claims dropped because a quote was not found.

# MCP cost

What selected MCP servers cost a conversation: the wait before the first request, and what finding a
held-back tool does to the provider's prompt cache. How both work is in the
[MCP guide](../../docs/MCP_GUIDE.md#when-a-server-starts).

| File | What it does |
| --- | --- |
| `server.py` | An MCP server with as many tools as you ask for and a start that takes as long as you say |
| `bench.py` | Runs whole conversations through real `recode` binaries, taking turns between them |

```bash
python3 bench/mcp/bench.py --program before=/path/to/old/recode --program after=/path/to/new/recode
```

```bash
python3 bench/mcp/bench.py --program before=/path/to/old/recode --program after=/path/to/new/recode --cache --model claude-opus-5-6 --repeats 3
```

The second one asks a real model and uses your plan or your key.

## Results, 25 December 2026

"Before" is commit `b5e80a5`. "After" starts servers on the first call and calls held-back tools through
`use_mcp_tool`. Both are release builds.

**The whole conversation, with a model that answers at once.** Median and range of 9. The first
conversation with a server is left out: it has to ask the server for its tools and takes as long as before.

| Conversation | Before | After |
| --- | ---: | ---: |
| No server | 30 ms (24 to 32) | 28 ms (24 to 45) |
| Server that starts at once, not used | 53 ms (51 to 67) | 29 ms (28 to 32) |
| Server that starts at once, one call | 62 ms (57 to 67) | 62 ms (57 to 70) |
| Server that takes 1 second to start, not used | 1,059 ms (1,055 to 1,061) | 29 ms (28 to 47) |
| Server that takes 1 second to start, one call | 1,061 ms (1,058 to 1,079) | 1,065 ms (1,057 to 1,073) |

**The prompt cache, with Claude Opus 5.6.** The model reads eight files, about 38,000 tokens. In the next
message it finds one of 40 tools and calls it. Tokens read from and written to the cache, middle of 3 runs,
which differed by less than 40 tokens:

| Request | Before: read, written | After: read, written |
| --- | ---: | ---: |
| Finds the tool | 11,422, 37,658 | 11,591, 37,665 |
| Calls it | 11,677, **38,212** | 49,256, **410** |
| Answers | 49,889, 81 | 49,662, 117 |

Before, the request after the search wrote the whole conversation to the cache again. At list price that
request's input cost about $0.19 before and $0.012 after. It grows with the conversation.

## Limits

- A server that is used costs the same wait as before. It only comes later.
- The start time is made up. Real servers take from a few milliseconds to several seconds.
- The cache was measured with one model, through a Claude plan (`--provider claude-agent`). Other
  providers cache in other ways, and some do not cache at all.
- With 8 MCP tools or fewer, and under 4 KB of descriptions, nothing is held back and the cache was
  never affected.
- One machine: 4 virtual cores, Linux.

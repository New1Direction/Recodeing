# Thread Debugger bench

Not finished. It is to measure the Thread Debugger on a real `recode dashboard` in a real browser with one command, and to check with
programs of its own, such as `git` and `diff`, that what it shows and brings back is right.

```bash
node bench/thread-debugger/run.mjs --recode /path/to/recode --quick
```

| File | What it does | State |
| --- | --- | --- |
| `run.mjs` | Runs the parts and writes `report.md`, `figures.json` and the tables as CSV | works, with the part `long` only |
| `many.mjs`, `page.mjs`, `server.mjs` | Long chats of 1,000 to 1,000,000 steps, in the page and as questions to the server | works |
| `story.mjs`, `shop.mjs`, `ways.mjs` | The project, what the scripted model does in it, and 30 ways to go on, of which 22 pass | works |
| `chats.mjs`, `overhead.mjs`, `repo.mjs`, `outside.mjs` | Eight chats and long answers; what recording costs; large projects and 1 to 30 branches; the checks from outside | written, never run, not part of `run.mjs` yet |
| the whole story in 15 steps | | not written |

## Limits

- `--quick` only says whether it works. Its times are good for nothing else.
- The long chats are made by repeating recorded turns. In them nothing was ever shortened, and the same calls come again and again.
- Times from a computer that does other work at the same time say little. The report names what else was going on.

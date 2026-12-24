**check_sources** checks a finished answer against its sources. Give it the answer; it finds the rest.

```json
{"report": "answer.md", "sources": ["sources/"]}
```

- `report`: the path of the file, or the text itself. `sources`: files, folders, or addresses read with `fetch_page`. Without it, the files and links the report names.
- It looks up every quotation of four words or more, and tells you the closest text when the words differ or come from another file than the sentence says. It works out every sum written as `(522 - 412) / 522 = 21.1%`. It lists numbers that no source has, files that are not there, and corrections you did not mention.
- `fix` lines are errors. `note` lines are things to look at once: leave them when you know why.

With many sources, `claims` can be checked instead of a report: the `parallel` section of `/research` shows how.

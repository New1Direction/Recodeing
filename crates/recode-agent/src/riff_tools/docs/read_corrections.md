**read_corrections** gives the mistakes the person reported in this project, newest first, and the lessons that were recorded.

```json
{"skip": 0}
```

- `corrections`: `id`, `when`, `note` in the person's words, `reply_began` with how the reply started, and `conversation` when it is known. `total` says how many there are. When `next_skip` is there, call again with it for the rest.
- `lessons`: `topic`, `lesson`, `recorded`, and `from`: the notes that its evidence names. Compare `recorded` with `when` to see whether a mistake came back.
- `{"command": true}` gives the text of `/investigate-mistakes` as it is used in this project, whether it is `built_in`, and `write_to`, the file for a changed one.

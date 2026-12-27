# recode-rack@v1

> **Status:** a specification. No version of Recodeing starts a rack tool yet, and a session whose
> settings name one says that they have no effect.

The **rack** turns any executable into a tool. Drop a script in a rack directory and the model
can call it. No server, no protocol library.

Rack tools run with your user's permissions, through the same gate as every other tool.

## Where the rack looks

In this order; the first tool with a given name wins:

1. `<project>/.recode/rack/`
2. `~/.config/recode/rack/`
3. each directory in the `rack_dirs` setting

Every regular file in those directories that is executable is a candidate. Files whose names
start with `.` or end in `~`, `.md` or `.txt` are skipped. Directories are not searched
recursively.

## Describe

Recodeing runs each candidate once at startup with `RECODE_RACK_ACTION=describe`, an empty
stdin, and a 5 second deadline. The tool prints one JSON object on stdout and exits 0:

```json
{"protocol":"recode-rack@v1",
 "name":"db_schema",
 "description":"Print the schema of one database table. Read-only.",
 "input_schema":{"type":"object",
                 "properties":{"table":{"type":"string","description":"Table name"}},
                 "required":["table"]},
 "effect":"read_only",
 "timeout_ms":30000}
```

| Field | Required | Meaning |
| --- | --- | --- |
| `protocol` | yes | Must be `recode-rack@v1`. |
| `name` | yes | `^[a-z][a-z0-9_]{0,47}$`. The model sees `rack__<name>`. |
| `description` | yes | Shown to the model. Say what comes back and whether it is outside content. |
| `input_schema` | no | JSON Schema for the input object. Default: an object with no properties. |
| `effect` | no | `read_only`, `idempotent_effect` or `non_idempotent_effect`. Default: `non_idempotent_effect`. |
| `timeout_ms` | no | Deadline for one execution. Default 120000, ceiling 600000. |

A candidate that exits non-zero, prints something else, or misses the deadline is skipped with a
warning that names the file. It never stops Recodeing from starting.

## Execute

When the model calls the tool, Recodeing runs the same file with `RECODE_RACK_ACTION=execute`
and the call's input as one JSON object on stdin.

| Channel | Meaning |
| --- | --- |
| stdout | The result the model reads. Plain text. |
| stderr | Shown live to the person. Added to the result only when the tool fails. |
| exit status 0 | Success. |
| any other exit status | The model is told the tool failed, with the status, stdout and stderr. |

The working directory is the turn's working directory.

## Environment

Rack tools receive the same scrubbed environment as `execute_command`, plus:

| Variable | Value |
| --- | --- |
| `RECODE_RACK_ACTION` | `describe` or `execute` |
| `RECODE_AGENT` | `recode` |
| `RECODE_VERSION` | the product version |
| `RECODE_TAKE_ID` | the take id (execute only) |
| `RECODE_PROJECT_ROOT` | the project root |

## A complete tool

```sh
#!/bin/sh
if [ "$RECODE_RACK_ACTION" = describe ]; then
  cat <<'JSON'
{"protocol":"recode-rack@v1","name":"line_count",
 "description":"Count lines in a file inside the project. Read-only.",
 "input_schema":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]},
 "effect":"read_only"}
JSON
  exit 0
fi
path=$(sed -n 's/.*"path"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p')
wc -l < "$RECODE_PROJECT_ROOT/$path"
```

## Limits

- Output is capped like command output: the head and the tail are kept, the middle is cut.
- A rack tool reports no call facts, so the gate cannot see which files it will touch. In `ask`
  mode every rack tool that is not `read_only` is asked about. The `effect` a tool declares is
  the tool author's claim; Recodeing does not verify it.
- When a booth is on, rack tools run inside it like any command.
- Describe output is cached for the life of the process. Edit a tool, restart `recode`.

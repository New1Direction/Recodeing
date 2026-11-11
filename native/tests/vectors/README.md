# korg-ledger@v1 conformance vectors

These files are copied, byte for byte, from the korg repository. They are the frozen oracle the
tape module in `native/src/tape*.c` must reproduce. Do not edit them here.

| Here | Source: `github.com/New1Direction/korg`, directory `spec/korg-ledger-v1/` |
| --- | --- |
| `conformance.json` | `conformance.json` (the manifest: one entry per vector) |
| `*.jsonl` | `vectors/*.jsonl` (11 journals) |
| `redaction/korg-redact-v1.json` | `vectors/redaction/korg-redact-v1.json` |

Fetched 2026-11-10 at revision 1.1 of the specification (last commit touching that directory:
`6f8ef7f39e1a6c599819f10a9c9d796402efb8e2`, 2026-10-13). Each file's git blob hash was compared
with the hash GitHub reports for it.

## What uses them

`native/tests/test_tape.c` reads `conformance.json` and, for every vector it lists, checks:

- the chain verdict (`verify`: clean, or an error naming the expected `seq`),
- the tip (`tip_entry_hash`), both as stored and as recomputed from the last event,
- the causal-link errors (`dag_errors`), exactly and in order,
- that every `*.jsonl` file in this directory is listed in the manifest.

Vectors that declare `redaction` also pin the `korg-redact@v1` lint (`redaction_errors`). That lint
and `redaction/korg-redact-v1.json` belong to the `recode-tape` crate. The C test checks only the
chain and the causal links of those vectors.

The test finds this directory relative to its own binary. Set `RECODE_TAPE_VECTORS` to point it
somewhere else.

## Updating

Copy the files again from the same paths, unchanged, and run `make -C native test-tape`. A new
`*.jsonl` file must come with the `conformance.json` that lists it, or the test fails.

## Limits

- The vectors cover the hash chain and the causal links. They do not cover per-event signatures
  (`event_sig`) or the anchors sidecar, which the native layer does not implement.
- No vector contains a non-integer number. How such an event is reported is fixed by
  `recode_native.h` and tested with journals built inside `test_tape.c`.

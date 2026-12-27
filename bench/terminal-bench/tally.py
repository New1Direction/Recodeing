"""What one trial did, read from the event log of either engine and put into the same words.

`recode` writes `recode-line@v1` (spec/recode-line-v1.md), `recode-solo` the events of
`recode-solo@v1` (spec/recode-solo-v1.md).

# Limits

- `recode` sends a request again inside its HTTP code and says nothing about it, so for it the number
  is unknown and not 0.
- A call *repeats* when it is the same as the call right before it, name and arguments. Solo leaves
  arguments of 20,000 bytes and more out of its log. Such a call is never counted as a repeat.
- A command that ends with anything but 0 is a failed call in both engines, also where a failure is
  what the model wanted to see, as with a test that should fail.
- The calls of `recode`'s helpers are not counted. Their tokens are.
"""

from __future__ import annotations

import json
from collections.abc import Iterable
from dataclasses import asdict, dataclass
from typing import Any

import prices

EDIT_TOOLS = frozenset({"patch", "write_file", "delete_file", "move_file"})
SOLO_REFUSAL = "Not allowed"
MICRO_USD = 1_000_000

Line = dict[str, Any]


@dataclass(frozen=True)
class Usage:
    fresh: int | None = None
    output: int | None = None
    cache_read: int | None = None
    cache_write: int | None = None

    @property
    def known(self) -> bool:
        return self.fresh is not None and self.output is not None


@dataclass(frozen=True)
class Tally:
    """`None` is what the log does not say."""

    requests: int | None
    resent: int | None
    usages: tuple[Usage, ...]  # of each request whose reply was whole
    total: Usage | None  # everything the engine used, helpers included; None when that is not known
    calls: int = 0
    failed_calls: int = 0
    repeated_calls: int = 0
    edits: int = 0
    failed_edits: int = 0
    refused_calls: int = 0
    models: tuple[str, ...] = ()
    reported_cost_usd: float | None = None


@dataclass(frozen=True)
class Call:
    name: str
    given: str | None  # the arguments, or None when the log leaves them out


def lines_of(text: str) -> list[Line]:
    """The JSON objects of a log, one to a line. A last line that was cut off is passed over."""
    found = []
    for raw in text.splitlines():
        try:
            line = json.loads(raw)
        except json.JSONDecodeError:
            continue
        if isinstance(line, dict):
            found.append(line)
    return found


def summed(usages: Iterable[Usage]) -> Usage:
    usages = tuple(usages)
    return Usage(
        *(sum(count or 0 for count in counts) for counts in zip(*map(_counts, usages)))
        if usages
        else (0, 0, 0, 0)
    )


def _counts(usage: Usage) -> tuple[int | None, ...]:
    return usage.fresh, usage.output, usage.cache_read, usage.cache_write


def _repeats(calls: list[Call]) -> int:
    return sum(call.given is not None and call == before for before, call in zip(calls, calls[1:]))


# --- recode ---------------------------------------------------------------------------------------


def _recode_usage(usage: Line | None) -> Usage:
    usage = usage or {}
    return Usage(
        usage.get("input_tokens"),
        usage.get("output_tokens"),
        usage.get("cache_read_input_tokens"),
        usage.get("cache_creation_input_tokens"),
    )


def of_recode(lines: list[Line]) -> Tally:
    result = next((line for line in reversed(lines) if line.get("type") == "result"), None)
    main = [line for line in lines if not line.get("parent_tool_use_id")]
    # A last meter without counts only settles the total.
    meters = [_recode_usage(line.get("usage")) for line in main if line.get("subtype") == "meter"]
    usages = tuple(usage for usage in meters if usage.known)
    calls, models = _recode_calls(main)
    ended = [line for line in main if line.get("type") == "user" and line.get("tool")]
    failed = [line for line in ended if any(b.get("is_error") for b in _blocks(line))]
    requests = result.get("num_turns") if result else None
    total = _recode_usage(result.get("usage")) if result else Usage()
    if requests == 0:
        total = Usage(0, 0, 0, 0)
    cost = result.get("total_cost_usd") if result else None
    return Tally(
        requests=requests,
        resent=None,
        usages=usages,
        total=total if total.known else None,
        calls=len(calls),
        failed_calls=len(failed),
        repeated_calls=_repeats(calls),
        edits=sum(call.name in EDIT_TOOLS for call in calls),
        failed_edits=sum(line["tool"].get("name") in EDIT_TOOLS for line in failed),
        refused_calls=len((result or {}).get("permission_denials") or ()),
        models=models,
        reported_cost_usd=cost,
    )


def _blocks(line: Line) -> list[Line]:
    content = (line.get("message") or {}).get("content")
    return (
        [block for block in content if isinstance(block, dict)] if isinstance(content, list) else []
    )


def _recode_calls(main: list[Line]) -> tuple[list[Call], tuple[str, ...]]:
    replies = [line for line in main if line.get("type") == "assistant"]
    calls = [
        Call(block.get("name", "?"), json.dumps(block.get("input"), sort_keys=True))
        for line in replies
        for block in _blocks(line)
        if block.get("type") == "tool_use"
    ]
    models = {(line.get("message") or {}).get("model") for line in replies} - {None}
    return calls, tuple(sorted(models))


# --- recode-solo ----------------------------------------------------------------------------------


def of_solo(lines: list[Line]) -> Tally:
    events: dict[str, list[Line]] = {}
    for line in lines:
        events.setdefault(line.get("event", ""), []).append(line)
    receipts = [line.get("receipt") or {} for line in events.get("turn.end", [])]
    # A turn that began and has no receipt was cut off: what it had in flight is not known.
    whole = bool(receipts) and len(receipts) == len(events.get("turn.start", []))
    counted = [
        Usage(
            line.get("input"), line.get("output"), line.get("cache_read"), line.get("cache_write")
        )
        for line in events.get("usage", [])
    ]
    usages = tuple(usage for usage in counted if usage.known)
    known = whole and all((receipt.get("tokens") or {}).get("known") for receipt in receipts)
    costs = [receipt.get("cost_micro_usd") for receipt in receipts]
    calls = [_solo_call(line) for line in events.get("call.start", [])]
    failed = [line for line in events.get("call.end", []) if line.get("error")]
    return Tally(
        requests=sum(receipt.get("requests") or 0 for receipt in receipts) if whole else None,
        resent=sum(receipt.get("resent") or 0 for receipt in receipts) if whole else None,
        usages=usages,
        total=summed(usages) if known else None,
        calls=len(calls),
        failed_calls=len(failed),
        repeated_calls=_repeats(calls),
        edits=sum(call.name in EDIT_TOOLS for call in calls),
        failed_edits=sum(line.get("name") in EDIT_TOOLS for line in failed),
        refused_calls=sum(str(line.get("text", "")).startswith(SOLO_REFUSAL) for line in failed),
        models=tuple(sorted({receipt["model"] for receipt in receipts if receipt.get("model")})),
        reported_cost_usd=sum(costs) / MICRO_USD if whole and None not in costs else None,
    )


def _solo_call(line: Line) -> Call:
    given = line.get("args")
    return Call(line.get("name", "?"), json.dumps(given, sort_keys=True) if given else None)


# --- both -----------------------------------------------------------------------------------------


def priced(found: Tally, model: str) -> tuple[float | None, float | None]:
    """The cost at list prices, and the least it can have been. None is unknown."""
    seen = prices.cost_usd(model, found.usages) if found.usages else None
    if found.total is None:
        return None, seen
    if summed(found.usages) == Usage(*(count or 0 for count in _counts(found.total))):
        cost = prices.cost_usd(model, found.usages)
        return cost, cost
    # Helpers used the rest. One rate for all prompts prices a sum; a rate by length does not.
    row = prices.listed(model)
    if row is None or row.long_from:
        return None, seen
    cost = prices.cost_usd(model, [found.total])
    return cost, cost


def metadata(found: Tally, model: str) -> Line:
    """What is kept of a trial in its `result.json`."""
    cost, at_least = priced(found, model)
    total = found.total or Usage()
    kept = {key: value for key, value in asdict(found).items() if key not in ("usages", "total")}
    return {
        **kept,
        "models": list(found.models),
        "tokens": {
            "input": total.fresh,
            "output": total.output,
            "cache_read": total.cache_read,
            "cache_write": total.cache_write,
        },
        "list_cost_usd": cost,
        "list_cost_at_least_usd": at_least,
    }

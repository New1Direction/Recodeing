"""What a trial cost at list prices, worked out the same way for both engines.

`recode` counts its tokens and writes no cost into its JSON output, and `recode-solo` writes one. Two
ways of counting money would compare the counting, so both are priced here, from their token counts and
from the one table that both engines are built with (`solo/src/models_table.inc`, generated from
`crates/recode-llm`).

# Limits

- List prices, not a bill. Discounts, and fees for searches a provider runs, are not in it.
- A cache count that the provider did not report counts as none, as it does in both engines. OpenAI
  reports no cache writes, so for its models the cost can be a little too low, in both arms alike.
"""

from __future__ import annotations

import re
import time
from collections.abc import Iterable
from dataclasses import dataclass
from functools import cache
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from tally import Usage

TABLE = Path(__file__).resolve().parents[2] / "solo/src/models_table.inc"
RATES = r"\{(\d+), (\d+), (\d+), (\d+)\}"
# {id, context, most output, price, long-prompt from, long price, change at, new price}
ROW = re.compile(rf'^\{{"([^"]+)", \d+, \d+, {RATES}, (\d+), {RATES}, (\d+)u?, {RATES}\}},$', re.M)
PER = 1_000_000 * 1_000_000  # micro-dollars for a million tokens


@dataclass(frozen=True)
class Rates:
    """Micro-dollars for a million tokens."""

    fresh: int
    output: int
    cache_read: int
    cache_write: int


@dataclass(frozen=True)
class Listed:
    rates: Rates
    long_from: int
    long_rates: Rates
    change_at: int
    new_rates: Rates

    def rates_for(self, prompt: int, at: float) -> Rates:
        if self.long_from and prompt > self.long_from:
            return self.long_rates
        if self.change_at and at >= self.change_at:
            return self.new_rates
        return self.rates


@cache
def table() -> dict[str, Listed]:
    found = {}
    for row in ROW.findall(TABLE.read_text()):
        numbers = [int(number) for number in row[1:]]
        found[row[0]] = Listed(
            rates=Rates(*numbers[0:4]),
            long_from=numbers[4],
            long_rates=Rates(*numbers[5:9]),
            change_at=numbers[9],
            new_rates=Rates(*numbers[10:14]),
        )
    return found


def listed(model: str) -> Listed | None:
    """The row of `model`, given as `<provider>/<model>` or as the model alone."""
    return table().get(model.rpartition("/")[2])


def cost_usd(model: str, usages: Iterable[Usage], at: float | None = None) -> float | None:
    """The cost of these requests. None when the model or a count is not known, never 0 for it."""
    row = listed(model)
    if row is None:
        return None
    total = 0
    for usage in usages:
        if usage.fresh is None or usage.output is None:
            return None
        read, write = usage.cache_read or 0, usage.cache_write or 0
        rates = row.rates_for(usage.fresh + read + write, time.time() if at is None else at)
        total += usage.fresh * rates.fresh + usage.output * rates.output
        total += read * rates.cache_read + write * rates.cache_write
    return total / PER

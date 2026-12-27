"""What decides, fixed before any result: the primary endpoints, their margin, and the names of the figures.

PROTOCOL.md says the same in words, and `test_engines.py` fails when the two differ. Everything that is not
listed in `PRIMARY` or `COUNTED` is a description: it gets an interval but takes no part in the decision.
"""

from __future__ import annotations

from dataclasses import dataclass

import stats

MARGIN = 1.10
CANDIDATE, BASELINE = "solo", "recode"


@dataclass(frozen=True)
class Endpoint:
    probe: str
    metric: str
    candidate: str = CANDIDATE
    baseline: str = BASELINE

    @property
    def name(self) -> str:
        return f"{self.probe}.{self.metric}"


# Lower is better for all of them.
PRIMARY = (
    Endpoint("turn", "ms"),
    Endpoint("turn", "cpu_ms"),
    Endpoint("turn", "footprint_peak_mib"),
    Endpoint("stream", "cpu_us_per_piece"),
    Endpoint("tools", "read_file@3000"),
    Endpoint("tools", "search_code@3000"),
    Endpoint("commands", "ms_per_command"),
    Endpoint("edit", "ms_per_patch", "solo-plain", "recode-plain"),
    Endpoint("going_back", "changing_turn_ms@3000"),
    Endpoint("growth", "footprint_mib@1000"),
    Endpoint("long_context", "ms_per_step@4MB"),
    Endpoint("long_context", "open_again_ms"),
)
# Of `recovery`: none of these may happen even once, to either engine.
COUNTED = ("not_opened", "repeated", "forgotten")

# Where a higher figure is not simply worse. They get a ratio and no verdict.
NO_VERDICT = {"libraries", "p_core_share", "warm_minstructions", "threads", "loops_per_minute", "last_over_first", "rss_peak_mib",
              "rss_mib", "idle_rss_mib", "model_server_share", "model_server_cpu_ms", "pageins", "dropped_pageins"}  # fmt: skip

LABELS = {
    "ms": "wall time, ms", "cpu_ms": "CPU time with child processes, ms", "own_cpu_ms": "CPU time of the engine alone, ms",
    "children_cpu_ms": "CPU time of its child processes, ms", "own_minstructions": "instructions of the engine alone, millions",
    "p_core_share": "share of them on performance cores", "own_energy_mj": "energy of the engine alone, mJ",
    "footprint_peak_mib": "peak footprint, MiB", "rss_peak_mib": "peak RSS, MiB", "written_kib": "written to disk, KiB",
    "pageins": "pages read from disk", "as_built_mib": "file as built, MiB", "stripped_mib": "file without symbols, MiB",
    "warm_ms": "start, warm, ms", "dropped_ms": "start, file dropped from the cache, ms",
    "dropped_pageins": "pages read from disk at that start", "warm_minstructions": "instructions of a start, millions",
    "cpu_us_per_piece": "CPU per piece, all at once, µs", "kinstructions_per_piece": "instructions per piece, thousands",
    "cpu_ms_per_mb": "CPU per MB of stream in large pieces, ms",
    "cpu_us_per_live_piece_with_events": "CPU per piece, one by one, printed as JSON, µs",
    "launch_to_text_ms": "program start to first text, ms", "message_to_request_ms": "message to request, ms",
    "text_delay_ms": "first piece in to first text out, ms", "reply_to_ready_ms": "end of reply to ready again, ms",
    "wakeups_per_s": "wake-ups per second", "cpu_ms_per_s": "CPU per second, ms", "footprint_mib": "footprint, MiB", "rss_mib": "RSS, MiB",
    "ms_per_turn": "time of a turn, ms", "kib_per_turn": "footprint per turn, KiB", "ms_per_step": "engine's own time per step, ms",
    "written_mib": "written to disk, MiB", "open_again_ms": "opened again and answered, ms", "ms_per_command": "own time per command, ms",
    "cpu_ms_per_command": "CPU per command, ms", "ms_per_patch": "own time per edit, ms", "first_turn_ms": "first turn in a project, ms",
    "same_turn_ms": "turn that changes nothing, ms", "changing_turn_ms": "turn that changes 100 files, ms",
    "turn_footprint_mib": "peak footprint of a turn, MiB", "undo_ms": "undo of that turn, ms",
    "active_s": "active: time for all, s", "active_footprint_mib": "active: peak footprint of all, MiB",
    "active_mib_per_agent": "active: footprint per agent, MiB", "idle_footprint_mib": "idle: footprint of all, MiB",
    "idle_mib_per_agent": "idle: footprint per agent, MiB", "idle_wakeups_per_s": "idle: wake-ups per second of all",
    "minutes_per_1000_loops": "minutes for 1,000 loops", "loops_per_minute": "loops per minute", "last_over_first": "last minute over first",
    "own_mj_per_loop": "energy of the engine alone per loop, mJ",
}  # fmt: skip


def label(metric: str) -> str:
    base, _, at = metric.partition("@")
    return LABELS.get(base, base) + (f" (at {at})" if at else "")


def judged(metric: str) -> bool:
    return metric.partition("@")[0] not in NO_VERDICT


def compared(probes: dict, endpoint: Endpoint, seed: int) -> dict:
    """One endpoint with its verdict. An endpoint without samples is "not tested", which never counts as good."""
    by_arm = probes.get(endpoint.probe, {}).get("samples", {}).get(endpoint.metric, {})
    if endpoint.candidate not in by_arm or endpoint.baseline not in by_arm:
        return {"pairs": 0, "dropped": 0, "ratio": None, "ratio_low": None, "ratio_high": None, "verdict": "not tested"}
    found = stats.compare(by_arm[endpoint.candidate], by_arm[endpoint.baseline], seed)
    return {**found, "verdict": stats.verdict(found["ratio_low"], found["ratio_high"], MARGIN)}


def decide(probes: dict, seed: int, quiet: bool) -> dict:
    """The one decision: is solo at least not worse in every primary endpoint, and did it lose nothing?

    All of them have to hold at once, so testing many needs no correction: each more can only make a "yes" harder.
    """
    each = {one.name: compared(probes, one, seed) for one in PRIMARY}
    facts = probes.get("recovery", {}).get("facts", {})
    lost: dict[str, dict[str, int] | None] = {}
    for engine in (CANDIDATE, BASELINE):
        counts = facts.get(engine)
        lost[engine] = None
        if counts:
            lost[engine] = {"kills": counts["kills"], "not_opened": counts["kills"] - counts["opened"], "repeated": counts["repeated"],
                            "forgotten": counts["forgotten"]}  # fmt: skip
    good = [name for name, one in each.items() if one["verdict"] in ("better", "not worse")]
    worse = [name for name, one in each.items() if one["verdict"] == "worse"]
    open_ones = [name for name in each if name not in good and name not in worse]
    solo = lost[CANDIDATE]
    if not quiet:
        answer = "no claim: this run is exploratory"
    elif worse or (solo and any(solo[kind] for kind in COUNTED)):
        answer = "no: solo is worse in at least one primary endpoint, or lost work"
    elif open_ones or solo is None:
        answer = "open: at least one primary endpoint is unclear or was not tested"
    else:
        answer = "yes: solo is not worse in any primary endpoint and lost no work"
    return {"answer": answer, "margin": MARGIN, "each": each, "worse": worse, "open": open_ones, "recovery": lost}

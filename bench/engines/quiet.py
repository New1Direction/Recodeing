"""Whether the machine was quiet enough for the timings to mean anything.

Looked at before the run, after every repetition, and around every probe while nothing of this program
runs. One broken rule makes the whole run exploratory. The rules are in PROTOCOL.md and are not to be
loosened after a run that failed them.

# Limits

- During a repetition the engines use the CPU themselves, so other load is only seen between them.
- `swap` is the whole system's and stays high after an old shortage. That still fails the check, as pages
  that come back in the middle of a run cost time. A restart clears it.
"""

from __future__ import annotations

import fcntl
import os
import time
from dataclasses import dataclass, field

import mac

IDLE_PERCENT = 90.0
IDLE_PERCENT_BETWEEN = 85.0
SWAP_MIB = 64.0
NORMAL_PRESSURE = 1
NOMINAL_HEAT = 0
BUILD_LOCK = "/tmp/build.lock"
# The machine the project's owner set as the target. It has no fan; other M4 models have one.
TARGET_MODELS = ("Mac16,12", "Mac16,13")


def build_running(path: str = BUILD_LOCK) -> bool:
    """Whether somebody holds the lock that heavy builds on this machine take. Only looks, never waits."""
    try:
        handle = os.open(path, os.O_RDONLY)
    except OSError:
        return False
    try:
        fcntl.flock(handle, fcntl.LOCK_SH | fcntl.LOCK_NB)
        return False
    except OSError:
        return True
    finally:
        os.close(handle)


def problems(look: dict) -> list[str]:
    """The rules one look at the machine breaks. A figure that could not be read breaks its rule."""

    def broken(name: str, good: bool | None, text: str) -> list[str]:
        if look.get(name) is None:
            return [f"{name} could not be read"] if name in look else []
        return [] if good else [text]

    idle, least = look.get("cpu_idle_percent"), look.get("cpu_idle_needed", IDLE_PERCENT)
    swap, heat, pressure = look.get("swap_mib"), look.get("thermal_level"), look.get("memory_pressure")
    return [
        *broken("cpu_idle_percent", idle is not None and idle >= least, f"the CPU was {idle or 0:.0f} % idle, not {least:.0f} %"),
        *broken("swap_mib", swap is not None and swap <= SWAP_MIB, f"{swap or 0:.0f} MiB of swap in use, more than {SWAP_MIB:.0f}"),
        *broken("memory_pressure", pressure == NORMAL_PRESSURE, f"memory pressure was at level {pressure}"),
        *broken("thermal_level", heat == NOMINAL_HEAT, f"thermal pressure was at level {heat}"),
        *broken("mains", look.get("mains") is True, "it ran on battery"),
        *broken("low_power_mode", look.get("low_power_mode") is False, "Low Power Mode was on"),
        *broken("build_running", look.get("build_running") is False, "a build held the build lock"),
    ]


@dataclass
class Watch:
    """Looks at the machine and keeps what it saw."""

    looks: list[dict] = field(default_factory=list)
    reasons: dict[str, int] = field(default_factory=dict)
    heat: mac.Thermal = field(default_factory=mac.Thermal)
    started: float = field(default_factory=time.monotonic)
    # A probe that is meant to load the machine says so. Its own heat is then a result and not a fault.
    heating: bool = False

    def _keep(self, when: str, look: dict) -> dict:
        look = {"when": when, "at_s": round(time.monotonic() - self.started, 1), **look}
        self.looks.append(look)
        for problem in problems({k: v for k, v in look.items() if not (self.heating and k == "thermal_level")}):
            self.reasons[problem] = self.reasons.get(problem, 0) + 1
        return look

    def full(self, when: str, needed: float = IDLE_PERCENT, seconds: float = 2.0) -> dict:
        """While nothing of this program runs: before it starts, between two probes, at the end."""
        look = {
            "cpu_idle_percent": mac.cpu_idle_percent(seconds),
            "cpu_idle_needed": needed,
            **self._cheap(),
            **mac.power(),
            "build_running": build_running(),
            "busy": mac.busy_processes(),
            "load": round(os.getloadavg()[0], 2),
        }
        return self._keep(when, look)

    def tick(self, when: str) -> dict:
        """After a repetition: only what costs a few microseconds to ask."""
        return self._keep(when, self._cheap())

    def _cheap(self) -> dict:
        return {
            "swap_mib": mac.swap_used_mib(),
            "memory_pressure": mac.pressure_level(),
            "available_mib": mac.available_mib(),
            "thermal_level": self.heat.level(),
        }

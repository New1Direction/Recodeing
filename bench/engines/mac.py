"""What macOS says about a process and about the machine, without root.

Processes: `proc_pid_rusage`, which gives physical footprint (what Activity Monitor calls Memory),
instructions, energy and wake-ups of any process of this user. The machine: CPU idle time, memory
pressure, swap, thermal level, power source.

# Limits

- Footprint leaves out pages that are only the program's own file, clean and droppable. Resident size
  counts those, and counts shared ones once for each process. Both are reported, for that reason.
- Every figure is of one process. What its children used is not in it.
- `energy_nj` is the kernel's estimate and not a measurement at the wall. See `ENERGY_NEEDS_CPU_MS`.
- Anything that cannot be read is `None`.
"""

from __future__ import annotations

import ctypes
import os
import subprocess
import time
from collections.abc import Iterable
from dataclasses import dataclass, fields
from pathlib import Path

# Tried on an M4 with a program that only burns CPU: from 10 ms of CPU on the figure grows in line with
# the time, near 2.6 W on a performance core. At 2 to 6 ms it came out 10 to 80 times too small, and
# not always. So the energy of anything short is reported as unknown.
ENERGY_NEEDS_CPU_MS = 20.0

_libc = ctypes.CDLL(None, use_errno=True)
_RUSAGE_INFO_V6 = 6
_FIELDS = """user_time system_time pkg_idle_wkups interrupt_wkups pageins wired_size resident_size
phys_footprint proc_start_abstime proc_exit_abstime child_user_time child_system_time child_pkg_idle_wkups
child_interrupt_wkups child_pageins child_elapsed_abstime diskio_bytesread diskio_byteswritten
cpu_time_qos_default cpu_time_qos_maintenance cpu_time_qos_background cpu_time_qos_utility
cpu_time_qos_legacy cpu_time_qos_user_initiated cpu_time_qos_user_interactive billed_system_time
serviced_system_time logical_writes lifetime_max_phys_footprint instructions cycles billed_energy
serviced_energy interval_max_phys_footprint runnable_time flags user_ptime system_ptime pinstructions
pcycles energy_nj penergy_nj secure_time_in_system secure_ptime_in_system neural_footprint
lifetime_max_neural_footprint interval_max_neural_footprint""".split()


class _RusageV6(ctypes.Structure):
    """`struct rusage_info_v6` of <sys/resource.h>."""

    _fields_ = [
        ("uuid", ctypes.c_uint8 * 16),
        *((name, ctypes.c_uint64) for name in _FIELDS),
        ("reserved", ctypes.c_uint64 * 9),
    ]


class _Timebase(ctypes.Structure):
    _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]


class _SwapUsage(ctypes.Structure):
    _fields_ = [("total", ctypes.c_uint64), ("free", ctypes.c_uint64), ("used", ctypes.c_uint64),
                ("page", ctypes.c_uint32), ("encrypted", ctypes.c_int)]  # fmt: skip


def _tick_ms() -> float:
    base = _Timebase()
    _libc.mach_timebase_info(ctypes.byref(base))
    return base.numer / base.denom / 1e6


_TICK_MS = _tick_ms()


@dataclass(frozen=True)
class Usage:
    """One process at one moment. Everything but the two sizes only ever grows."""

    footprint_kib: float
    rss_kib: float
    footprint_peak_kib: float
    cpu_ms: float
    children_cpu_ms: float
    instructions: float
    p_instructions: float
    energy_mj: float
    wakeups: float
    written_kib: float

    def since(self, before: Usage) -> dict[str, float]:
        """What was used between two moments."""
        return {field.name: getattr(self, field.name) - getattr(before, field.name) for field in fields(self)}


def usage(pid: int) -> Usage | None:
    """`None` if there is no such process, or it is not this user's."""
    raw = _RusageV6()
    if _libc.proc_pid_rusage(ctypes.c_int(pid), ctypes.c_int(_RUSAGE_INFO_V6), ctypes.byref(raw)) != 0:
        return None
    return Usage(
        footprint_kib=raw.phys_footprint / 1024,
        rss_kib=raw.resident_size / 1024,
        footprint_peak_kib=raw.lifetime_max_phys_footprint / 1024,
        cpu_ms=(raw.user_time + raw.system_time) * _TICK_MS,
        children_cpu_ms=(raw.child_user_time + raw.child_system_time) * _TICK_MS,
        instructions=raw.instructions,
        p_instructions=raw.pinstructions,
        energy_mj=raw.energy_nj / 1e6,
        wakeups=raw.pkg_idle_wkups + raw.interrupt_wkups,
        written_kib=raw.logical_writes / 1024,
    )


def believable_energy(energy_mj: float | None, cpu_ms: float | None) -> float | None:
    """The energy, or `None` for a run too short for the kernel to have accounted for it."""
    if energy_mj is None or cpu_ms is None or cpu_ms < ENERGY_NEEDS_CPU_MS or energy_mj <= 0:
        return None
    return energy_mj


def children(pid: int) -> list[int]:
    """The processes this one has started and not yet reaped."""
    found = (ctypes.c_int * 256)()
    count = _libc.proc_listchildpids(ctypes.c_int(pid), found, ctypes.sizeof(found))
    return list(found[: max(0, min(count, 256))])


def footprint_kib(pids: Iterable[int]) -> float:
    """Of these processes and what they started, now. A process that has gone counts as nothing."""
    total = 0.0
    for pid in pids:
        for one in (pid, *children(pid)):
            seen = usage(one)
            total += seen.footprint_kib if seen else 0.0
    return total


def threads(pid: int) -> int | None:
    done = subprocess.run(["ps", "-M", "-p", str(pid)], capture_output=True, text=True, check=False)
    lines = len(done.stdout.splitlines())
    return lines - 1 if done.returncode == 0 and lines > 1 else None


# --- the machine ----------------------------------------------------------------------------------


def sysctl(name: str) -> int | None:
    value, size = ctypes.c_uint64(0), ctypes.c_size_t(8)
    if _libc.sysctlbyname(name.encode(), ctypes.byref(value), ctypes.byref(size), None, 0) != 0:
        return None
    return value.value


def sysctl_text(name: str) -> str | None:
    text, size = ctypes.create_string_buffer(256), ctypes.c_size_t(256)
    if _libc.sysctlbyname(name.encode(), text, ctypes.byref(size), None, 0) != 0:
        return None
    return text.value.decode()


def swap_used_mib() -> float | None:
    value, size = _SwapUsage(), ctypes.c_size_t(ctypes.sizeof(_SwapUsage))
    if _libc.sysctlbyname(b"vm.swapusage", ctypes.byref(value), ctypes.byref(size), None, 0) != 0:
        return None
    return value.used / (1 << 20)


def pressure_level() -> int | None:
    """1 normal, 2 warning, 4 critical."""
    return sysctl("kern.memorystatus_vm_pressure_level")


def available_mib() -> float | None:
    """Memory the system could give out without swapping, by its own reckoning."""
    percent, total = sysctl("kern.memorystatus_level"), sysctl("hw.memsize")
    return None if percent is None or total is None else percent / 100 * total / (1 << 20)


class Thermal:
    """The thermal pressure level of the system: 0 nominal, 1 moderate, 2 heavy, 3 trapping, 4 sleeping."""

    def __init__(self) -> None:
        self._token = ctypes.c_int(0)
        name = b"com.apple.system.thermalpressurelevel"
        self._works = _libc.notify_register_check(name, ctypes.byref(self._token)) == 0

    def level(self) -> int | None:
        state = ctypes.c_uint64(0)
        if not self._works or _libc.notify_get_state(self._token, ctypes.byref(state)) != 0:
            return None
        return state.value


def _cpu_ticks() -> tuple[int, int] | None:
    """Idle and all ticks of all cores since the start of the system."""
    ticks, count = (ctypes.c_uint32 * 4)(), ctypes.c_uint32(4)
    if _libc.host_statistics(_libc.mach_host_self(), 3, ticks, ctypes.byref(count)) != 0:
        return None
    return ticks[2], sum(ticks)


def cpu_idle_percent(seconds: float) -> float | None:
    """How idle all cores together were while this waited."""
    before = _cpu_ticks()
    time.sleep(seconds)
    after = _cpu_ticks()
    if before is None or after is None or after[1] <= before[1]:
        return None
    return 100 * (after[0] - before[0]) / (after[1] - before[1])


def power() -> dict[str, bool | None]:
    """Whether it runs on mains power, and whether Low Power Mode is on."""
    source = subprocess.run(["pmset", "-g", "batt"], capture_output=True, text=True, check=False).stdout
    settings = subprocess.run(["pmset", "-g"], capture_output=True, text=True, check=False).stdout
    low = [line.split()[-1] for line in settings.splitlines() if "lowpowermode" in line or "powermode" in line.split()]
    return {
        "mains": "AC Power" in source if source else None,
        "low_power_mode": low[0] == "1" if low else None,
    }


def busy_processes(own: Iterable[int] = (), at_least: float = 10.0) -> list[dict[str, float | str]]:
    """Other programs using the CPU now, by file name only: arguments and paths can hold private things."""
    listed = subprocess.run(["ps", "-Ao", "pid=,pcpu=,comm="], capture_output=True, text=True, check=False).stdout
    skip = {os.getpid(), *own}
    found = []
    for line in listed.splitlines():
        pid, percent, command = line.split(None, 2)
        if int(pid) not in skip and float(percent) >= at_least:
            found.append({"name": Path(command).name[:40], "cpu_percent": float(percent)})
    return sorted(found, key=lambda one: -float(one["cpu_percent"]))[:8]


def machine() -> dict[str, str | int | None]:
    """What was measured on. No host name: it often holds the owner's name."""
    memory = sysctl("hw.memsize")
    return {
        "model": sysctl_text("hw.model"),
        "cpu": sysctl_text("machdep.cpu.brand_string"),
        "performance_cores": sysctl("hw.perflevel0.physicalcpu"),
        "efficiency_cores": sysctl("hw.perflevel1.physicalcpu"),
        "memory_gib": memory // (1 << 30) if memory else None,
        "macos": sysctl_text("kern.osproductversion"),
        "build": sysctl_text("kern.osversion"),
    }


# --- the file cache -------------------------------------------------------------------------------

_libc.mmap.restype = ctypes.c_void_p
_libc.mmap.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_long]
_libc.msync.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_int]
_libc.mincore.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_char_p]
_libc.munmap.argtypes = [ctypes.c_void_p, ctypes.c_size_t]


def drop_from_cache(path: str) -> float | None:
    """Drop a file's pages from memory, so that they are read from the disk again. Needs no root.

    Returns the share of the file that is still cached, which the caller has to look at: a file that some
    process is running cannot be dropped whole. Only ever call this on a private copy.
    """
    size, page = os.path.getsize(path), os.sysconf("SC_PAGE_SIZE")
    handle = os.open(path, os.O_RDONLY)
    try:
        at = _libc.mmap(None, size, 1, 1, handle, 0)  # PROT_READ, MAP_SHARED
    finally:
        os.close(handle)
    if at == ctypes.c_void_p(-1).value:
        return None
    pages = (size + page - 1) // page
    seen = ctypes.create_string_buffer(pages)
    try:
        if _libc.msync(at, size, 2) != 0 or _libc.mincore(at, size, seen) != 0:  # MS_INVALIDATE
            return None
    finally:
        _libc.munmap(at, size)
    return sum(byte & 1 for byte in seen.raw) / pages

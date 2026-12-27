"""Where the comparison is not even. Read in the code of both engines, or counted by `syncs`.

Each entry: the probes it touches, what differs, whom it favours, where to look, and what the harness does.
They are copied into every result, so that no figure travels without them.
"""

from __future__ import annotations

from dataclasses import asdict, dataclass

ALL = "all"


@dataclass(frozen=True)
class Difference:
    probes: tuple[str, ...]
    what: str
    favours: str
    evidence: tuple[tuple[str, str], ...]  # a file and words that are in it; a test looks for them
    handling: str


DIFFERENCES = (
    Difference(
        ("turn", "tools", "edit", "commands", "going_back", "long_context", "crowd", "sustained"),
        "Durability. `recode` syncs its database before and after each request and its edits with F_FULLFSYNC, which also empties the "
        "disk's own cache. Solo syncs its journal before an effect and at the end of a turn, and never uses F_FULLFSYNC.",
        "solo",
        (
            ("solo/src/journal.cpp", "fsync"),
            ("crates/recode-store/src/schema.rs", '"synchronous", "FULL"'),
            ("crates/recode-tools/src/files/patch.rs", ".sync_all()"),
        ),
        "Counted by `syncs`. The arms `-plain` (F_FULLFSYNC becomes fsync) and `-nowait` (no sync) show what it is worth. The primary "
        "endpoint for edits uses `-plain`. Solo is not made more durable by any arm.",
    ),
    Difference(
        ("turn", "tools", "long_context", "first_output", "crowd", "sustained"),
        "The first request. `recode` offers 32 tools in about 26 KB, solo 11 in about 6 KB. The scripted model reads neither, "
        "a real one is paid for both.",
        "solo",
        (("bench/engines/probes_short.py", '"first_request"'),),
        "The arm `solo-padded` sends as many bytes. `tools.disable` in the settings of `recode` had no effect in the version that was measured, so its list "
        "could not be cut to the common tools. All probes call only tools that both have.",
    ),
    Difference(
        ("turn", "first_output", "going_back", "long_context", "crowd", "sustained"),
        "`recode` also keeps a full-text index of the conversation, a tape and a memory file. Solo has none of these.",
        "solo",
        (("crates/recode-store/src/schema.rs", "USING fts5"), ("crates/recode-tape/src/memory.rs", "memory projection")),
        "Named only: there is no setting that turns them off.",
    ),
    Difference(
        ("commands", "tools", "sustained"),
        "`recode` walks the project before and after each command to say which files changed. Solo does not say it.",
        "solo",
        (("crates/recode-tools/src/command/snapshot.rs", "MAX_SNAPSHOT_ENTRIES"),),
        "The arm `recode-quiet` turns it off.",
    ),
    Difference(
        ("stream", "first_output"),
        "`recode` looks for credentials in the model's reply while it streams. Solo looks at tool results and the person's text only.",
        "solo",
        (
            ("solo/src/turn.cpp", 'kv("role", "assistant").kv("text", reply.text)'),
            ("crates/recode/src/agent_setup.rs", "set_redact_prose(args.partial_messages || !args.stream_json"),
        ),
        "Named only. A key in a model's reply is printed whole by solo.",
    ),
    Difference(
        ("going_back", "turn"),
        "What an undo can bring back. `recode` keeps at most 1,500 files, 512 KiB each and 16 MiB in all, in memory. Solo keeps every "
        "file up to 64 MiB on disk and starts git to list them.",
        "recode above 1,500 files, where it does less",
        (
            ("crates/recode-ext/src/turn_undo.rs", "MAX_WORKSPACE_FILES: usize = 1500"),
            ("solo/src/snapshot_internal.hpp", "kMaxFile = 64u << 20"),
        ),
        "The files that came back are counted. An undo that did not bring back all of them has no time.",
    ),
    Difference(
        ("turn", "going_back", "crowd", "sustained"),
        "Most of a short turn of solo is git, a program of its own. Another git gives another figure.",
        "depends on git",
        (("solo/src/snapshot.cpp", "ls-files"),),
        "The git found first is recorded with the cost of one listing. CPU time is given with and without child processes; footprint and "
        "energy are of the engine alone.",
    ),
    Difference(
        ("crowd",),
        "One process with many agents. Solo has sessions in one process and a swarm; the swarm does not sync its members' journals. "
        "`recode` has only `--worktree-task`, at most four at a time, each with a git worktree.",
        "solo",
        (("solo/src/agent.cpp", "set_durable(!o.swarm_member)"), ("crates/recode-agent/src/worktree.rs", "max_parallel: 4")),
        "Sessions are compared, the swarm is shown under its own name. Above four `recode` is marked unsupported.",
    ),
    Difference(
        ("crowd",),
        "Many processes share one home. Those of `recode` wait for one database, those of solo have a journal each.",
        "solo",
        (("crates/recode-store/src/lib.rs", "another process's write lock"), ("solo/src/journal.cpp", "fsync")),
        "Named only: it is how both are used.",
    ),
    Difference(
        ("first_turn",),
        "What the first turn in a new home sets up: `recode` makes a database, solo a store of snapshots.",
        "neither",
        (("bench/engines/probes_short.py", "def first_turn"),),
        "Every other probe starts in a home that has already finished one conversation.",
    ),
    Difference(
        ("recovery",),
        "Solo goes on with the interrupted work by itself when it is opened again. `recode` waits for the person.",
        "recode in time, solo in convenience",
        (("bench/engines/probes_load.py", "goes on with the interrupted work"),),
        "The time to open again is a description. Opening the wrong conversation counts as a failure.",
    ),
)

# What the task asked for, and what became of it.
COVERAGE = (
    ("warm start", "start", "implemented"),
    ("cold start", "start", "in part: only the program's own file is dropped from the cache. System libraries stay; that needs root or a restart"),
    ("binary size", "size", "implemented"),
    ("idle and peak memory, footprint and RSS", "idle, turn, growth", "implemented"),
    ("CPU time", "turn and most others", "implemented"),
    ("idle wake-ups", "idle", "implemented"),
    ("time to first streamed output", "first_output", "implemented"),
    ("cost of a streamed piece, JSON", "stream", "implemented"),
    ("latency of each tool", "tools, commands, edit", "implemented"),
    ("search and edits in 100, 3,000, 10,000 files", "tools", "implemented"),
    ("process creation", "commands, syncs", "implemented"),
    ("snapshot and restore", "going_back", "implemented; `recode` cannot restore everything above 1,500 files"),
    ("long context", "long_context", "implemented up to 5 MB"),
    ("memory at 10, 100, 1,000 turns", "growth", "implemented"),
    ("crash recovery", "recovery", "implemented for a killed process. Impossible here: a power cut"),
    ("1 to 1,024 agents", "crowd", "implemented with a memory guard. One process with more than 4: unsupported by `recode`"),
    ("energy", "own_energy_mj", "in part: engine's process only, and only above 20 ms of CPU. Whole-machine power needs root"),
    ("ten minutes of load", "sustained", "implemented. Says nothing about a machine without a fan unless run on one"),
)


def for_probe(name: str) -> list[dict]:
    return [asdict(one) for one in DIFFERENCES if name in one.probes or ALL in one.probes]

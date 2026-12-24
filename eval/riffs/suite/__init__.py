"""The tasks of the riff evaluation: 47 in five domains, ten of them written after the riffs were
frozen, and 4 ordinary coding tasks."""

from . import autoresearch, cinematic, controls, design, fresh, research, visualize

TASKS = [
    *research.TASKS,
    *design.TASKS,
    *visualize.TASKS,
    *cinematic.TASKS,
    *autoresearch.TASKS,
    *controls.TASKS,
    *fresh.TASKS,
]

"""The tasks of the riff evaluation: 37 in five domains and 4 ordinary coding tasks."""

from . import autoresearch, cinematic, controls, design, research, visualize

TASKS = [
    *research.TASKS,
    *design.TASKS,
    *visualize.TASKS,
    *cinematic.TASKS,
    *autoresearch.TASKS,
    *controls.TASKS,
]

"""The tasks of the riff evaluation: 56 in five domains and 4 ordinary coding tasks. Of the 56, ten
were written after the riffs were first frozen, and nine after two of them were frozen again."""

from . import autoresearch, cinematic, controls, design, fresh, held_out, research, visualize

TASKS = [
    *research.TASKS,
    *design.TASKS,
    *visualize.TASKS,
    *cinematic.TASKS,
    *autoresearch.TASKS,
    *controls.TASKS,
    *fresh.TASKS,
    *held_out.TASKS,
]

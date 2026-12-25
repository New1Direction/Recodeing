"""How many layers move differently between two pictures of a page. For pages that draw their
layers on a canvas, where there are no elements to follow."""

from __future__ import annotations

from pathlib import Path

import numpy as np
from PIL import Image

SHRINK = 4
BLOCK = 16
DOWN, ACROSS = 66, 20
# A block is found again when it differs by less than this part of its contrast.
CLOSE = 0.25
# Blocks with less contrast than this, in grey levels, hold nothing to follow. Hills in haze have 3 to 6.
FAINT = 3


def _load(path: Path) -> np.ndarray:
    picture = Image.open(path).convert("L")
    size = (picture.width // SHRINK, picture.height // SHRINK)
    return np.asarray(picture.resize(size, Image.Resampling.BOX), dtype=np.float32)


def _maps(still: np.ndarray, before: np.ndarray, after: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    """For each block that has detail and does not move by itself: its centre, and how badly it
    matches at every shift, in units of its own contrast."""
    high, wide = before.shape
    framed = np.pad(after, ((DOWN, DOWN), (ACROSS, ACROSS)), constant_values=1e4)
    centres, maps = [], []
    for y in range(0, high - BLOCK + 1, BLOCK // 2):
        for x in range(0, wide - BLOCK + 1, BLOCK):
            block = before[y : y + BLOCK, x : x + BLOCK]
            contrast = block.std()
            if contrast < FAINT or np.abs(block - still[y : y + BLOCK, x : x + BLOCK]).mean() > 1.5:
                continue
            area = framed[y : y + BLOCK + 2 * DOWN, x : x + BLOCK + 2 * ACROSS]
            views = np.lib.stride_tricks.sliding_window_view(area, (BLOCK, BLOCK))
            miss = np.abs(views - block).mean(axis=(2, 3)) / contrast
            if miss.min() < CLOSE:
                centres.append((x + BLOCK / 2, y + BLOCK / 2))
                maps.append(miss)
    return np.array(centres).reshape(-1, 2), np.array(maps)


def _fits(centres: np.ndarray, maps: np.ndarray, zoom: float, across: float, down: float) -> np.ndarray:
    """Which blocks are found again where this shift and zoom would put them. An edge matches
    anywhere along itself, so a block is asked about one place, not for its best one."""
    column = np.rint(zoom * centres[:, 0] + across).astype(int) + ACROSS
    row = np.rint(zoom * centres[:, 1] + down).astype(int) + DOWN
    held = np.zeros(len(maps), dtype=bool)
    each = np.arange(len(maps))
    for i in (-1, 0, 1):
        for j in (-1, 0, 1):
            r, c = row + i, column + j
            inside = (r >= 0) & (r < maps.shape[1]) & (c >= 0) & (c < maps.shape[2])
            held[inside] |= maps[each[inside], r[inside], c[inside]] < CLOSE
    return held


def layers_between(still: Path, before: Path, after: Path) -> int:
    """Each layer is one shift and one zoom that explains a good part of the blocks. A single
    picture that is moved and zoomed is one layer, however differently its corners move."""
    centres, maps = _maps(_load(still), _load(before), _load(after))
    enough = max(8, 0.08 * len(maps))
    if len(maps) < 12:
        return 0
    chance = np.random.default_rng(1)
    layers = 0
    while len(maps) >= enough:
        flat = maps.reshape(len(maps), -1).argmin(axis=1)
        moved = np.stack([flat % maps.shape[2] - ACROSS, flat // maps.shape[2] - DOWN], axis=1)
        tries = [(0.0, *moved[i]) for i in chance.integers(len(maps), size=60)]
        for one, two in chance.integers(len(maps), size=(300, 2)):
            apart = centres[one] - centres[two]
            if apart @ apart > 60**2:
                zoom = float(apart @ (moved[one] - moved[two])) / float(apart @ apart)
                tries.append((zoom, *(moved[one] - zoom * centres[one])))
        best = max(tries, key=lambda t: _fits(centres, maps, *t).sum())
        near = [(best[0] + z, best[1] + x, best[2] + y) for z in (-0.01, -0.005, 0, 0.005, 0.01) for x in (-2, -1, 0, 1, 2) for y in (-2, -1, 0, 1, 2)]
        found = max((_fits(centres, maps, *t) for t in near), key=lambda held: held.sum())
        if found.sum() < enough:
            break
        layers += 1
        centres, maps = centres[~found], maps[~found]
    return layers


def most_layers(shots: Path, count: int) -> int:
    return max((layers_between(*(shots / f"flow{i}{part}.png" for part in "abc")) for i in range(count)), default=0)

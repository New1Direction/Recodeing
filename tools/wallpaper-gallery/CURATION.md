# How the collection was chosen

Fifty candidate worlds were considered and twenty were built. This page records the sources,
the licensing position, the candidates, and why each was kept or dropped.

## Sources and licensing

| Source | Licence position | How it was used |
| --- | --- | --- |
| [pbakaus/radiant](https://github.com/pbakaus/radiant) | MIT | Surveyed for range (94 scenes) and for its habits: visibility pause, capped pixel ratio, pointer input. No code taken. |
| [souranyp-stack/koi-pond-garden](https://github.com/souranyp-stack/koi-pond-garden) | MIT | Reference for the subject (a koi pond seen from above). No code taken. |
| [adoin/Fish-Pool](https://github.com/adoin/Fish-Pool) | MIT | Reference for spine-following fish bodies. No code taken. |
| [enonforetsam/fluid](https://github.com/enonforetsam/fluid) | MIT | Reference for packaging a dependency-free WebGL background. No code taken. |
| Shadertoy | Each shader is CC BY-NC-SA 3.0 unless its author says otherwise | Not redistributable in a commercial product. Techniques only, written from the maths. |
| OpenProcessing | CC BY-NC-SA by default | Same: techniques only. |
| NEORT | Set per work, often all rights reserved | Same: techniques only. |
| CodePen | Public pens are MIT | Not searched pen by pen; nothing taken. |
| Codrops | Article code is free to use, demos' assets often are not | Read as articles; nothing taken. |

Every scene in the collection is an original implementation. That keeps one licence for the whole
set and avoids carrying attribution for twenty separate works. The licences above were read from
each repository's metadata and each site's published default terms; individual gallery works
were not checked one by one, which is the reason nothing from them was adapted.

## The fifty

Scores are 1 to 5. "Fit" weighs readability behind text and cost together.

| # | Candidate | Family | Art | Fit | Decision |
| --- | --- | --- | --- | --- | --- |
| 1 | Kintsugi: broken glaze mended with gold | craft | 5 | 5 | **Built** |
| 2 | Suminagashi paper marbling | craft | 5 | 4 | **Built** |
| 3 | Ukiyo-e woodblock sea | craft | 5 | 4 | **Built** |
| 4 | Karesansui raked dry garden | craft | 5 | 5 | **Built** |
| 5 | Shibori indigo resist dye | craft | 4 | 4 | **Built** |
| 6 | Sumi-e brush strokes forming a landscape | craft | 4 | 3 | Dropped: overlaps Suminagashi; strokes read as noise at small sizes |
| 7 | Sashiko stitching growing across cloth | craft | 3 | 4 | Dropped: too close to Shibori's cloth |
| 8 | Origami crease patterns folding | craft | 4 | 2 | Dropped: needs real 3D folding to convince; flat version is a geometric cliché |
| 9 | Urushi lacquer with maki-e dust | craft | 4 | 4 | Dropped: gold-on-black identity already held by Kintsugi |
| 10 | Washi paper with embedded fibres and leaves | craft | 3 | 5 | Dropped: beautiful but static; little to animate |
| 11 | Koi pond from above | living | 5 | 4 | **Built** |
| 12 | Physarum transport networks | living | 5 | 4 | **Built** |
| 13 | Lenia continuous life | living | 5 | 3 | **Built** |
| 14 | Gray-Scott reaction-diffusion as wet coral | living | 4 | 4 | **Built** (Turing coral) |
| 15 | Synchronising fireflies over a paddy | living | 5 | 5 | **Built** |
| 16 | Chladni plate sand figures | living | 5 | 5 | **Built** |
| 17 | Starling murmuration at dusk | living | 4 | 4 | Dropped: flocking already shown by Koi |
| 18 | Diffusion-limited frost crystals | living | 4 | 3 | Dropped: grows to a finished state; restarting it shows a seam |
| 19 | Differential-growth lines (brain coral) | living | 4 | 2 | Dropped: cost grows without bound as the line lengthens |
| 20 | L-system plants in wind | living | 3 | 3 | Dropped: reads as a screensaver |
| 21 | Ant colony pheromone trails | living | 3 | 3 | Dropped: the same mechanism as Physarum with a weaker picture |
| 22 | Coral polyps feeding in a current | living | 4 | 2 | Dropped: needs many soft bodies to look alive |
| 23 | Pool caustics over tiles | optics | 5 | 4 | **Built** |
| 24 | Rain on a night window | optics | 5 | 4 | **Built** |
| 25 | Black hole with lensed disk | optics | 5 | 5 | **Built** (Event horizon) |
| 26 | Thin-film soap interference | optics | 5 | 4 | **Built** |
| 27 | Bioluminescent shoreline | optics | 5 | 5 | **Built** (Sea sparkle) |
| 28 | Prism dispersion and rainbows on a wall | optics | 4 | 3 | Dropped: bright by nature; fights text |
| 29 | Moire of two rotating gratings | optics | 3 | 2 | Dropped: op-art flicker is tiring behind reading |
| 30 | Volumetric god rays through leaves (komorebi) | optics | 5 | 3 | Dropped for now: strong idea, needs a canopy model to avoid looking like noise |
| 31 | Lightning and storm cloud | optics | 4 | 2 | Dropped: flashes behind text |
| 32 | Ferrofluid spikes under a magnet | optics | 4 | 3 | Dropped: one object in the centre, where the chat sits |
| 33 | Heat shimmer over a road | optics | 3 | 3 | Dropped: little to look at |
| 34 | Stained glass with moving sun | optics | 4 | 3 | Dropped: Voronoi cells already used by Kintsugi |
| 35 | Vector CRT with phosphor decay | retro | 5 | 5 | **Built** (Phosphor) |
| 36 | One-bit dithered dusk landscape | retro | 5 | 5 | **Built** (Dither dusk) |
| 37 | Teletext or ANSI art scrolling | retro | 3 | 3 | Dropped: folded into Glyph weather |
| 38 | Demoscene copper bars and plasma | retro | 2 | 2 | Dropped: plasma is on the reject list |
| 39 | Wireframe vector landscape flyover | retro | 3 | 3 | Dropped: the existing Lattice scene already covers it |
| 40 | Game of Life in pixels | retro | 2 | 4 | Dropped: Lenia is the richer successor |
| 41 | VHS tracking and tape noise | retro | 3 | 2 | Dropped: an effect over nothing |
| 42 | Voxel island diorama at night | world | 5 | 3 | **Built** (Voxel isle) |
| 43 | Weather system in text cells | world | 5 | 5 | **Built** (Glyph weather) |
| 44 | Tiny city with traffic at night | world | 4 | 3 | Dropped: overlaps Voxel isle |
| 45 | Terraced rice fields through the seasons | world | 4 | 3 | Dropped: paddy already the setting for Fireflies |
| 46 | Model railway looping through hills | world | 4 | 2 | Dropped: too much authored geometry for a procedural scene |
| 47 | Orrery of a small solar system | world | 3 | 4 | Dropped: floating circles |
| 48 | Tide pool with anemones | world | 4 | 3 | Dropped: overlaps Caustics and Sea sparkle |
| 49 | Snow falling on a shrine gate | world | 4 | 4 | Dropped for now: good candidate for a later set |
| 50 | Bamboo grove in wind with drifting mist | world | 4 | 4 | Dropped for now: good candidate for a later set |

## What decided it

- **One identity per mechanism.** Where two candidates rest on the same technique, the one with
  the stronger picture stayed: Physarum over ant trails, Lenia over Life, Kintsugi over stained
  glass.
- **Dark and quiet by default.** Candidates that are bright or flashing by nature (prisms,
  lightning, moire) were dropped however good they look alone.
- **Nothing that ends.** Growth that reaches a finished state (frost, differential growth) was
  dropped because restarting it shows.
- **Not in the middle.** A single centred object competes with the chat column.

## Limits

The scores are one reviewer's judgement, not a measured ranking. Candidates were weighed as
ideas and techniques; no user study was run.

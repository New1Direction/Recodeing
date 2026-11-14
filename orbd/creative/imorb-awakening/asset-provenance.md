# Reference asset provenance

Created 2026-10-14 in [this production thread](https://ampcode.com/threads/T-01a13cbb-e04c-7309-bf62-ed467953b9d5). All three images are Painter-generated concept references, not screenshots of ImOrb, licensed stock, production telemetry, approved brand marks, or outputs of FF Frames. No named studio or protected character was used as a style reference. Underlying Painter model/version and seeds were not exposed; do not claim deterministic regeneration or legal clearance solely from a prompt.

| File | Actual dimensions | Origin |
| --- | --- | --- |
| `assets/orb-reference.png` | 1536×1024 | [Original model sheet](https://ampcode.com/user-content/attachments/51fdf750532401d5c99a1e91784b0802df0d2039421286e88e4b918e45fb78ba-file.png), no input images |
| `assets/factory-reference.png` | 1672×941 | [Set look reference](https://ampcode.com/user-content/attachments/d4a702254801e27f6e6c72e16cacbbaedf38d8e9a8c38fc0ba02e954960b747b-file.png), conditioned on model sheet |
| `assets/storyboard.png` | 1363×1154 | [Revised six-panel storyboard](https://ampcode.com/user-content/attachments/0c141b12f47592c4d61c960992637e7bd2b89257970839ba4acc2caf29ae70f1-file.png), conditioned on first board, set reference and model sheet |

The first board was inspected and superseded because sleepers' rings were lit and the aerial camera was too low. It is not included in the pack. The revised board better separates states and scales. All images have opaque backgrounds; no transparent-asset claim is made.

## Generation briefs and reference order

The full exact tool requests are preserved in the linked thread. The following are compact reproduction briefs, **not verbatim prompt logs**; use the production README's more precise locked bible for future shots.

1. **Model sheet:** six views, 3 columns × 2 rows, neutral charcoal studio background, no text; pearl flattened sphere, dark navy inset face, two mint eyes, two floating fingerless mittens, equatorial seam and small crown ring. Front, side, rear three-quarter, asleep front, curious tilt, working three-quarter. No scenery. Opaque background.
2. **Set reference:** model-sheet image as input 1. Cinematic front three-quarter 50 mm view of one hero inside a closed cylindrical chamber on graphite plinth, mint ring, internal crescent desk with exactly three blank pads, one pane of dots/short bars. Repeated dark factory, long aisle, distant ivory gantry. No text or interface. Output did not honor whole-cap framing or sleeping-neighbor light state; retained for materials and geometry only.
3. **Initial board:** model sheet as input 1, set as input 2. Two columns × three rows, textless cinematic panels: sleeping wide; awake close; working medium; rising pullback with waves; high aerial start; high aerial end with dark title region. Review found insufficient activation-state differentiation and camera elevation.
4. **Revised board:** initial board as input 1, set as input 2, model sheet as input 3. Explicitly turn dormant rings and floor conduits off in top-left, turn background rings off in hero shots, elevate middle-right to a downward view with distant half asleep; bottom-left aerial majority active/rear dark; bottom-right higher aerial all active and dark upper quarter. Preserve characters, cylinders and three-pad desks. This is the delivered board.

## What visual inspection did and did not establish

- Model sheet: six usable views, no text/logo, consistent pearl/navy/mint identity. Crown placement is not a reliable rear-view model and must be locked before production.
- Set: readable glass enclosure, two mittens, three blank pads, abstract pane. Background activation and cap cropping are unsuitable for an endpoint.
- Revised board: distinct sleep/wake/work/wave/aerial progression; tiny marks are not readable code at delivered resolution. It is not a count-accurate layout or proof of temporal continuity. No motion model was run.
- Image generation does not establish trademark clearance or model-provider commercial-use terms. Check the chosen providers and distribution rights before a public release.
- DejaVu Sans Bold is a real font used only during postproduction, not generated lettering. Obtain it with its license from the DejaVu distribution; the fallback uses the installed Debian font, without bundling font files.

## Future take log

Record one row per actual generated take, not per desired seed:

```text
shot / take / tool + model version / generated date / exact prompt file /
FF file + SHA256 / LF file + SHA256 / other reference hashes /
actual seed or not exposed / native fps + size + duration / chosen trim /
rights record / continuity verdict / selected or rejected + reason
```

Use `sha256sum creative/imorb-awakening/assets/*.png` to fingerprint the delivered references. The planned seed numbers in the README were not used by Painter.

## Executed validation — 2026-10-14

- `bash -n creative/imorb-awakening/assemble.sh`: passed.
- CSV ranges independently checked against 0–120,120–216,216–312,312–456,456–600: passed, five shots / 25 seconds.
- `assemble.sh` run on five conformed static storyboard clips: `PASS: 600 frames, 24 fps, 25.000 s.` Both ProRes master and H.264 export completed. `ffprobe -count_frames` independently reported 1920×1080, 24/1, 600 frames, 25.000000 seconds.
- Same run with a **synthetic silent** 25-second stereo 48 kHz PCM WAV tested audio wiring: H.264 + AAC, 48 kHz, two channels, both streams 25 seconds. This is not a music mix or loudness approval.
- Negative controls: a 95-frame S03 was rejected (96 required); pre-existing output files were rejected without overwrite.
- Title boundary check on the static ProRes plate: bright-pixel counts inside the title region were 245,245,26147,26147,26147,245 at frames 527,528,534,593,594,599. The same baseline reflections before and after the title confirm it disappears at the specified boundaries. The initial test assumed an almost-black area; it was corrected to account for those plate reflections, with no change to production code.
- The 25-second silent timing preview was visually inspected: five static holds, cuts at 5/9/13/19 seconds, post-only two-line title, no stretched panels or clipped type. **No character/camera animation, wave timing or eye animation is validated by still holds.**
- Self-contained review page: template checker passed; all three embedded images loaded. Chromium at 1280 px and 390 px had no document horizontal overflow. All figures and five tables were captured and inspected; initial premature smooth-scroll captures were replaced with settled captures.
- Application gates are separate from this creative validation: the configured Ship workflow runs the full suite, with its outcome reported in the thread. No application code, gates, migrations or behavior changed. No FF Frames renderer or upstream motion generator was run.

The thread's downloadable bundle adds `previews/imorb-storyboard-timing-preview.mp4` and `previews/imorb-post-title-preview.jpg`. They are editorial timing/type studies derived from low-resolution storyboard panels, not native-resolution film masters. Preview crops from the 1363×1154 board: S01 672×378 at (2,1); S02 at (688,1); S03 672×350 at (2,387); S04 at (688,387); S05 672×378 at (688,760). Scaled to fit 1920×1080 without stretching, held for the CSV durations, then assembled by `assemble.sh`. There is no simulated camera movement or synthesized soundtrack.

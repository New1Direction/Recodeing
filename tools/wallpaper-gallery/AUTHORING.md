# Writing a wallpaper scene

A scene is one small real-time artwork that runs behind the dashboard. Each scene is one file in
`crates/recode-server/ui/src/wallpapers/`, named `NN-id.js`, that registers itself. Read
`_runtime.js` (the kit and the player) and the three reference scenes before writing one:

| File | Kind | Shows |
| --- | --- | --- |
| `10-kintsugi.js` | `kit.shader` | one fragment shader, cursor as a light |
| `11-turing.js` | `kit.feedback` | a simulation that reads its own last state |
| `12-fireflies.js` | `kit.canvas2d` | agents drawn with Canvas 2D |

## The contract

```js
"use strict";
// Name: one line on what it is.
// Technique: what is simulated or computed, in plain words.
(() => {
  const { register, kit } = globalThis.RecodeScenes;
  register({
    id: "kebab-id",          // also the file name after the number
    name: "Short Name",
    note: "Five words on what you see",
    family: "craft" | "living" | "optics" | "retro" | "world",
    scale: 0.6,              // render scale against CSS pixels x min(dpr, 1.5); soft scenes 0.5, crisp 0.8
    fps: 30,                 // default 30; 60 only if motion needs it
    fixedHeight: 180,        // optional: pixel-art scenes draw on a fixed grid and are scaled up crisply
    pixelated: true,         // optional: with fixedHeight, nearest-neighbour upscaling
    warmup: 0,               // frames to simulate before the first visible frame (simulations)
    create: kit.shader(`...`) | kit.feedback({...}) | kit.canvas2d((ctx) => ({ draw(frame) {} })),
  });
})();
```

`create` may also be your own function `(canvas, scene) => ({ draw(frame), dispose(release) }) | null`
when the kit is not enough (for example WebGL2 with point sprites). Return `null` if the browser
cannot run it. `dispose` must free every GPU object you made.

### What every frame gives you

| Field / uniform | Meaning |
| --- | --- |
| `frame.time` / `u_time` | Seconds on a clock that runs faster while the agent works. Do not use `Date.now()`. |
| `frame.dt` | Seconds since the last frame (0 for a still frame). |
| `frame.activity` / `u_act` | 0.12 at rest, up to 0.9 while the agent works. Make the world visibly busier, not just faster. |
| `frame.pulse` / `u_pulse` | Jumps to about 1 when a turn ends, decays in under a second. One gesture: a bloom, a ripple, a flare. |
| `frame.colors.bg/a/b` / `u_bg`, `u_a`, `u_b` | The theme: background, accent, second accent, each `[r,g,b]` in 0..1. |
| `frame.pointer.x/y` / `u_mouse` | Cursor, 0..1, y up, eased. `frame.pointer.vx/vy` / `u_mvel` is its speed; `active` fades after it stops. |
| `frame.seed` / `u_seed` | A random number fixed for this run. |
| `frame.width/height` / `u_res` | Canvas size in pixels. It changes: never cache it. |

`kit.shader` bodies are GLSL ES 1.0: write `void main()` and set `gl_FragColor`. `hash(vec2)`,
`noise(vec2)` and `fbm(vec2)` are provided. `kit.feedback` bodies are GLSL ES 3.0: use
`texture()`, write `outColor`, and read `u_prev` (sim) or `u_state` (display), with `u_px`,
`u_sres`, `u_dt`, `u_frame`.

## The bar

Each scene must be a distinct living world with its own identity: a place, a material or a
creature, not an effect. Reject on sight: plain gradients, generic particle networks with lines
between dots, floating geometric shapes, plasma, "aurora blobs", anything that reads as a stock
website hero. If two scenes could be mistaken for each other, one of them is wrong.

Non-negotiable:

- **Readable behind text.** Measured on the `prism` palette at rest with `gallery.luma()`:
  mean at most 0.24, text-column mean at most 0.26. Bright detail is welcome when it is small
  or lives at the edges. The dashboard adds a 35% scrim and frosted panels on top.
- **Follows the theme.** Build the scene from `u_bg`, `u_a` and `u_b`. A fixed signature colour
  is fine when it is the point (gold, phosphor green, indigo), but the ground must come from
  `u_bg` so the `paper` (light) palette gives a deliberate light version, not a black hole.
- **Never repeats visibly.** No loop a person could spot in a minute; no hard seam when the
  canvas resizes; no state that dies out or saturates after ten minutes.
- **Cursor.** A subtle, physical response: a light, a breeze, a ripple, a disturbance. Never a
  trail of sparkles following the pointer.
- **Activity and pulse.** `u_act` changes the world's behaviour; `u_pulse` gives one gesture.
- **Cost.** `gallery.bench(120).msPerFrame` at the default window size should be at most 6 ms
  on this machine; 8 ms is the ceiling. Lower `scale` or simplify before going over.
- **No dependencies, no network, no images, no fonts.** Everything is computed.
- **Small and plain.** One file, at most about 300 lines, no `console.log`, named constants
  instead of magic numbers where a number carries meaning, a header comment naming the technique.

## The loop: render, look, fix

Compiling is not done. A scene is done when you have looked at real renders and would hang it
on a wall.

1. Serve the repo root (already running on port 8765): the gallery is at
   `http://127.0.0.1:8765/tools/wallpaper-gallery/`. It loads each source file on its own, so
   no build step is needed and one broken file does not stop the others.
2. `?scene=<id>&bare=1` shows the scene alone. `?scene=<id>` puts it behind a stand-in
   dashboard. Add `&palette=tokyo|amber|synth|paper`, `&act=0.9`, `&dim=35`.
3. Take a screenshot, open the image, and judge it as art direction: composition, depth,
   material, light, what the eye lands on, whether it is a place. Then fix what is weak and
   look again. Expect at least three rounds per scene.
4. Check in the page: `gallery.problem()` (shader errors), `gallery.luma()`,
   `gallery.bench(120)`, `gallery.setActivity(0.9)`, `gallery.pulse(1)`.
5. Check the still on the contact sheet (`/tools/wallpaper-gallery/`): it must read at 300 px.

## Limits

The gallery is a development tool and is not shipped. Its benchmark times batches of frames at
one window size on one machine and subtracts the cost of the pixel readback that forces the GPU
to finish; it does not read GPU load or GPU memory directly, and it is only meaningful when
nothing else is using the GPU.

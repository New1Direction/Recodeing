# Live wallpapers

The dashboard can run a live wallpaper behind the workspace: a built-in generative scene, your
own video or image, or a self-contained HTML/WebGL page. Open the appearance menu (the palette
button in the top bar) and pick one under **Live wallpaper**.

## What you can use

| Kind | Files | Notes |
| --- | --- | --- |
| Built-in | 24 scenes, listed below | Computed live, drawn with the active theme's colours, and responsive to the cursor. |
| Video | `.mp4`, `.m4v`, `.webm`, `.mov`, `.mkv`, `.ogv` | Muted and looped. Whether a file plays depends on the codecs your browser supports. |
| Image | `.gif`, `.png`, `.jpg`, `.webp`, `.avif` | Animated GIF, WebP and AVIF animate. |
| Page | `.html`, `.htm` | One self-contained file, 8 MB or less. See the rules below. |

Add a file with **Add your own** or drop it on the picker. Files are copied into the
`wallpapers` folder of your Recodeing config directory, up to 64 files of 256 MB each. They are
never read from a project, so a cloned repository cannot supply a wallpaper.

**Dim** and **Blur** keep text readable over a busy wallpaper. The choice and both settings are
remembered across launches.

## The built-in scenes

![The twenty scenes of the collection.](assets/wallpaper-collection.jpg)

Each is a real-time simulation or shader, not a recording. They are grouped in the picker.

| Group | Scene | What it is |
| --- | --- | --- |
| Craft | Kintsugi | Broken glaze mended with gold; the cursor is the lamp. |
| Craft | Suminagashi | Ink rings on water, drawn out into fine bands by a slow current. |
| Craft | Ukiyo waves | A woodblock-print sea: flat colour, key lines, paper grain. |
| Craft | Karesansui | A raked dry garden with stones, lit by a low sun. |
| Craft | Shibori | Indigo resist-dyed cotton, with the weave showing. |
| Living | Turing coral | Reaction-diffusion growth that drifts between spots, stripes and mazes. |
| Living | Fireflies | A paddy at night; the flashing falls into step when the agent is busy. |
| Living | Koi pond | Koi with jointed spines under lily pads; they come to the cursor, then lose interest. |
| Living | Physarum | Slime-mould agents laying and following trails into a vein network. |
| Living | Lenia | Smooth cellular automata: soft creatures that glide and collide. |
| Living | Chladni | Sand on a vibrating plate settling into figures, then moving to the next. |
| Optics | Caustics | Light through a rippled pool onto tiles. |
| Optics | Rain on glass | Drops refracting city lights; the cursor wipes the mist. |
| Optics | Event horizon | A black hole with its disk bent over the top by gravity. |
| Optics | Soap film | Thin-film interference colours computed from film thickness. |
| Optics | Sea sparkle | Night surf with plankton that glow where the water is disturbed. |
| Worlds | Voxel isle | A small island diorama at night with a lighthouse. |
| Worlds | Glyph weather | A weather system drawn entirely in character cells. |
| Retro | Phosphor | A vector display: a beam tracing figures with phosphor decay. |
| Retro | Dither dusk | A one-bit dithered landscape on a low pixel grid. |
| Classic | Aurora, Tide, Embers, Lattice | The four original wallpapers, unchanged. |

How the twenty were chosen from fifty candidates, and the licensing position, is in
[`tools/wallpaper-gallery/CURATION.md`](../tools/wallpaper-gallery/CURATION.md). All twenty are
original implementations.

### Cost

Measured one scene at a time in the development gallery on an Apple Silicon Mac, in an
1803×974 window. GPU time is read from the driver with a timer query around each frame;
"busy" is with agent activity at 0.9. Scenes run at up to 30 frames a second.

| Scene | GPU ms per frame (rest / busy) | Main-thread ms | Render size |
| --- | --- | --- | --- |
| Kintsugi | 3.95 / 3.85 | 0.00 | 1149×621 |
| Phosphor | 3.36 / 4.44 | 0.08 | 1042×563 |
| Karesansui | 1.80 / 1.73 | 0.01 | 977×528 |
| Ukiyo waves | 1.59 / 1.55 | 0.01 | 1042×563 |
| Rain on glass | 1.33 / 1.48 | 0.01 | 996×538 |
| Voxel isle | 1.30 / 1.26 | 0.02 | 463×250 |
| Shibori | 1.00 / 1.01 | 0.01 | 1107×598 |
| Turing coral | 0.98 / 0.90 | 0.06 | 912×493 |
| Event horizon | 0.83 / 0.84 | 0.01 | 808×436 |
| Lenia | 0.82 / 0.84 | 0.02 | 651×352 |
| Soap film | 0.72 / 0.72 | 0.03 | 658×355 |
| Suminagashi | 0.71 / 0.76 | 0.01 | 1055×570 |
| Caustics | 0.67 / 0.66 | 0.03 | 872×471 |
| Physarum | 0.53 / 0.44 | 0.03 | 912×493 |
| Chladni | 0.45 / 0.31 | 2.14 | 664×359 |
| Sea sparkle | 0.40 / 0.34 | 0.04 | 920×497 |
| Glyph weather | 0.30 / 0.30 | 0.02 | 756×408 |
| Dither dusk | 0.14 / 0.11 | 0.01 | 370×200 |
| Fireflies | Canvas 2D | 1.54 | 1226×662 |
| Koi pond | Canvas 2D | 0.33 | 1073×580 |
| Classics (four) | 0.04 to 0.68 | 0.03 or less | 782×422 |

With a scripted reply streaming in the dashboard, no long main-thread task (over 50 ms) was
recorded with Kintsugi, Phosphor, Physarum, Koi pond or Turing coral running, the same as with
no wallpaper.

**Limits of these numbers:** one machine, one window size, one browser engine. The timer does
not see Canvas 2D drawing, so the two Canvas scenes show main-thread time only, and Canvas work
that the browser defers is not counted. GPU memory is not measured; by size, a scene holds
its canvas (about 2 to 3 MB at these sizes) plus, for simulations, two state textures of at
most a few megabytes. Frame pacing in the dashboard could not be measured reliably in the
automated browser used, so there is no frames-per-second figure here.

### Picker stills

The picker's stills are drawn ahead of time by `scripts/build-wallpaper-stills.sh` (macOS: it draws
each scene in WebKit, the app's engine, in a window that is never shown) into
`wallpaper-stills.js`, about 430 KB of small JPEGs. Drawing all 24 in the page took about 0.75 s of
main-thread time in Safari's engine, which made the Appearance menu stutter when it opened, and
drawn in slices left the tiles filling in for seconds. The same script draws each appearance
preset's wallpaper, larger and in the colours of the preset's theme (read from
`crates/recode-core/src/theme.rs` by `scripts/theme-colors.cjs`), about 350 KB more. Run it after
adding or changing a scene or a preset; a test fails while a scene or preset has no still, or a
preset's still was drawn from colours that have since changed.

**Limits:** the stills use the dashboard's default colours, so a scene that takes its colours from
the theme shows them in the picker, not the current theme's. The picker no longer finds out
whether this browser can run a scene before it is picked; a scene that cannot run says so when
chosen.

### How scenes are built

Scene sources are in `crates/recode-server/ui/src/wallpapers/`, one file each, on a small
runtime (`_runtime.js`) that offers a fragment shader, a feedback simulation or Canvas 2D, and
one player that sizes, caps, pauses and disposes every scene the same way. Resolution drops
when frames arrive late and recovers when they do not. `scripts/build-wallpapers.sh` joins the
sources into `wallpaper-scenes.js`, which is committed; the fast checks fail if it is stale.
To write one, see [`tools/wallpaper-gallery/AUTHORING.md`](../tools/wallpaper-gallery/AUTHORING.md)
and use the gallery beside it.

## The wallpaper as status

With **React to what the agent is doing** on, the wallpaper is ambient status:

| Dashboard state | What the wallpaper does |
| --- | --- |
| Resting | Slow and quiet. |
| Working | Built-ins speed up and brighten; a video plays up to 30% faster. |
| A turn finishes | One soft glow from the bottom edge. |
| A turn fails or needs attention | One red glow. |

## Writing an HTML wallpaper

An HTML wallpaper is a single file that draws to the whole window. It runs in a sandboxed frame:

- scripts and inline styles work; WebGL, canvas, WebAssembly and workers from `blob:` work;
- **every network request is refused**, so fonts, images and scripts must be inline or `data:`;
- it has an opaque origin: no access to the dashboard page, cookies or storage, no forms,
  popups or navigation.

To react to the agent, listen for one message:

```html
<script>
  addEventListener("message", (event) => {
    const data = event.data;
    if (!data || data.type !== "recode:state") return;
    // data.activity: 0 (resting) to 1 (working flat out)
    // data.status:   "rest" | "busy" | "alert"   (sent when the status changes)
    // data.event:    "ready" | "done" | "alert"  (sent once, when it happens)
    // data.colors:   { bg, a, b } as [r, g, b] in 0..1, from the active theme
  });
</script>
```

The message is sent on load, on every status change, and when the theme changes. Treat missing
fields as "no change".

## Limits

- A wallpaper uses GPU, CPU and battery while the window is visible. It is paused when the
  window is hidden and shows one still frame when the system asks for reduced motion, but the
  dashboard cannot bound the cost of a video or page you add.
- Built-ins render below full resolution and at up to 30 frames a second, and lower their
  resolution further when the machine falls behind.
- Physarum and the feedback simulations need WebGL2, and Physarum needs float render targets.
  Where those are missing the scene is marked "not supported here" in the picker.
- The scenes were looked at on five colour palettes including a light one, but only in a
  Chromium-based browser.
- A page wallpaper only reacts if it handles the message above. Videos and images react only
  through playback speed and the glow.
- Uploads are held in memory while they are saved.
- The browser-only build has the built-ins only; adding files needs the local app.
- The sandbox is enforced by the browser. Run pages from people you would run a web page from.

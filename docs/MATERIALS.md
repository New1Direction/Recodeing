# Surface materials and the Material Studio

The dashboard's surfaces (the conversation panel, composer, sidebar, top bar, your messages,
code blocks, and menus and dialogs) can each be given a material: how much of the scene shows through, how it is
diffused, what the edge looks like, and what texture the surface carries. Open the appearance
menu (the palette button in the top bar) and find **Material Studio**.

Nothing changes until you pick a material. Every surface starts on **Theme**, which leaves it
exactly as the active theme draws it.

## Materials

| Material | What it is |
| --- | --- |
| Theme | The theme's own surface. The default. |
| Invisible | No fill, border or shadow at all. Text floats on the scene. |
| Ghost | A trace of fill and a hairline edge. |
| Clear glass | Almost fully see-through, with a lit edge and a highlight. |
| Frosted glass | The scene is diffused behind a soft translucent fill. |
| Smoked glass | A dark tint that lowers the brightness of what is behind. |
| Liquid glass | Bends what is behind it, with strong highlights and rounded corners. |
| Obsidian | Matte black, nearly opaque. |
| Pearlescent | A slow, quiet shimmer over a pale tint. |
| Dithered glass | A pixel texture over light blur, square corners. |
| Deep blur | Strong diffusion: the calmest thing to read on. |
| Acrylic | Fine grain and a glow from within. |
| Holographic | Thin spectral lines and a drifting shimmer. |
| Paper | Opaque and textured. Text turns dark on it. |
| Ambient | Takes its tint from the scene behind it. |

Moving any control turns the surface into a **Custom** material, which you can save under a name.

## Controls

The first view has presets, **Opacity**, **Blur**, **Tint**, **Tint amount**, **Corners** and
the action buttons. **More** holds the rest:

| Group | Controls |
| --- | --- |
| What shows through | Colour, brightness and contrast of the scene behind the surface |
| Edge | Border width, strength and colour; inner and outer glow |
| Depth | Shadow and its softness |
| Texture | Grain; pixel texture |
| Light | Highlight; bend the background; colour fringe; shimmer; motion |
| Reading | Protect text: when the panel is see-through, always, or never |
| Space | Reading width; standard, floating island or full width; compact spacing |
| Surfaces | Link composer, sidebar and top bar to the conversation; rich effects on or off; only for this project |

Opacity, blur, border and shadow are independent. Opacity 0 removes the fill and keeps the
blur; a border survives a transparent fill.

Every change shows in the workspace at once. **Undo** steps back through this visit's changes.
**Reset surface** returns the surface you are editing to Theme. **Restore defaults** resets every
surface and the layout and keeps your saved materials.

## Reading on a see-through surface

When the conversation surface is nearly absent, the text is protected instead of the panel
being brought back: each message gets its own soft scrim sized to its text, text gets a close
shadow, and code and tool output keep a solid ground. On a pale, solid surface such as Paper
the text and controls on that surface turn dark. Set **Protect text** to Never to turn the
first of these off.

## The sidebar and top bar as one pane

When both the sidebar and the top bar have a material, they are drawn as one L-shaped pane with
a curved inner corner, instead of two rounded panes that meet at a notch. The joined pane takes
the sidebar's material. **Join the sidebar and top bar into one pane** in Material Studio turns
this off; it is on by default and is saved with the rest of the appearance.

**Limits:** The top bar's own material is not shown while the two are joined, so a different
top bar preset has no visible effect until the sidebar is hidden. The join is off below 781 px
of width and when the sidebar is collapsed. It was looked at in Chrome and in the Mac app on one
Mac, in dark mode, with one material.

## Saving and sharing

- **Save as…** names the current material; **Duplicate** copies it; **Delete** removes one of
  yours. You can keep 32.
- **Export** writes your materials as JSON. **Import** reads that file, a single shared
  material, or a workspace theme.
- **Export theme** writes a workspace theme: the built-in wallpaper choice, every surface
  material, the layout, and the names of the colour theme and font.

Materials are saved in your Recodeing config folder (`materials.json`), with an optional copy
per project. Nothing is read from a project.

### What an imported file can do

A material is numbers within fixed ranges, colours as `#rrggbb`, and a few fixed words. An
import is rebuilt from those known fields only: anything else is dropped, numbers are clamped,
names are reduced to plain text, and a file from a newer version is refused. No part of an
import becomes CSS text, a URL or code. The format is in `ui/material-schema.js`.

## How it is built

- `material-schema.js` defines the material, the presets and validation. It is the only path
  from outside data to a material.
- `material-render.js` maps a validated material to CSS custom properties on a surface and adds
  two layers behind the surface's content. No component styles itself for a material.
- `material.css` draws those layers from the properties.
- `material-studio.js` is the panel and the saved state.

Effect Schema was not used: these files ship as plain scripts with no bundling step, and the
validator needs to run in the page and under Node for the tests.

## Cost

Measured in the app on an Apple Silicon Mac, in a visible 1803×974 window, with the Koi pond
wallpaper animating behind a finished conversation. Each material was held for four seconds,
twice, with the main thread's frame gaps recorded.

| Surface material | Frames per second | 95th-percentile gap | Worst gap | Long tasks |
| --- | --- | --- | --- | --- |
| Theme (the existing look) | 60 | 18.4 ms | 19 ms | 0 |
| Invisible | 60 | 18.4 ms | 19 ms | 0 |
| Frosted glass | 60 | 18.3 ms | 19 ms | 0 |
| Deep blur | 60 | 18.5 ms | 19 ms | 0 |
| Liquid glass (bending on) | 60 | 18.4 ms | 19 ms | 0 |
| Holographic (shimmer moving) | 60 | 18.3 ms | 19 ms | 0 |
| Acrylic (grain) | 60 | 18.3 ms | 19 ms | 0 |

No material differed measurably from the existing look on this machine.

**Limits of these numbers:** they record how regularly the page's own frames arrive. The
blurring and bending are done by the browser's compositor on the GPU, whose load is not read
here, so a machine with a weaker GPU can drop frames where this one did not. One machine, one
browser engine, one wallpaper.

## Limits

- **Bending the background** needs a browser that accepts an SVG filter in `backdrop-filter`.
  Chromium does. Safari and Firefox show the same material with plain blur.
- **Without `backdrop-filter` at all**, a material that depended on blur is given more fill.
- **Ambient** reads the colour of the built-in scenes, videos and images about once every
  1.5 seconds. It cannot read a sandboxed page wallpaper and uses the theme accent then.
- **Cost.** Blur over a moving scene is the expensive part and grows with the blurred area.
  Turn off **Rich effects** to drop texture, bending and motion.
- **Messages, code blocks, and menus and dialogs** take fill, blur, edge and corners only, not
  texture, because they are many small pieces or scroll.
- **The sidebar's material layer** is placed behind its content; if the sidebar itself has to
  scroll on a very short window, the layer scrolls with it.
- **Undo** lasts for the visit. Per-project materials need the local app.
- **A workspace theme** carries built-in scenes only, and names the colour theme rather than
  copying it. The wallpaper part applies when the page next loads.
- Tested in a Chromium-based browser at desktop and phone widths; not yet in Safari or Firefox.

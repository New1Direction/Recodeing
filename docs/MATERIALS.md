# Appearance: presets, looks, materials, buttons and hover

Open the appearance menu (the palette button in the top bar). It leads with **Presets**; every
separate control is under **Customize**, closed until you open it, in four groups that open one
at a time:

- **Wallpaper**: the live scenes and your own files ([WALLPAPERS.md](WALLPAPERS.md)).
- **Glass & buttons**: **Looks** (six complete glass looks you can try, keep, mix and save your
  own of), **Areas** (one appearance everywhere, or a different one for a single area),
  **Material**, **Shape**, **Color** and **Depth**, and **Hover**.
- **Colours & fonts**: the colour themes, the theme's own backdrop, typography and the ASCII
  banner.
- **Mods**: prompt presets and where theme files go.

Nothing changes until you choose something. A new install leaves every area, button and
hover exactly as the active theme draws it.

## Presets

A preset sets everything at once, chosen to suit each other: a colour theme, a font, a glass
look (material, buttons, hover, spacing) and a live wallpaper with its dim and blur. Twelve come
built in, from Midnight Rain (rain on a city window, smoked chrome) to 1-Bit Dusk. They differ
in how much of the wallpaper comes through, for the frame and the conversation separately:
Night Surf and Event Horizon have no panels at all, Midnight Rain, Koi Pond and Outrun show the
wallpaper through the conversation, Northern Lights is frosted throughout, and Gold Seam and
Forge put a solid conversation on a frame with no glass. Text on a see-through conversation
gets a backing of its own (**Protect text**). A card shows the preset's wallpaper drawn in the
preset's own colours under a small window in its glass, drawn as an outline where there is next
to none; the one that matches what is on screen is marked **In use**. **Undo** goes back one preset at a
time. Everything a preset sets can still be changed under **Customize**, and is saved the same
way as changing it there.

Presets live in `ui/appearance-presets.js`; their card stills are drawn ahead of time by
`scripts/build-wallpaper-stills.sh` (see [WALLPAPERS.md](WALLPAPERS.md)). Run it after changing
a preset's scene or theme, or a theme's colours; a test fails while a still is out of date.

**Limits:** presets use the built-in colour themes, looks and scenes only, and all twelve are
dark. A preset keeps whether the wallpaper reacts to the agent. **Undo** lasts for the visit and
returns everything a preset set, so a change made under Customize after the preset is undone
with it. The card's window is flat colour, without the glass's blur or texture. In demo mode the
colour theme is not saved, so after a restart a preset no longer shows as in use.

## Looks

A look sets the window material, the sidebar and toolbar button styles, the accent and text
colours, the input surface, hover for every kind of element, and spacing, all at once.

| Look | Material | Buttons | Hover | Feel |
| --- | --- | --- | --- | --- |
| Smoked Chrome | Graphite glass, silver rim; deep inputs | Recessed: set into the panel, a ring marks the choice | Edge light | Pale mint accent, comfortable |
| Frosted Aquarium | Cloudy blue glass; clear inputs | Capsule: translucent pills | Glass spotlight on toolbar and rows | Seafoam, rounded (22 px) |
| Soft Obsidian | Matte charcoal with grain; deep inputs | Soft key: raised, presses in | Soft lift; tabs sink in | Emerald |
| Opal OS | Smoky lavender pearl | Pearl: rounded, pearl edge | Glass spotlight, silver sheen on tabs | Lavender |
| Memory Card | Midnight blue frame | Icon tile: icons on small tiles, a side bar marks the choice | Edge light | Cyan markers, slow |
| Phosphor | Charcoal, near opaque | Accent line: plain rows, a line marks the choice | Quiet | Green text tint, compact, square-ish (6 px) |

Memory Card can add **Fine dithering** and Phosphor **Frame texture**; tick the box on the card
before applying.

- **Click a look's window** to try the whole look. A banner offers **Keep** or **Restore
  previous**. Restore goes back to how things were before the first look you tried, however
  many you tried after it.
- **Material** takes only that look's window material. **Buttons** takes only its sidebar and
  toolbar buttons. Use them on two different looks to mix one look's material with another's
  buttons. The cards show which look each part came from.
- **Duplicate** copies a look into your own looks. **Rename** and **Delete** work on your own.
  **Save current as a look…** captures the appearance you have now. You can keep 16.
- **Export** on a card writes that look as a small JSON file. **Import** at the bottom of the
  panel reads it back in as one of your looks.

Choosing a hover style or a material afterwards keeps everything else, and the card stops
saying "In use".

## Areas

The areas are the **Sidebar**, **Toolbar**, **Bot list**, **Conversation**, **Inspector** and
**Composer**. With **All areas** picked, the material controls change every area at once.

Pick one area and change anything: that area now has its own material (an override). A dot
marks it, and the line under the area buttons lists every override with a ✕ to return it to
All areas. **Reset all** clears every override. A look or preset can give the conversation its
own material too. Changing anything with **All areas** picked reaches every area, including one
with its own look: that area follows All areas again. To keep one area different, change it
after All areas.

**Your messages**, **Code blocks** and **Menus and dialogs** are listed after the areas. They
never follow All areas, so a see-through window never makes the text in them hard to read.
The composer follows a see-through window with a little more fill and blur than the window, for
the same reason.

Controls under a section's **For …** line apply to the area you picked. Controls under
**Everywhere** (spacing, button styles, accent, text tint, input surface, layout) are the same
in every area.

## Material, Shape, Color and Depth

| Section | Controls |
| --- | --- |
| Material | Window material (Smoked glass, Frosted glass, Soft obsidian, Dark chrome, Pearl, Solid) and **More materials**; surface opacity, background blur, fine grain, pixel texture; **Light effects** (bending, colour fringe, shimmer, motion); rich effects; protect text |
| Shape | Corner radius, border width; spacing (comfortable or compact); sidebar and toolbar button styles; layout and reading width; joining the sidebar and toolbar |
| Color | Surface tint and its amount, border colour and brightness, saturation, brightness, contrast of the scene behind; accent; text tint; input surface (theme, deep, clear) |
| Depth | Shadow depth and softness, inner edge, top highlight, inner and outer glow |

**More materials** holds the rest: Invisible, Ghost, Clear glass, Liquid glass, Dithered glass,
Deep blur, Acrylic, Holographic, Paper, Ambient, and any you saved. Moving a control turns the
area's material into **Custom**, which **Save material…** names. You can keep 32.

Opacity, blur, border and shadow are independent. Opacity 0 removes the fill and keeps the
blur; a border survives a transparent fill.

Every change shows in the workspace at once. **Undo** steps back through this visit's changes.
**Cancel changes** goes back to how everything looked when you opened the menu. **Restore
defaults** returns every area, button style, colour and hover to the theme and keeps your saved
materials and looks.

## Hover

Pick a kind of element, then an effect. Each effect is a sample button: point at it to see the
effect, click it to use it. For **Window frames** the samples are small frames.

| Kind | What it covers |
| --- | --- |
| Sidebar | The sidebar's items, New conversation, the command button, past conversations |
| Toolbar | Buttons in the top bar and the bots view's header |
| Tabs | Pills, sub-tabs and editor tabs |
| Cards and rows | List rows, cards, menu items, file rows |
| Window frames | The conversation, composer, sidebar, toolbar, bot list and inspector frames |

| Effect | What it does |
| --- | --- |
| Quiet | Brighter surface and edge. No movement. |
| Edge light | A faint light along the edge. |
| Glass spotlight | A soft reflection follows the pointer. |
| Soft lift | The surface rises about a pixel, with a small shadow. |
| Inset | Sinks in, with a brighter inner rim. |
| Silver sheen | One reflection passes across, then settles. |
| Off | Plain changes, no decoration or animation. |

**Intensity** and **Speed** apply to every kind. **Low effects** turns the moving effects into
Quiet and window frame effects off. **Use the theme's hover** returns every control to the
theme's own hover.

The rules every effect keeps:

- Each element has one effect. The effect is drawn on a layer behind the content: text does not
  move, and no element changes size or position, so nothing around it reflows.
- Hover, selected, pressed, focused and disabled look different from each other. The current
  sidebar item keeps its mark while you point at others. Pressed looks pressed in. Keyboard
  focus is a steady 2 px outline in the accent colour. Disabled controls get no effect.
- Window frame effects are drawn on separate edge layers around the frame, never on its content.
- When your system asks for reduced motion, Glass spotlight, Soft lift and Silver sheen show as
  Quiet, and nothing animates.
- With the pointer still, nothing runs. The spotlight follows the pointer only while hover
  styles are on, and only on elements that use it.

## Reading on a see-through surface

When the conversation surface is nearly absent, the text is protected instead of the panel
being brought back: each message gets its own soft scrim sized to its text, text gets a close
shadow, and code and tool output keep a solid ground. On a pale, solid surface such as Paper
the text and controls on that surface turn dark. Set **Protect text** to Never to turn the
first of these off.

Controls on a material (buttons, tabs, pills, inputs, the search box and the inspector's small
cards) drop the theme's solid fill for a light veil of the surface, so they do not show as dark
blocks on clear glass. Accent buttons keep their colour. With the **deep** input style, inputs
in the sidebar, top bar, inspector and Bots columns are a dark well the glass still shows
through; the main composer keeps its near-solid well.

## The sidebar and top bar as one pane

When both the sidebar and the top bar have a material, they are drawn as one L-shaped pane with
a curved inner corner, instead of two rounded panes that meet at a notch. The joined pane takes
the sidebar's material. **Join the sidebar and toolbar into one pane** under Shape turns this
off; it is on by default and is saved with the rest of the appearance.

**Limits:** The toolbar's own material is not shown while the two are joined, so a different
toolbar material has no visible effect until the sidebar is hidden. The join is off below
781 px of width and when the sidebar is collapsed. A window-frame hover effect lights neither of the two while
they are joined, since their own edges are inside the pane.

## Snow

**Appearance › Material › Snow** lets flakes fall above the message box and settle in a pile on
its top edge. The pile's height is how full the conversation's context is, from the same reading
as the context meter: empty at 0 %, about 18 pixels at 100 %. When the context goes down by two
points or more, after a handoff to a fresh thread say, the pile bursts and settles at the new
level. Point at the message box to see the reading (`context 42%`) and a **hide snow** link,
which turns the switch off. Snow is off until you turn it on.

**Limits:** the pile is only as current as the last reading, which arrives after each reply. When
the context size is not known, no pile is drawn, rather than an empty one. With reduced motion
the flakes and the burst stop; the pile still shows the level. Verified with the snow tests and
in WebKit at 65 % and after a drop to 8 %.

## Pick and Set

Pick and Set shows exactly what styles a part of the page and lets you set those values yourself.

1. **⌥-click** anything on the page, or run **Pick an Element to Style** from the command
   palette and click it.
2. The panel names the element (`span#live-ui-pill.session-state.live-ui-pill`) and lists every
   rule that styles it, each with its file and line (`dashboard.css:10556 .live-ui-pill`) and
   how many elements it styles. **↑ Parent** picks the element around it.
3. Each property gets a field: a colour picker for colours, a slider for opacity, and a text
   field for any CSS value. ↑ and ↓ change the number at the cursor by 1 (⇧ by 10, ⌥ by 0.1),
   keeping its unit. A field the rule does not set shows the current value in grey, with the
   rule it comes from. A value another rule overrides, or one set on the element by script, is
   marked, so a change that will not show is never a surprise.
4. Changes show at once, on the rule itself, so what you see is what saving does.
   - **With live UI on**, **Save to dashboard.css:10556** writes the change into that rule in
     the source file. **Undo save** puts it back.
   - **Otherwise**, **Save as my style** keeps it with your appearance settings, and it is
     applied to that rule every time the page loads. **Your saved styles** lists them, each
     with **Remove**.
5. **Ask about this…** puts the rule's file and line, its declarations and your unsaved edits in
   the message box, ending in "What I want:", for a change that is more than values.

**Limits:** fifteen properties have fields: colour, background and border colour, font size,
weight, line height and letter spacing, padding, margin, gap, border width and radius, width,
height and opacity. Only rules in the page's own stylesheets can be picked. A value is one plain
CSS value of at most 120 characters, with no URL, quote, brace, semicolon or comment, and every
bracket it opens it closes, so a value cannot add a declaration, break the rest of the file or
load anything. Saving to a source file needs the file to still say what the page read: if the
rule moved or the value changed since, nothing is written and the panel asks you to reload. The
server checks all of this again before it writes, refuses a read-only file, and replaces the
file in one step; a write by another program in the instant between its check and the replace
is not detected. A saved style
names its rule by file, selector and position; if an update changes that rule, the style is
listed as "rule not in this version" and not applied. Rules inside container queries are listed
and marked, because the panel cannot tell whether they apply. Cascade layers are not ranked, and
nested CSS rules are not read. Verified with the Pick and Set tests (the reader is checked
against every rule in `dashboard.css`) and in WebKit: ⌥-click, set, save to the file, undo,
nudge, save as my style, a reload, and remove.

## Saving and sharing

- **Export** writes your whole appearance as JSON. **Import** reads that file, a shared look, a
  single shared material, or a workspace theme.
- **Export theme** writes a workspace theme: the built-in wallpaper choice, the whole
  appearance, and the names of the colour theme and font.

The appearance is saved in your Recodeing config folder (`materials.json`), with an optional
copy per project (**Only for this project**). Nothing is read from a project. A change is kept
in the browser at once and sent to the app a moment later; if the page closes or reloads first,
the browser's copy is used and sent next time.

Appearances saved before looks existed are read as they were: the conversation's material
becomes the material for All areas, and areas that were not linked to it keep their own. Two
things look different afterwards: the bot list and inspector, which had no material before,
follow All areas, and a composer that followed a see-through conversation keeps a little more
fill and blur.

Turning off **Only for this project** shows your global appearance again. Looks and materials
you saved while the project had its own are added to your global ones.

### What an imported file can do

A material is numbers within fixed ranges, colours as `#rrggbb`, and a few fixed words. A look
adds fixed words for button styles, hover effects and input surfaces, and colours as `#rrggbb`.
An import is rebuilt from those known fields only: anything else is dropped, numbers are
clamped, names are reduced to plain text, ids are checked, and a file from a newer version is
refused. An imported look cannot take a built-in look's id or carry the built-in looks'
optional extras. No part of an import becomes CSS text, a URL or code. An import never brings
saved styles from Pick and Set with it: you keep your own and the file's are ignored, because a
style from someone else could hide part of the page, such as a permission prompt.

## How it is built

- `appearance-schema.js` defines looks, button styles, hover effects and their targets, and
  validates them. `material-schema.js` defines materials, areas and the saved state (version 2),
  and reads version 1. Together they are the only path from outside data to the appearance.
- `material-render.js` maps a validated material to CSS custom properties on an area and adds
  two layers behind its content. `appearance-render.js` sets the accent, button style and hover
  properties on the page and adds window frame layers on first hover.
- `material.css`, `appearance.css` (button styles, input surfaces, spacing, the looks'
  miniatures) and `hover.css` (one hover layer per element, frame layers) draw from those
  properties. No component styles itself for a look.
- `material-studio.js` is the panel's core: the saved state, undo, cancel, import and export.
  `appearance-gallery.js`, `appearance-sections.js` and `appearance-hover-panel.js` are its
  sections; `appearance-panel.css` lays them out.

Effect Schema was not used: these files ship as plain scripts with no bundling step, and the
validators need to run in the page and under Node for the tests
(`crates/recode-server/tests/material.test.cjs` and `appearance.test.cjs`).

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
browser engine, one wallpaper. The looks and hover effects were added after this measurement
and have not been measured; hover effects animate only opacity, a transform and a background
position, and only while the pointer moves over an element.

## Limits

- **Bending the background** needs a browser that accepts an SVG filter in `backdrop-filter`.
  Chromium does. Safari and Firefox show the same material with plain blur.
- **Without `backdrop-filter` at all**, a material that depended on blur is given more fill.
- **Ambient** reads the colour of the built-in scenes, videos and images about once every
  1.5 seconds. It cannot read a sandboxed page wallpaper and uses the theme accent then.
- **Cost.** Blur over a moving scene is the expensive part and grows with the blurred area.
  Turn off **Rich effects** to drop texture, bending and motion, and use **Low effects** for
  hover.
- **Messages, code blocks, and menus and dialogs** take fill, blur, edge and corners only, not
  texture, because they are many small pieces or scroll.
- **The sidebar's material layer** is placed behind its content; if the sidebar itself has to
  scroll on a very short window, the layer scrolls with it.
- **Text tint** applies to dark themes only; on a light theme the theme's text colours stay.
- **The looks' miniatures** show material, button styles, accent and input surface; hover is
  not animated in them. The hover samples show each effect on the menu's own background.
- **Undo** lasts for the visit. **Cancel changes** returns to how things were when the menu was
  last opened, and **Restore previous** to before the first look you tried; both keep looks and
  materials you saved since. Undo, Cancel or an import ends a try. Per-project appearances need
  the local app.
- **A workspace theme** carries built-in scenes only, and names the colour theme rather than
  copying it. The wallpaper part applies when the page next loads.
- Looks, areas and hover were checked in a Chromium-based browser at 320, 375, 768, 1280 and
  1440 px wide, with reduced motion on and off and with the keyboard; not yet in the Mac app,
  Safari or Firefox.

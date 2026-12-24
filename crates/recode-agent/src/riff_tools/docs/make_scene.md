**make_scene** writes a scroll story as one HTML file (no libraries): pictures and words on a fixed stage, moved by scrolling, plus stills for reduced motion, no script and print.

```json
{"out": "site/index.html", "spec": {
  "title": "Tern lamp", "description": "A lamp that folds flat.",
  "look": {"ground": "#e9e4da", "ink": "#1c1a17", "accent": "#b4441f", "display_font": "...", "body_font": "...", "display_weight": 600},
  "bar": {"name": "Tern", "action": {"label": "Order the lamp", "href": "#order"}},
  "world": [{"src": "art/room-day.svg", "alt": "A desk by a window", "depth": "back", "poses": [{"scale": 1.05}, {}, {"scale": 1.15, "x": -4}]},
            {"src": "art/night.svg", "poses": [{"opacity": 0}, {"opacity": 0}, {}]}],
  "scenes": [
    {"id": "open", "heading": "Folds flat", "body": "...", "place": "left", "length": 1.4,
     "layers": [{"src": "art/lamp.svg", "alt": "The lamp, open", "fit": "contain", "focus": [80, 50], "focus_narrow": [50, 30], "to": {"y": -4}}],
     "facts": [{"value": "11 mm", "label": "folded"}]},
    {"id": "hinge", "heading": "One hinge", "place": "top_right", "world": false, "ground": "#1c1a17", "ink": "#ffffff", "layers": [{"src": "art/hinge.svg", "alt": "The hinge"}]},
    {"id": "night", "heading": "Warm at night", "place": "bottom_left", "ground": "#14110d", "ink": "#ffffff"}],
  "sections": [{"id": "order", "heading": "Price and sizes", "body": "...", "facts": [], "actions": []}], "footer": "..."}}
```

- `world`: up to 8 pictures behind all scenes. `poses`: one for each scene, or two for the start and end of the story. A scene with `"world": false` covers it.
- `layers`: up to 4 for one scene, moving `from` one pose `to` another. `depth`: `back`, `middle`, `front`. A pose has `x`, `y` (percent of the screen), `scale`, `rotate`, `opacity`. Picture paths are relative to the page.
- `place`: `left`, `right`, `center`, `bottom`, `top_left`, `top_right`, `bottom_left`, `bottom_right`. `shade` (0 to 1) puts a soft ground behind the text. `pointer: true` lets layers follow the mouse a little.
- Scenes on the world fade into each other; a scene in another place wipes in. `enter` (`fade`, `wipe`) overrides that.
- At most 9 scenes. Change single values with `set`: `{"out": "...", "set": {"/scenes/0/shade": 0.6}}`. It writes over edits made by hand.
- Then `check_page` with `"stops": "auto"`.

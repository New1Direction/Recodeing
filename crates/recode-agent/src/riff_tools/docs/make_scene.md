**make_scene** writes a scroll story as one HTML file (no libraries): sticky scenes with layered pictures, plus stills for reduced motion, no script and print.

```json
{"out": "site/index.html", "spec": {
  "title": "Tern lamp", "description": "A lamp that folds flat.",
  "look": {"ground": "#10151c", "ink": "#f3f1ea", "accent": "#e6a23c", "display_font": "...", "body_font": "...", "display_weight": 600},
  "scenes": [{"id": "open", "heading": "Folds flat", "body": "One or two sentences.", "place": "left", "length": 1.4,
    "layers": [{"src": "art/room.svg", "depth": "back", "from": {"scale": 1.06}, "to": {"scale": 1}},
               {"src": "art/lamp.svg", "alt": "The lamp, open", "depth": "middle", "fit": "contain", "focus": [70, 50], "focus_narrow": [50, 30], "from": {"y": 4}, "to": {"y": 0}}],
    "facts": [{"value": "11 mm", "label": "folded"}], "actions": [{"label": "Order the lamp", "href": "#order"}]}],
  "sections": [{"id": "order", "heading": "Price and sizes", "body": "...", "facts": [], "actions": []}], "footer": "..."}}
```

- Picture paths are relative to the page. `depth`: `back`, `middle`, `front`. A pose has `x`, `y` (percent of the screen), `scale`, `rotate`, `opacity`.
- `place`: `left`, `center`, `right`, `bottom`. A scene may set `ground`, `ink` and `shade` (0 to 1, a soft ground behind the text). `pointer: true` lets layers follow the mouse a little.
- At most 9 scenes. Change single values with `set`: `{"out": "...", "set": {"/scenes/0/shade": 0.6}}`. If you edit the HTML yourself, stop using this tool on that file: it would write over your edits.
- Then `check_page` with `"stops": "auto"`.

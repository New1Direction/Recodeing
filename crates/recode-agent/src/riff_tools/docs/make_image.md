**make_image** makes one picture: with Gemini when a key is set, otherwise a drawn SVG plate. The result says which, and the real file name (the ending follows the format).

```json
{"out": "site/art/room", "prompt": "Empty plaster wall in warm evening light from the left, soft shadow, no objects, no text",
 "ratio": "16:9", "size": "2K", "background": "opaque", "references": ["site/art/lamp.png"],
 "plate": {"kind": "ridges", "palette": ["#10151c", "#31404f", "#e6a23c"], "seed": 3}}
```

- `ratio`: `1:1`, `16:9`, `9:16`, `4:3`, `3:4`, `3:2`, `2:3`, `21:9` and a few more. `size`: `1K` (default), `2K`, `4K`. `background`: `auto`, `opaque`, `transparent`.
- `plate` says how to draw it without a key: `bloom`, `ridges`, `contours`, `facets`, `orbit`; two to five colors; the same input always gives the same picture. It does not show what the prompt describes, so draw subjects yourself as SVG.
- `provider`: `auto` (default), `gemini` or `drawn`. Gemini pictures cost money and are requested once.

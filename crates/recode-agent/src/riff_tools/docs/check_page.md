**check_page** opens a page in a browser at desktop (1440x900) and phone (390x844) size, scrolls through it, measures it and returns findings and pictures.

```json
{"page": "site/index.html"}
```

- `page`: an `.html` or `.svg` file in the project, or an `http://localhost` address.
- `views`: `["desktop"]`, `["phone"]` or both (default). `stops`: scroll positions from 0 to 1 to picture, or `"auto"` for a scroll story; without it you get the top, plus the whole page scaled down when it is longer. `pictures: false` returns findings only.
- It reports errors (script errors, broken pictures, low contrast, missing names, sideways scroll), warnings (small text, long lines, small targets, no focus style) and matters of taste (stock looks). Contrast over pictures is read from the pixels. On a page with a pinned stage it also rides through the whole scroll: `half_faded`, `no_words`, `words_cut`, `words_cross`.
- It cannot judge whether the page is good, whether the copy is true, or keyboard order. Look at the pictures.

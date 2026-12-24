# Building it with make_scene

`make_scene` turns a list of scenes and picture files into the page. It guarantees exact scrolling back, reduced motion, no script, print, focus and short changes of words; do not test those again. Call it as soon as every scene has a picture, even a rough one, then improve pictures.

**World.** Two to five pictures: sky or room, middle distance, ground, and a version of one of them for another light (day and night, winter and summer), shown by `opacity`. Give one pose per scene. The camera moves 4 to 12% between scenes. A scene in another place (a close-up, an inside view) sets `"world": false` and its own `ground`.

**Words.** A heading of up to 14 characters, such as the name or "1,240 °C", is set as large as a poster: use that for the first scene and for the number that matters. Otherwise up to five words, with one or two sentences. Text stands at the `left` or `right`, and `focus` moves the subject to the other side. On phones the text sits at the bottom, so give `focus_narrow` a subject in the upper half.

**Type.** Put a font file next to the page and name it in `look.fonts`, for example a `woff2` from an npm `@fontsource` package (`npm pack`), or name one from `fc-list`. Do not leave the default.

**End.** The last scene holds up to six `facts` and the `actions`, on the world's last picture. Use `sections` only for more than that.

**Frame.** The subject takes 50 to 80% of the height. Vary the distance: wide, close, detail. Layers of a scene have a `from` and a `to`: the subject moves 0 to 5, near layers 8 to 20 the other way. `length` 1.2 to 1.6, 2 for the scene with most to see.

**Color.** Take ground, ink and accent from the product itself. A scene over a dark world needs its own light `ink`, and a dark `ground` to go with it.

{{tool:make_scene}}

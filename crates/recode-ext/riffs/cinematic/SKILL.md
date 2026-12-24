---
name: cinematic
description: Builds scroll-driven product stories where layered pictures move with the page, as one light HTML file that also works without motion, scripts or a mouse. For launch pages and product showcases, not for ordinary pages or tools.
argument-hint: "<product or story>"
license: Apache-2.0
metadata:
  recode-version: "1"
  recode-uses: "design/direction"
  recode-triggers: "!parallax; !cinematic; !scrollytelling; scroll driven; scroll story; scroll experience; scroll + animation; scroll + product; scroll + scene; scroll + layer; as you scroll; as the reader scrolls; as the visitor scrolls; layered image; layered imagery; product reveal; immersive + page; immersive + product; sticky + scene; pinned + scene"
  recode-sections: "scenes: scene; scroll; parallax; story; product; launch; pinned | images: image; imagery; picture; photo; layer; illustration; artwork; drawn"
---
# Cinematic

A scroll story is a short film the reader controls. It must be worth the scroll, exact at every point, and still a good page with motion turned off.

1. **Find the story.** Four to six scenes, each with one thought: what it is, what is different, the proof, how it feels to use, what to do next. If the product has only two things to say, build an ordinary page.
2. **Find the one thing that runs through it**: a place seen from dawn to night, an object that opens, a descent, a journey. It is the `world`: pictures that stay behind the scenes and travel with one camera. Scenes then add only what changes. A row of separate pictures is a slide show.
3. **Make the pictures** (section `images`), all of them in one step. `make_image` uses Gemini when a key is set and draws plain plates when not; draw the subject itself as an SVG file with its real shape.
4. **Assemble** with `make_scene` (section `scenes`) as soon as every scene has a picture, even a rough one. Now there is a complete page; everything after this makes it better. Do not write a scroll engine, a 3D renderer or a picture generator, and do not install one.
5. **Look at it** with `check_page` and `"stops": "auto"`, desktop and phone. At each stop: does it have one clear focus, is the text large and readable, does this scene differ from the one before? Improve the weakest picture or two, look once more, and stop. The tool already guarantees reduced motion, no script, print, links and exact scrolling back; do not test those again.

## Always

- One subject across the scenes, one light direction, one palette. The light may change with the story; the drawing style may not.
- Move the camera a little: 4 to 12% of the view for the far layer, more for the near one. Never move text as much as pictures.
- At most six large pictures on screen at any time.
- Pictures carry no text; words are real HTML. They sit on calm parts of the picture, contrast at least 4.5:1 at every stop.
- The call to act is reachable from the first screen (`bar`), not only at the end. Never take over the scroll wheel.
- After the story, plain sections for what people came to look up: price, sizes, dates.

{{tool:make_scene}}

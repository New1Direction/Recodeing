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
2. **Plan the pictures** (section `images`): for each scene, what is far, what is the subject, what is near. Pictures carry no text; words are real HTML.
3. **Make the pictures** with `make_image`. It uses Gemini when a key is set and draws SVG plates when not, and says which.
4. **Assemble** with `make_scene` (section `scenes`). It writes one HTML file in which every position is a pure function of scroll, so scrolling back is exact. Start from it even if you will add your own styling; do not write a scroll engine by hand.
5. **Look at it** with `check_page` and `"stops": "auto"`, desktop and phone. At each stop: is the text readable over the picture, is the subject where it should be, does this scene differ from the one before? Fix, look once more, and stop. The tool already guarantees reduced motion, no script, print, links and exact scrolling back; do not test those again.

## Always

- One subject across the scenes, so it reads as one film. One light direction, one palette.
- Move the camera a little: 4 to 12% of the view for the far layer, more for the near one. Never move text as much as pictures.
- At most three layers per scene and six large pictures on screen at any time.
- Text sits on calm parts of the picture, contrast at least 4.5:1 at every stop, not only at rest.
- Reduced motion, no script and print show every scene as a still, in order. The tool does this; keep it when you edit.
- The call to act is reachable early, not only at the end. Never take over the scroll wheel.
- After the story, plain sections for what people came to look up: price, sizes, dates.

{{tool:make_scene}}

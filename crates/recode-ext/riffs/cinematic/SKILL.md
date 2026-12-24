---
name: cinematic
description: Builds scroll-driven product stories where layered pictures move with the page, as one light HTML file that also works without motion, scripts or a mouse. For launch pages and product showcases, not for ordinary pages or tools.
argument-hint: "<product or story>"
license: Apache-2.0
metadata:
  recode-version: "2"
  recode-uses: "design/direction"
  recode-triggers: "!parallax; !cinematic; !scrollytelling; scroll driven; scroll story; scroll experience; scroll + animation; scroll + product; scroll + scene; scroll + layer; as you scroll; as the reader scrolls; as the visitor scrolls; layered image; layered imagery; product reveal; immersive + page; immersive + product; sticky + scene; pinned + scene"
  recode-sections: "images: photo; photograph; generate; gemini"
---
# Cinematic

A scroll story is a short film the reader controls. It must be worth the scroll, clear at every point where someone may stop, and still a good page with motion turned off.

1. **List the beats.** Every fact in the brief that is part of the story gets its own scene, in order, with the picture that shows it: the clay, the kiln, the glaze. A beat left out is noticed. Four to seven scenes, 6 to 12 screens of scrolling in all.
2. **Find the one world** they all happen in, drawn in one style with one light: a street across one day, a climb, a workshop, a machine that comes apart. Scenes change the light, the distance or the state; they are not separate pictures.
3. **Find the thread**: one thing on screen that moves with the story and belongs to it. A temperature, a height, a date, a tank that empties. When it rests, it shows exactly what the brief says.
4. **Set the type like a poster.** The name or the number is the largest thing on the first screen, 12 to 20% of the window's width, in a display face chosen for this subject. A default serif or system sans makes good pictures look like stock. Let the subject stand in front of part of the name where it stays readable.
5. **Build it** as the notes at the end say, and save a complete page early. What you need from `design` is already here: do not load the rest.
6. **Look at it**: `check_page` with `"stops": "auto"`. It rides through the whole scroll and reports words that are half faded, cut off or on top of each other, and stretches where nothing is said. Fix those, then the weakest scene, then look once more and stop.

## Always

- **Words stand still and fully clear** for at least four fifths of their scene. They change in a few percent of a screen: move them, cut, or wipe. No slow fades, never two headings at once, no stretch longer than half a screen without words.
- **Two scenes never lie half transparent on each other.** Change the light of one place, move the camera, or cut with a clean edge.
- The subject is large, half the window's height or more, never covered by something in front, and never dim against its ground. Dark scenes keep light on what matters.
- **End inside the world**: the last picture, the price, what people look up, and the button, composed as one frame. Not a table on an empty page.
- One quiet way to the action from the first screen on. Never take over the scroll wheel. No "scroll" hint.
- Text is real HTML, contrast at least 4.5:1 at every stop, 18px or more. Pictures carry no text.
- **The phone is its own composition**: subject in the upper half, words below on calm ground, nothing cut off at 390px.

{{tool:check_page}}

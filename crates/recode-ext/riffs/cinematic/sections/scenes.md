# Scenes

**Shape of the story.** Open on the subject, large and calm, with the name and one line. Then change one thing per scene: closer, inside, in use, at night, in numbers. Put the strongest picture second to last. End quiet, with the action.

**World.** Two to five pictures: sky or room, middle distance, ground, and a version of one of them for another light (day and night, winter and summer), shown by `opacity`. Give one pose per scene. The camera moves between scenes and rests while people read. A scene in another place (a close-up, an inside view) sets `"world": false` and its own `ground`; it wipes in, and the world is there again after it.

**Motion.** Layers of a scene have a `from` and a `to`. The subject moves 0 to 5; near layers move 8 to 20 the other way and may be soft. One scene with nearly no motion makes the others stronger. Rotation is under 4 degrees.

**Words.** A heading of up to five words, set large by the page, and one or two sentences. A number that matters can be the heading: "4,000 m". Change `place` between scenes so the eye travels, but keep text off the subject: use `left` or `right` with `focus` moving the subject to the other side. On phones the text sits at the bottom, so give `focus_narrow` a subject in the upper half.

**Type.** Name a `display_font` with a character that fits the subject, and check that this computer has it (`fc-list`), with a common fallback after it. The default is a plain sans.

**Frame.** Fill it. The subject takes 50 to 80% of the height. If a third of the picture is empty counter, sky or floor, come closer. Vary the distance between scenes: wide, close, detail.

**Pace.** `length` 1.2 to 1.6 for most scenes, 2 for the one with most to see. Above six scenes, people stop.

**Look.** Take ground, ink and accent from the product itself. A scene over a dark world needs its own light `ink`, and a dark `ground` to go with it.

# Pictures for layers

Plan three planes:

- **back**: the place or light, usually shared through `world`. Fills the frame, low detail where text goes, no subject.
- **middle**: the subject, alone. Transparent background, whole object in frame, same angle and light in every scene.
- **front**: something close and simple at an edge (a leaf, a rail, dust), transparent, never over the text.

Prompts for a model: subject, material, angle, lens, light direction, background, where to leave empty space, and what must not appear (text, logos, people unless asked). Write the shared part once (light, palette, lens) and repeat it word for word in every prompt. Pass the first good subject picture as a `reference` for the others so it stays the same object.

Without a key you get drawn plates. They are honest abstract pictures: use them for back and front, and draw the subject yourself as an SVG file that shows the real shape of the product. Draw with few, large shapes, two or three tones each for light and shade, gradients for air, and the same light side everywhere; `viewBox` 1600 by 900 for a place, tight around an object. A clear drawing beats an imitation photo. Never tell people a drawn plate is a photograph.

Give each middle picture real `alt` text; back and front get none.

{{tool:make_image}}

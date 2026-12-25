# Building it by hand

**One stage, one function.** A tall track with a `position: sticky` stage of `100svh`. One function `draw(p)` sets everything from the scroll position, so scrolling back shows the same picture. Small life of its own (smoke, leaves, dust) is fine, stops with `prefers-reduced-motion`, and never moves words.

**Pictures.** Choose per subject and keep one style: canvas for places, weather and many small things; inline SVG for objects with a clear shape. Draw silhouettes and light first, then two or three tones, then the few details people will look for. Spend the most on the subject. Do not install a 3D program or render frames unless the person asks for it: the page is done by hand before the first picture is rendered, and a story in one drawn style looks more made for its subject.

**Depth.** At least three planes that move at clearly different speeds: far 4 to 12% of the window over a scene, subject little, near 15% or more and at the edges only.

**Type.** Get one open display family as a file next to the page or embedded, for example from an npm `@fontsource` package (`timeout 30 npm pack @fontsource/NAME`), one or two `woff2` files, Latin only. If that does not work at once, choose from `fc-list` and go on. Never link to a font service.

**Scenes.** Keep a list of `[from, to]` for each scene and derive words and pictures from the same list, so that they cannot drift apart. Words: full opacity inside, a change of 3 to 5% of a scene at the ends, with `visibility: hidden` outside. Counters reach the brief's figure before the words about it stand still, and stay there.

**Without motion or scripts.** The words of all scenes are ordinary HTML sections in order. Only a class set by the script turns them into the stage. With `prefers-reduced-motion` or no script, each section stands under its own still picture (the canvas drawn once at that scene, or the SVG).

**Order of work.** Decide beats, world, thread and type in a few lines, then write the whole page in one go, pictures included. Look, and put every fix from that look into one edit. Two looks are usually enough. `check_page` covers contrast, overflow, phone, focus and the ride: do not write your own test or screenshot script for those.

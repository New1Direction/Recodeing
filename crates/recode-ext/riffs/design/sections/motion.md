# Motion

Motion answers one question: what changed, or where did it come from. If it answers neither, leave it out.

- Feedback 100 to 160ms, small moves 160 to 240ms, a panel or page 240 to 400ms. Ease out on the way in, ease in on the way out. Leaving is faster than arriving.
- Animate `transform` and `opacity`. Animating size or position in layout makes the page stutter.
- One entrance per view at most. Do not fade sections in on scroll: content that waits for a script is content that can fail to appear.
- State changes are readable without motion. Under `prefers-reduced-motion: reduce`, replace movement with a short fade or nothing.
- Name the properties: `transition: background-color 160ms ease-out, transform 160ms ease-out`. Never `transition: all`.
- Anything that moves for more than five seconds needs a way to pause it.

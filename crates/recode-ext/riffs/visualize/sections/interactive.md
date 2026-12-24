# Interactive figures

Make it interactive only when the reader needs to change something to understand it: a parameter, a time, a selection. Otherwise a still figure is better.

- **The model is the point.** Write the calculation as a plain function apart from the drawing. Name the equation, its units and its limits on the page. Test it against two or three values you know: a published result, a limit case, a conserved quantity. Use a method that stays stable at the largest step people can choose.
- One to four controls, each with a label, unit, current value and a range that stays meaningful. Start from a state that already shows the point. Add a reset.
- The figure answers at once (under 100ms). Use SVG up to a few hundred marks, canvas above that; scale canvas by `devicePixelRatio`.
- Say in words what the figure shows now, in an `aria-live="polite"` line. Controls work with the keyboard; use `input type="range"`.
- Motion that runs by itself has pause and starts paused under `prefers-reduced-motion`.
- One HTML file, no libraries, no network, unless the project already has them.
- Same rules for axes, units and zero as any chart. Keep axes fixed while a control moves, or the change cannot be seen.

`make_chart` with an `.html` file already gives hover values and a data table. Write your own page only for a model people can steer. Then use `check_page`.

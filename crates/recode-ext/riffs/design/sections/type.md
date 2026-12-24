# Type for reading

- Set a scale from the body size with one ratio (1.2 for tools, 1.25 to 1.333 for reading) and use at most five steps. Skip a step between headline and body so the difference is clear.
- Large type: line height 1.0 to 1.1, letter spacing -0.01 to -0.03em. Small text: slightly open spacing. Never space out lowercase.
- Use `clamp()` for headings only: `clamp(2rem, 1.2rem + 3vw, 4rem)`. Body text stays the same size.
- Fit the measure with `max-width: 65ch` on text blocks, not on the page.
- Paragraphs are separated by space or by an indent, not both. Space above a heading is about twice the space below it.
- Hanging punctuation, real quotes and `font-kerning: normal`. Use `text-wrap: pretty` for body text.
- Tables: left-align text, right-align numbers, tabular figures, a rule under the header, no zebra stripes unless rows are long.
- Pair by contrast of structure (a sturdy serif with a plain sans), never two similar faces. One family in two widths or weights is often better.
- System stacks that hold up: `Charter, "Bitstream Charter", "Sitka Text", Cambria, serif`; `Avenir, Montserrat, Corbel, "URW Gothic", source-sans-pro, sans-serif`; `ui-monospace, "Cascadia Code", "Source Code Pro", Menlo, Consolas, monospace`; `"Iowan Old Style", "Palatino Linotype", "URW Palladio L", P052, serif`.

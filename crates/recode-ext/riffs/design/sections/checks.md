# Checks beyond the tool

`check_page` measures contrast, sizes, overflow, names, headings and focus styles. These need a person's judgment, so do them yourself:

- **Keyboard**: tab order follows reading order; a menu or dialog opens, traps focus, closes with Escape and returns focus; nothing is reachable only by hover.
- **Names**: an icon button's name says what it does ("Close invoice"), not what it shows ("X"). Links make sense out of context.
- **Forms**: the label stays visible while typing, the error says how to fix it, sits by the field and is tied to it with `aria-describedby`; `autocomplete` and `inputmode` are set.
- **State**: use `aria-expanded`, `aria-current` and `aria-pressed` where they are true, and native elements before ARIA. Announce results that appear without a page load with `role="status"`.
- **Content**: try an empty list, one item, two hundred items, a 60-character name, a number with six digits.
- **Zoom**: at 200% nothing is cut off and nothing overlaps.

When reviewing someone's page, report what blocks people first, with the element, the reason and the fix. Do not list matters of taste as defects.

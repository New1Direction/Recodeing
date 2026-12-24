---
name: design
description: Designs and builds web interfaces that look made for their subject. Covers art direction, typography, color, layout, motion, accessibility, and checking the rendered page on desktop and phone. For pages, dashboards, components and restyling, not for backend work.
argument-hint: "<what to design>"
license: Apache-2.0
metadata:
  recode-version: "1"
  recode-triggers: "landing page; home page; homepage; web page; website; !redesign; !restyle; visual design; art direction; typography; user interface; ui design; !frontend; front end; product page; pricing page; settings page; sign up form; signup form; checkout page; dashboard + design; dashboard + page; dashboard + html; dashboard + build; page + html; responsive; accessible + page; accessible + form; look better; css; empty state; style guide; design system; portfolio; -css parser; -css selector bug"
  recode-sections: "type: typography; font; editorial; article; reading; blog; docs; type | motion: motion; animation; animate; transition; hover; interactive | checks: accessible; accessibility; wcag; contrast; responsive; mobile; keyboard; audit; review; fix"
---
# Design

Make something a good designer would sign, then prove it works by looking at it rendered.

1. **Read the subject first.** Who uses this, where, and to do what? Use real content from the request and the project. Never invent testimonials, customer logos, awards or statistics; if a number is needed and not given, design without it.
2. **Keep what exists.** If the project has a design system, tokens, fonts or components, use them. A new direction is for new work.
3. **Choose a direction** you can say in one sentence that would not fit another subject. Take color, type and layout from the subject's own world: its materials, tools, documents, places. See the rules below.
4. **Build it** semantic HTML first, with every state people will meet: hover, focus, disabled, loading, empty, error, long text.
5. **Look at it.** Call `check_page` on the finished file. It shows desktop and phone, and measures contrast, sizes, names, focus and overflow. In one edit, fix every error and warning and what looks wrong to you, then check once more. A third round is for a page that still has a real fault. This replaces `verify_ui`; use that only to click through a flow or to see a state behind a click.

## Direction

- One idea carries the page. One accent color, used for the thing to act on. Everything else is quiet.
- Avoid the looks that come out by default: cream background with terracotta and a serif; near-black with neon gradients; purple to blue gradient; rows of three identical icon cards; everything in rounded boxes with soft shadows.
- Tools, dashboards, documentation and news start with their content, not a hero. A marketing page may have a hero if it shows the product or the subject itself.
- No decoration pretending to be information: no small label above every heading, no `01 / 02 / 03` unless order matters, no pills, fake status dots, version tags or "scroll" hints.
- Group with space and alignment before lines, lines before boxes. Never put a card in a card.
- Say a thing once. A headline that repeats the first row of the table under it makes the page longer, not stronger.
- Vary the rhythm of sections. If every section has the same shape, the page has no argument.

## Type and color

- At most two families. System fonts are fine when chosen on purpose; self-host any other (no request to a font service unless the project already does).
- Body 16 to 18px, line height 1.5 to 1.7, lines of 45 to 75 characters. Nothing under 13px. At most three sizes below headings. Headings: tight line height (1.0 to 1.2), `text-wrap: balance`, sentence case.
- `font-variant-numeric: tabular-nums` where numbers line up.
- Text contrast at least 4.5:1, large text and control edges 3:1. Never color alone for meaning.

## Always

- `lang`, `title`, a viewport tag that allows zoom, landmarks, one `h1`, headings in order, labels on inputs, alt text (empty for decoration).
- A visible `:focus-visible` style. Touch targets at least 44px on phones. Real buttons and links.
- Works at 390px wide with no sideways scroll, and with long names and large numbers.
- Transitions name their properties and take 140 to 240ms. Honor `prefers-reduced-motion`.
- Copy: specific, short, sentence case, no em dashes, no filler. Buttons say what happens.

Sections to load when needed: `direction` (new brand or marketing work), `type` (reading, editorial, docs), `motion`, `checks` (accessibility work, reviews).

{{tool:check_page}}

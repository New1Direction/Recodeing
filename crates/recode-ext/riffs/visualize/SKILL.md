---
name: visualize
description: Draws accurate charts, technical diagrams and interactive scientific figures from data or code. Every mark is computed from the numbers and read back to check it. For benchmark charts, architecture and sequence diagrams, and explorable models, not for page layout.
argument-hint: "<what to show>"
license: Apache-2.0
metadata:
  recode-version: "2"
  recode-triggers: "bar chart; line chart; scatter plot; scatter; histogram; heatmap; heat map; dot plot; box plot; !visualize; !visualization; !visualisation; !infographic; make + chart; draw + chart; chart + data; chart + csv; chart + benchmark; chart + result; plot + data; plot + csv; plot the; graph + data; architecture diagram; sequence diagram; flow diagram; flowchart; system diagram; draw + diagram; diagram + how; diagram + show; diagram of; data flow; interactive + simulation; interactive + plot; interactive + chart; interactive + figure; explorable; error bar; confidence interval + show; -chart book; -helm chart"
  recode-sections: "charts: chart; plot; graph; histogram; heatmap; heat map; scatter; benchmark; trend; csv; figure; error bar | diagrams: diagram; flowchart; architecture; sequence; pipeline; data flow; topology; state machine | interactive: interactive; simulation; slider; explorable; explore; animate; explain"
---
# Visualize

A figure makes one point and gets every value right. Let the program place the marks; you choose what to show and say what it means.

1. **Say the point** in one sentence. It becomes the title: "Batching cuts p99 latency by 38% above 64 clients", not "Latency results". No clear point yet? Look at the data first.
2. **Check the data** before drawing: units, missing values, duplicates, outliers, how many runs, what the spread means. Compute any derived number with a command, not in your head.
3. **Pick the form** by the question: compare amounts, show change, show spread, show a relation, show structure. Then load the matching section.
4. **Draw with the tool.** `make_chart` and `make_diagram` compute positions from your values, read the marks back and report any difference. Do not hand-write chart SVG when a chart kind fits.
5. **Look at it** with `check_page`, at the size it will be used. Fix overlap, cut labels and anything a reader would misread. Then ask what the reader wants next, such as the amounts behind the percentages, and whether it is there.

## Always

- Take out before you add: no 3D, no gradients, no background, no box around the plot, few grid lines. Label lines and bars directly instead of a legend when there is room.
- Bars start at zero. A line may not, if the axis says so. A log axis is labelled as one. Never two y axes.
- One accent for the thing the title talks about, greys for the rest. Gains and losses get two colors and a sign. Readable without color.
- Labels are words for the reader ("Marked lost"), not names from a file (`mark_lost`), unless the reader works with the code.
- Show uncertainty when you have it, say what it is (standard deviation, 95% interval, min to max) and how many runs. If you do not have it, say it was one run.
- State source, date and any data left out, under the figure.
- Never draw a value you do not have. A missing value is a gap, not a zero.

Sections to load when needed: `charts`, `diagrams`, `interactive`.

# Diagrams

A diagram is a claim about how something works. Check it like one.

- Read the code or document first. Every box is something that exists and every arrow something that happens; put where you saw it in `ref` (`src/queue.rs:88`). The tool lists those without one.
- One level of detail per figure. Past about 12 boxes, split it: an overview, then one figure per part.
- Arrows point the way the data or the call goes. Label them with what moves ("job id"), not with "uses" or "connects to". Dashed means asynchronous or a reply; say which in `legend`.
- Names: the ones in the code when the reader will look for them there, otherwise plain words ("At locker"), with the code's name in `detail` or `ref`. One way of writing for all.
- The usual way through is the longest chain and is drawn straight; list its links first.
- When the order matters, number it: `step` on each link of a flow. A `sequence` numbers itself.
- Order over time with several parties is a `sequence`. Include what a party does by itself when the outcome depends on it. Structure or flow is a `flow`: `right` for pipelines, `down` for decisions and layers.
- Group boxes only where there is a real boundary: a process, a machine, a trust zone.

The tool lays the boxes out and reports crossings. If there are more than two or three, turn the direction, group differently or split the figure.

{{tool:make_diagram}}

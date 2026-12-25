//! Diagrams from a list of parts and links: flows and architectures, and sequences.
//!
//! The caller says what exists and what connects; the layout is computed. Boxes never overlap,
//! links go around boxes they do not touch, and every link label has room reserved for it, all by
//! construction: labels and long links take part in the layout as if they were boxes.
//!
//! # Limits
//!
//! At most 60 boxes and 120 links. Crossings are reduced, not always to the fewest possible; the
//! count is reported. A group whose frame would cover a box outside it is drawn as a tag on its
//! members instead, and a warning says so. Text widths are estimated (see [`crate::svg`]).

mod layout;
mod parts;
mod positions;
mod sequence;

use crate::chart::ThemeName;
use crate::svg::{Canvas, FONT, TextStyle, escape, num, wrap};
use parts::{Legend, draw_node, measure, tip};
use recode_core::Coded;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

pub const MAX_NODES: usize = 60;
pub const MAX_EDGES: usize = 120;
const LABEL_SIZE: f64 = 15.0;
const DETAIL_SIZE: f64 = 13.0;
const TITLE_SIZE: f64 = 20.0;
const NOTE_SIZE: f64 = 13.0;
/// A wider drawing is unreadable where most people meet it, in a page column.
const WIDEST: f64 = 1400.0;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the diagram is not valid: {0}")]
pub struct DiagramError(pub String);

impl Coded for DiagramError {
    fn code(&self) -> &'static str {
        "diagram_spec"
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagramKind {
    /// Boxes and arrows, laid out in layers.
    #[default]
    Flow,
    /// Messages between participants, in order from top to bottom.
    Sequence,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    #[default]
    Right,
    Down,
}

/// What a box is. Each kind has its own outline and colour, and a key names those in use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    #[default]
    Process,
    /// A database or file.
    Store,
    /// A queue, topic or stream.
    Queue,
    /// Something outside the system.
    External,
    Decision,
    /// Where a flow starts or ends.
    Terminal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LineStyle {
    #[default]
    Solid,
    /// Replies, optional or asynchronous links.
    Dashed,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    pub label: String,
    /// A second, smaller line.
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub shape: Shape,
    /// The `id` of a group.
    #[serde(default)]
    pub group: String,
    /// Where in the project this is, as `path` or `path:line`. Checked by the caller.
    #[serde(default, rename = "ref")]
    pub source_ref: String,
    #[serde(default)]
    pub emphasis: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub style: LineStyle,
    /// When in the story this happens. Links that happen side by side share a number.
    #[serde(default)]
    pub step: Option<u32>,
    /// In a sequence, the `id` of the group whose band this message is in.
    #[serde(default)]
    pub group: String,
    #[serde(default, rename = "ref")]
    pub source_ref: String,
}

/// A frame around boxes, or in a sequence a band behind messages that follow each other.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiagramSpec {
    #[serde(default)]
    pub kind: DiagramKind,
    pub title: String,
    #[serde(default)]
    pub direction: Direction,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    #[serde(default)]
    pub groups: Vec<Group>,
    #[serde(default)]
    pub note: String,
    /// Words for the key, by shape or by `solid` and `dashed`.
    #[serde(default)]
    pub legend: BTreeMap<String, String>,
    #[serde(default)]
    pub theme: ThemeName,
}

impl DiagramSpec {
    /// The label of a link as it is drawn: with its number, if it has one. The messages of a
    /// sequence are numbered in order unless their labels already are.
    fn label(&self, at: usize) -> String {
        let edge = &self.edges[at];
        let digits = |edge: &Edge| {
            edge.label
                .trim()
                .starts_with(|ch: char| ch.is_ascii_digit())
        };
        let counted = self.kind == DiagramKind::Sequence
            && self.edges.len() > 2
            && !self.edges.iter().any(digits);
        match edge.step.or(counted.then_some(at as u32 + 1)) {
            Some(step) => format!("{step}. {}", edge.label.trim()).trim_end().into(),
            None => edge.label.trim().into(),
        }
    }
}

/// A drawn diagram and what the layout found.
#[derive(Clone, Debug)]
pub struct Diagram {
    pub svg: String,
    pub width: f64,
    pub height: f64,
    /// Pairs of links that cross.
    pub crossings: usize,
    pub warnings: Vec<String>,
}

/// A rectangle by its centre.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    fn overlaps(&self, other: &Rect) -> bool {
        (self.x - other.x).abs() < (self.w + other.w) / 2.0 - 0.01
            && (self.y - other.y).abs() < (self.h + other.h) / 2.0 - 0.01
    }
}

pub fn render(spec: &DiagramSpec) -> Result<Diagram, DiagramError> {
    let index = check(spec)?;
    let mut drawn = match spec.kind {
        DiagramKind::Flow => flow(spec, &index)?,
        DiagramKind::Sequence => sequence::render(spec, &index)?,
    };
    let linked = |id: &str| {
        spec.edges
            .iter()
            .any(|edge| edge.from == id || edge.to == id)
    };
    let alone: Vec<&str> = spec
        .nodes
        .iter()
        .filter(|node| !linked(&node.id))
        .map(|node| node.id.as_str())
        .collect();
    if !alone.is_empty() && spec.nodes.len() > 1 {
        drawn
            .warnings
            .push(format!("no link touches: {}", alone.join(", ")));
    }
    Ok(drawn)
}

/// The drawing in a page where pointing at or tabbing to a box brings out its links, with the
/// parts and links also written as a list.
pub fn render_html(spec: &DiagramSpec) -> Result<(String, Diagram), DiagramError> {
    let drawn = render(spec)?;
    let theme = spec.theme.theme();
    let mut list = String::new();
    for edge in &spec.edges {
        let _ = write!(
            list,
            "<li>{} to {}",
            escape(name_of(spec, &edge.from)),
            escape(name_of(spec, &edge.to))
        );
        if !edge.label.is_empty() {
            let _ = write!(list, ": {}", escape(&edge.label));
        }
        list.push_str("</li>\n");
    }
    let page = format!(
        concat!(
            "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n",
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n",
            "<title>{title}</title>\n<style>\n",
            "body{{margin:0;background:{ground};color:{ink};font:15px/1.5 {font}}}\n",
            "main{{padding:16px}}\n.plot{{overflow:auto}}\n.plot svg{{display:block;margin:0 auto;max-width:none}}\n",
            "g[data-node]{{cursor:default;outline:none}}\n",
            "g[data-node]:focus-visible .edge-of{{stroke:{accent};stroke-width:3}}\n",
            "svg.focus [data-node]:not(.near),svg.focus [data-edge]:not(.near){{opacity:.18}}\n",
            "summary{{min-height:28px;cursor:pointer}}\nsummary:focus-visible{{outline:2px solid {accent}}}\n",
            "</style>\n</head>\n<body>\n<main>\n<div class=\"plot\">\n{svg}</div>\n",
            "<details>\n<summary>Links as text</summary>\n<ul>\n{list}</ul>\n</details>\n</main>\n",
            "<script>\n{script}</script>\n</body>\n</html>\n"
        ),
        title = escape(&spec.title),
        ground = theme.ground,
        ink = theme.ink,
        accent = theme.series[0],
        font = FONT,
        svg = drawn.svg,
        list = list,
        script = include_str!("diagram/diagram.js"),
    );
    Ok((page, drawn))
}

fn check(spec: &DiagramSpec) -> Result<HashMap<&str, usize>, DiagramError> {
    let fail = |text: String| Err(DiagramError(text));
    if spec.title.trim().is_empty() {
        return fail("`title` is empty".into());
    }
    if spec.nodes.is_empty() || spec.nodes.len() > MAX_NODES || spec.edges.len() > MAX_EDGES {
        return fail(format!(
            "{} boxes and {} links; 1 to {MAX_NODES} boxes and up to {MAX_EDGES} links fit. Split it into an overview and details",
            spec.nodes.len(),
            spec.edges.len()
        ));
    }
    let mut index = HashMap::new();
    for (at, node) in spec.nodes.iter().enumerate() {
        if node.id.trim().is_empty() || node.label.trim().is_empty() {
            return fail(format!("box {} needs an `id` and a `label`", at + 1));
        }
        if index.insert(node.id.as_str(), at).is_some() {
            return fail(format!("two boxes have the id `{}`", node.id));
        }
        if !node.group.is_empty() && !spec.groups.iter().any(|group| group.id == node.group) {
            return fail(format!(
                "`{}` is in an unknown group `{}`",
                node.id, node.group
            ));
        }
    }
    if let Some(unknown) = spec
        .legend
        .keys()
        .find(|key| !parts::LEGEND_KEYS.contains(&key.as_str()))
    {
        return fail(format!(
            "`legend` has `{unknown}`; it can name {}",
            parts::LEGEND_KEYS.join(", ")
        ));
    }
    for edge in &spec.edges {
        if !edge.group.is_empty() {
            if spec.kind == DiagramKind::Flow {
                return fail("only the links of a sequence can be in a `group`".into());
            }
            if !spec.groups.iter().any(|group| group.id == edge.group) {
                return fail(format!("a message is in an unknown group `{}`", edge.group));
            }
        }
        for end in [&edge.from, &edge.to] {
            if !index.contains_key(end.as_str()) {
                return fail(format!(
                    "the link {} to {} names `{end}`, which is not a box",
                    edge.from, edge.to
                ));
            }
        }
    }
    Ok(index)
}

fn flow(spec: &DiagramSpec, index: &HashMap<&str, usize>) -> Result<Diagram, DiagramError> {
    let theme = spec.theme.theme();
    let boxes: Vec<_> = spec.nodes.iter().map(measure).collect();
    let group_of: Vec<Option<usize>> = spec
        .nodes
        .iter()
        .map(|node| spec.groups.iter().position(|group| group.id == node.group))
        .collect();
    let labels: Vec<String> = (0..spec.edges.len()).map(|at| spec.label(at)).collect();
    let links: Vec<layout::Link> = spec
        .edges
        .iter()
        .zip(&labels)
        .map(|(edge, label)| layout::Link {
            from: index[edge.from.as_str()],
            to: index[edge.to.as_str()],
            label: (!label.is_empty()).then(|| {
                let lines = wrap(label, DETAIL_SIZE, 160.0);
                let wide = lines
                    .iter()
                    .map(|line| crate::svg::text_width(line, DETAIL_SIZE))
                    .fold(0.0, f64::max);
                (wide + 12.0, lines.len() as f64 * 16.0 + 6.0)
            }),
        })
        .collect();
    let sizes: Vec<(f64, f64)> = boxes
        .iter()
        .enumerate()
        .map(|(at, one)| {
            // Links that share a side need room to be told apart.
            let count = |end: fn(&layout::Link) -> usize| {
                links.iter().filter(|link| end(link) == at).count() as f64
            };
            let side = count(|link| link.from).max(count(|link| link.to)) * 16.0 + 24.0;
            match spec.direction {
                Direction::Right => (one.w, one.h.max(side)),
                Direction::Down => (one.w.max(side), one.h),
            }
        })
        .collect();
    let placed = layout::place(&sizes, &links, &group_of, spec.direction);
    let mut warnings = Vec::new();

    // Group frames, unless one would cover a box that is not in it.
    let mut frames: Vec<(usize, Rect)> = Vec::new();
    let mut tagged: Vec<usize> = Vec::new();
    for (at, group) in spec.groups.iter().enumerate() {
        let members: Vec<&Rect> = (0..spec.nodes.len())
            .filter(|node| group_of[*node] == Some(at))
            .map(|node| &placed.nodes[node])
            .collect();
        if members.is_empty() {
            warnings.push(format!("group `{}` has no boxes", group.id));
            continue;
        }
        let edge = |pick: &dyn Fn(&Rect) -> f64, most: bool| {
            members.iter().map(|rect| pick(rect)).fold(
                if most {
                    f64::NEG_INFINITY
                } else {
                    f64::INFINITY
                },
                |a, b| {
                    if most { a.max(b) } else { a.min(b) }
                },
            )
        };
        let left = edge(&|r| r.x - r.w / 2.0, false) - 14.0;
        let right = edge(&|r| r.x + r.w / 2.0, true) + 14.0;
        let top = edge(&|r| r.y - r.h / 2.0, false) - 32.0;
        let bottom = edge(&|r| r.y + r.h / 2.0, true) + 14.0;
        let wide = (crate::svg::text_width(&group.label, NOTE_SIZE) + 28.0).max(right - left);
        let frame = Rect {
            x: left + wide / 2.0,
            y: (top + bottom) / 2.0,
            w: wide,
            h: bottom - top,
        };
        let covers = (0..spec.nodes.len())
            .any(|node| group_of[node] != Some(at) && placed.nodes[node].overlaps(&frame));
        if covers || frames.iter().any(|(_, other)| other.overlaps(&frame)) {
            warnings.push(format!(
                "the frame of group `{}` would cover other boxes, so its members carry a tag instead",
                group.id
            ));
            tagged.push(at);
        } else {
            frames.push((at, frame));
        }
    }

    // Everything drawn decides the page size, frames and tags included.
    let mut ends = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    let mut cover = |x: f64, y: f64, w: f64, h: f64| {
        ends.0 = ends.0.min(x - w / 2.0);
        ends.1 = ends.1.min(y - h / 2.0);
        ends.2 = ends.2.max(x + w / 2.0);
        ends.3 = ends.3.max(y + h / 2.0);
    };
    for rect in placed
        .nodes
        .iter()
        .chain(frames.iter().map(|(_, rect)| rect))
    {
        cover(
            rect.x,
            rect.y,
            rect.w,
            rect.h + if tagged.is_empty() { 0.0 } else { 32.0 },
        );
    }
    for path in &placed.paths {
        for (x, y) in &path.points {
            cover(*x, *y, 4.0, 4.0);
        }
        if let Some(label) = &path.label {
            cover(label.x, label.y, label.w, label.h);
        }
    }
    let margin = 28.0;
    // Bold type runs wider than the estimate, which is for text of normal weight.
    let title_w = (crate::svg::text_width(&spec.title, TITLE_SIZE) * 1.1).min(700.0);
    let mut inner = (ends.2 - ends.0).max(title_w);
    // A little more width keeps the key in one row.
    let key = Legend::one_row(spec);
    if key <= inner * 1.3 {
        inner = inner.max(key);
    }
    let width = inner + margin * 2.0;
    let title = wrap(&spec.title, TITLE_SIZE, (width - margin * 2.0) / 1.09);
    let notes = wrap(&spec.note, NOTE_SIZE, width - margin * 2.0);
    let legend = Legend::new(spec, width - margin * 2.0);
    let head = 20.0 + title.len() as f64 * 26.0 + 16.0;
    let foot = legend.height()
        + if notes.is_empty() {
            0.0
        } else {
            16.0 + notes.len() as f64 * 18.0
        };
    let height = head + (ends.3 - ends.1) + margin + foot;
    let shift = (
        margin - ends.0 + ((width - margin * 2.0) - (ends.2 - ends.0)).max(0.0) / 2.0,
        head - ends.1,
    );

    let mut canvas = Canvas::default();
    tip(&mut canvas, theme);
    let text = |size, fill, weight, anchor| TextStyle {
        size,
        fill,
        weight,
        anchor,
    };
    for (row, line) in title.iter().enumerate() {
        canvas.text(
            margin,
            40.0 + row as f64 * 26.0,
            text(TITLE_SIZE, theme.ink, 650, "start"),
            line,
        );
    }
    canvas.raw(&format!(
        r#"<g transform="translate({} {})">"#,
        num(shift.0),
        num(shift.1)
    ));
    for (at, frame) in &frames {
        canvas.raw(&format!(
            r#"<rect data-group="{at}" x="{}" y="{}" width="{}" height="{}" rx="6" fill="{}" stroke="{}"/>"#,
            num(frame.x - frame.w / 2.0), num(frame.y - frame.h / 2.0), num(frame.w), num(frame.h),
            theme.wash, theme.hairline
        ));
    }
    for (at, (path, edge)) in placed.paths.iter().zip(&spec.edges).enumerate() {
        let dash = if edge.style == LineStyle::Dashed {
            r#" stroke-dasharray="6 5""#
        } else {
            ""
        };
        canvas.raw(&format!(
            r#"<path data-edge="{at}" data-from="{}" data-to="{}" d="{}" fill="none" stroke="{}" stroke-width="1.5"{dash} marker-end="url(#tip)"/>"#,
            index[edge.from.as_str()], index[edge.to.as_str()], path.d(), theme.ink
        ));
    }
    for (at, (path, edge)) in placed.paths.iter().zip(&spec.edges).enumerate() {
        let Some(label) = &path.label else { continue };
        let lines = wrap(&labels[at], DETAIL_SIZE, 160.0);
        let on_frame = frames.iter().any(|(_, frame)| frame.overlaps(label));
        let behind = if on_frame { theme.wash } else { theme.ground };
        canvas.raw(&format!(
            r#"<g data-edge="{at}" data-from="{}" data-to="{}"><rect x="{}" y="{}" width="{}" height="{}" fill="{}"/>"#,
            index[edge.from.as_str()], index[edge.to.as_str()],
            num(label.x - label.w / 2.0), num(label.y - label.h / 2.0), num(label.w), num(label.h), behind
        ));
        for (row, line) in lines.iter().enumerate() {
            let y = label.y - label.h / 2.0 + 15.0 + row as f64 * 16.0;
            canvas.text(
                label.x,
                y,
                text(DETAIL_SIZE, theme.ink, 400, "middle"),
                line,
            );
        }
        canvas.raw("</g>");
    }
    for (at, frame) in &frames {
        // On the side where no link comes in, and with a rim for the case that both have one.
        let name = &spec.groups[*at].label;
        let wide = crate::svg::text_width(name, NOTE_SIZE) * 1.06;
        let top = frame.y - frame.h / 2.0;
        let left = frame.x - frame.w / 2.0 + 14.0;
        let right = frame.x + frame.w / 2.0 - 14.0 - wide;
        let crossed = |x: f64| {
            placed.paths.iter().flat_map(|path| &path.points).any(|p| {
                (x - 8.0..x + wide + 8.0).contains(&p.0) && (top..top + 34.0).contains(&p.1)
            })
        };
        let x = if crossed(left) && !crossed(right) {
            right
        } else {
            left
        };
        canvas.raw(&format!(
            r#"<text x="{}" y="{}" font-size="{}" fill="{}" font-weight="600" stroke="{}" stroke-width="5" stroke-linejoin="round" paint-order="stroke">{}</text>"#,
            num(x),
            num(top + 20.0),
            num(NOTE_SIZE),
            theme.muted,
            theme.wash,
            escape(name)
        ));
    }
    for (at, node) in spec.nodes.iter().enumerate() {
        let tag = group_of[at].filter(|group| tagged.contains(group));
        draw_node(
            &mut canvas,
            spec,
            at,
            node,
            &boxes[at],
            &placed.nodes[at],
            tag,
        );
    }
    canvas.raw("</g>");
    legend.draw(&mut canvas, theme, margin, height - margin - foot + 22.0);
    for (row, line) in notes.iter().enumerate() {
        let y = height - margin + 8.0 - (notes.len() - 1 - row) as f64 * 18.0;
        canvas.text(margin, y, text(NOTE_SIZE, theme.muted, 400, "start"), line);
    }
    if placed.crossings > 0 {
        warnings.push(format!("{} pairs of links cross", placed.crossings));
    }
    if width > WIDEST {
        warnings.push(format!(
            "{width:.0} wide: in a column of 1000 its labels shrink to {:.0} px. Try `direction` down, fewer boxes in a row, or shorter labels",
            LABEL_SIZE * 1000.0 / width
        ));
    }
    Ok(Diagram {
        svg: canvas.finish(width, height, theme.ground, &spec.title, &describe(spec)),
        width,
        height,
        crossings: placed.crossings,
        warnings,
    })
}

fn name_of<'a>(spec: &'a DiagramSpec, id: &'a str) -> &'a str {
    spec.nodes
        .iter()
        .find(|node| node.id == id)
        .map_or(id, |node| node.label.as_str())
}

fn describe(spec: &DiagramSpec) -> String {
    let what = match spec.kind {
        DiagramKind::Flow => "Diagram",
        DiagramKind::Sequence => "Sequence diagram",
    };
    let mut text = format!(
        "{what} of {} parts and {} links.",
        spec.nodes.len(),
        spec.edges.len()
    );
    for edge in &spec.edges {
        let _ = write!(
            text,
            " {} to {}",
            name_of(spec, &edge.from),
            name_of(spec, &edge.to)
        );
        if !edge.label.is_empty() {
            let _ = write!(text, " ({})", edge.label);
        }
        text.push('.');
    }
    text
}

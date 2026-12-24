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
mod sequence;

use crate::chart::ThemeName;
use crate::svg::{Canvas, FONT, TextStyle, escape, num, wrap};
use recode_core::Coded;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt::Write as _;

pub const MAX_NODES: usize = 60;
pub const MAX_EDGES: usize = 120;
const LABEL_SIZE: f64 = 14.0;
const DETAIL_SIZE: f64 = 12.0;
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    #[default]
    Process,
    /// A database, file or queue.
    Store,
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
    #[serde(default, rename = "ref")]
    pub source_ref: String,
}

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
    #[serde(default)]
    pub theme: ThemeName,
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
    for edge in &spec.edges {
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

/// The text lines of a box and the size they need.
struct Sized {
    label: Vec<String>,
    detail: Vec<String>,
    w: f64,
    h: f64,
}

fn measure(node: &Node) -> Sized {
    let label = wrap(&node.label, LABEL_SIZE, 180.0);
    let detail = wrap(&node.detail, DETAIL_SIZE, 190.0);
    let wide = label
        .iter()
        .map(|line| crate::svg::text_width(line, LABEL_SIZE) * 1.04)
        .chain(
            detail
                .iter()
                .map(|line| crate::svg::text_width(line, DETAIL_SIZE)),
        )
        .fold(0.0, f64::max);
    let (extra_w, extra_h) = match node.shape {
        Shape::Decision => (64.0, 24.0),
        Shape::Store => (32.0, 30.0),
        Shape::Terminal => (40.0, 20.0),
        _ => (32.0, 22.0),
    };
    Sized {
        w: (wide + extra_w).max(88.0),
        h: label.len() as f64 * 18.0 + detail.len() as f64 * 15.0 + extra_h,
        label,
        detail,
    }
}

fn flow(spec: &DiagramSpec, index: &HashMap<&str, usize>) -> Result<Diagram, DiagramError> {
    let theme = spec.theme.theme();
    let boxes: Vec<Sized> = spec.nodes.iter().map(measure).collect();
    let group_of: Vec<Option<usize>> = spec
        .nodes
        .iter()
        .map(|node| spec.groups.iter().position(|group| group.id == node.group))
        .collect();
    let links: Vec<layout::Link> = spec
        .edges
        .iter()
        .map(|edge| layout::Link {
            from: index[edge.from.as_str()],
            to: index[edge.to.as_str()],
            label: (!edge.label.trim().is_empty()).then(|| {
                let lines = wrap(&edge.label, DETAIL_SIZE, 150.0);
                let wide = lines
                    .iter()
                    .map(|line| crate::svg::text_width(line, DETAIL_SIZE))
                    .fold(0.0, f64::max);
                (wide + 12.0, lines.len() as f64 * 15.0 + 6.0)
            }),
        })
        .collect();
    let sizes: Vec<(f64, f64)> = boxes.iter().map(|one| (one.w, one.h)).collect();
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
        let wide = (crate::svg::text_width(&group.label, 12.0) + 28.0).max(right - left);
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
    let title_w = crate::svg::text_width(&spec.title, 18.0).min(640.0);
    let width = (ends.2 - ends.0).max(title_w) + margin * 2.0;
    let title = wrap(&spec.title, 18.0, width - margin * 2.0);
    let notes = wrap(&spec.note, 12.0, width - margin * 2.0);
    let head = 20.0 + title.len() as f64 * 24.0 + 16.0;
    let foot = if notes.is_empty() {
        0.0
    } else {
        16.0 + notes.len() as f64 * 16.0
    };
    let height = head + (ends.3 - ends.1) + margin + foot;
    let shift = (
        margin - ends.0 + ((width - margin * 2.0) - (ends.2 - ends.0)).max(0.0) / 2.0,
        head - ends.1,
    );

    let mut canvas = Canvas::default();
    canvas.raw(&format!(
        r#"<defs><marker id="tip" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="8" markerHeight="8" orient="auto-start-reverse"><path d="M0 0.8L9.5 5L0 9.2Z" fill="{}"/></marker></defs>"#,
        theme.muted
    ));
    let text = |size, fill, weight, anchor| TextStyle {
        size,
        fill,
        weight,
        anchor,
    };
    for (row, line) in title.iter().enumerate() {
        canvas.text(
            margin,
            38.0 + row as f64 * 24.0,
            text(18.0, theme.ink, 650, "start"),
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
        canvas.text(
            frame.x - frame.w / 2.0 + 14.0,
            frame.y - frame.h / 2.0 + 20.0,
            text(12.0, theme.muted, 600, "start"),
            &spec.groups[*at].label,
        );
    }
    for (at, (path, edge)) in placed.paths.iter().zip(&spec.edges).enumerate() {
        let dash = if edge.style == LineStyle::Dashed {
            r#" stroke-dasharray="6 5""#
        } else {
            ""
        };
        canvas.raw(&format!(
            r#"<path data-edge="{at}" data-from="{}" data-to="{}" d="{}" fill="none" stroke="{}" stroke-width="1.5"{dash} marker-end="url(#tip)"/>"#,
            index[edge.from.as_str()], index[edge.to.as_str()], path.d(), theme.muted
        ));
    }
    for (at, (path, edge)) in placed.paths.iter().zip(&spec.edges).enumerate() {
        let Some(label) = &path.label else { continue };
        let lines = wrap(&edge.label, DETAIL_SIZE, 150.0);
        let on_frame = frames.iter().any(|(_, frame)| frame.overlaps(label));
        let behind = if on_frame { theme.wash } else { theme.ground };
        canvas.raw(&format!(
            r#"<g data-edge="{at}" data-from="{}" data-to="{}"><rect x="{}" y="{}" width="{}" height="{}" fill="{}"/>"#,
            index[edge.from.as_str()], index[edge.to.as_str()],
            num(label.x - label.w / 2.0), num(label.y - label.h / 2.0), num(label.w), num(label.h), behind
        ));
        for (row, line) in lines.iter().enumerate() {
            let y = label.y - label.h / 2.0 + 14.0 + row as f64 * 15.0;
            canvas.text(
                label.x,
                y,
                text(DETAIL_SIZE, theme.muted, 400, "middle"),
                line,
            );
        }
        canvas.raw("</g>");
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
    for (row, line) in notes.iter().enumerate() {
        let y = height - margin + 8.0 - (notes.len() - 1 - row) as f64 * 16.0;
        canvas.text(margin, y, text(12.0, theme.muted, 400, "start"), line);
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

fn draw_node(
    canvas: &mut Canvas,
    spec: &DiagramSpec,
    at: usize,
    node: &Node,
    size: &Sized,
    rect: &Rect,
    tag: Option<usize>,
) {
    let theme = spec.theme.theme();
    let (x, y, w, h) = (rect.x - rect.w / 2.0, rect.y - rect.h / 2.0, rect.w, rect.h);
    let stroke = if node.emphasis {
        theme.series[0]
    } else {
        theme.ink
    };
    let line = if node.emphasis { 2.5 } else { 1.25 };
    let paint = format!(
        r#"class="edge-of" fill="{}" stroke="{stroke}" stroke-width="{line}""#,
        theme.ground
    );
    canvas.raw(&format!(
        r#"<g data-node="{at}" tabindex="0" role="img" aria-label="{}">"#,
        escape(format!("{} {}", node.label, node.detail).trim())
    ));
    let shape = match node.shape {
        Shape::Process => format!(
            r#"<rect x="{}" y="{}" width="{}" height="{}" rx="4" {paint}/>"#,
            num(x),
            num(y),
            num(w),
            num(h)
        ),
        Shape::External => format!(
            r#"<rect x="{}" y="{}" width="{}" height="{}" rx="4" stroke-dasharray="5 4" {paint}/>"#,
            num(x),
            num(y),
            num(w),
            num(h)
        ),
        Shape::Terminal => format!(
            r#"<rect x="{}" y="{}" width="{}" height="{}" rx="{}" {paint}/>"#,
            num(x),
            num(y),
            num(w),
            num(h),
            num(h / 2.0)
        ),
        Shape::Decision => format!(
            r#"<path d="M{} {}L{} {}L{} {}L{} {}L{} {}L{} {}Z" {paint}/>"#,
            num(x),
            num(rect.y),
            num(x + 22.0),
            num(y),
            num(x + w - 22.0),
            num(y),
            num(x + w),
            num(rect.y),
            num(x + w - 22.0),
            num(y + h),
            num(x + 22.0),
            num(y + h)
        ),
        Shape::Store => format!(
            r#"<path d="M{x0} {t}A{rx} 6 0 0 1 {x1} {t}V{b}A{rx} 6 0 0 1 {x0} {b}Z" {paint}/><path d="M{x0} {t}A{rx} 6 0 0 0 {x1} {t}" fill="none" stroke="{stroke}" stroke-width="{line}"/>"#,
            x0 = num(x),
            x1 = num(x + w),
            t = num(y + 6.0),
            b = num(y + h - 6.0),
            rx = num(w / 2.0)
        ),
    };
    canvas.raw(&shape);
    let tall = size.label.len() as f64 * 18.0 + size.detail.len() as f64 * 15.0;
    let drop = if node.shape == Shape::Store { 4.0 } else { 0.0 };
    let mut line_y = rect.y - tall / 2.0 + 13.5 + drop;
    let style = |size, fill, weight| TextStyle {
        size,
        fill,
        weight,
        anchor: "middle",
    };
    for line in &size.label {
        canvas.text(rect.x, line_y, style(LABEL_SIZE, theme.ink, 600), line);
        line_y += 18.0;
    }
    line_y -= 2.0;
    for line in &size.detail {
        canvas.text(rect.x, line_y, style(DETAIL_SIZE, theme.muted, 400), line);
        line_y += 15.0;
    }
    if let Some(group) = tag {
        canvas.text(
            rect.x,
            y - 5.0,
            style(11.0, theme.muted, 600),
            &spec.groups[group].label,
        );
    }
    canvas.raw("</g>");
}

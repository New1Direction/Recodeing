//! What flows and sequences share: boxes, arrow tips and the key.

use super::{
    DETAIL_SIZE, DiagramKind, DiagramSpec, LABEL_SIZE, LineStyle, NOTE_SIZE, Node, Rect, Shape,
};
use crate::color::{Rgba, Theme};
use crate::svg::{Canvas, TextStyle, escape, num, text_width, wrap};

pub(super) const LEGEND_KEYS: [&str; 8] = [
    "process", "store", "queue", "external", "decision", "terminal", "solid", "dashed",
];

/// The colour of a kind of box: its outline, and a pale fill of the same hue.
fn paint(theme: &Theme, shape: Shape) -> (&'static str, String) {
    let hue = |at: usize| (theme.series[at], tint(theme, at, 0.1));
    match shape {
        Shape::Process => hue(0),
        Shape::Store => hue(2),
        Shape::Queue => (theme.series[4], amber(theme, 0.2)),
        Shape::Decision => hue(3),
        Shape::External => (theme.muted, theme.ground.to_string()),
        Shape::Terminal => (theme.ink, theme.wash.to_string()),
    }
}

/// Amber mixed into the ground: queues, and bands behind messages.
pub(super) fn amber(theme: &Theme, share: f64) -> String {
    let ground = Rgba::parse(theme.ground).unwrap_or(Rgba::solid(255, 255, 255));
    Rgba {
        a: share,
        ..Rgba::solid(255, 196, 51)
    }
    .over(ground)
    .hex()
}

/// A series colour mixed into the ground.
fn tint(theme: &Theme, series: usize, share: f64) -> String {
    let ground = Rgba::parse(theme.ground).unwrap_or(Rgba::solid(255, 255, 255));
    let hue = Rgba::parse(theme.series[series]).unwrap_or(ground);
    Rgba { a: share, ..hue }.over(ground).hex()
}

pub(super) fn tip(canvas: &mut Canvas, theme: &Theme) {
    canvas.raw(&format!(
        r#"<defs><marker id="tip" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="8" markerHeight="8" orient="auto-start-reverse"><path d="M0 0.8L9.5 5L0 9.2Z" fill="{}"/></marker></defs>"#,
        theme.ink
    ));
}

/// The text lines of a box and the size they need.
pub(super) struct Sized {
    pub label: Vec<String>,
    pub detail: Vec<String>,
    pub w: f64,
    pub h: f64,
}

pub(super) fn measure(node: &Node) -> Sized {
    let label = wrap(&node.label, LABEL_SIZE, 190.0);
    let detail = wrap(&node.detail, DETAIL_SIZE, 200.0);
    let wide = label
        .iter()
        .map(|line| text_width(line, LABEL_SIZE) * 1.04)
        .chain(detail.iter().map(|line| text_width(line, DETAIL_SIZE)))
        .fold(0.0, f64::max);
    let (extra_w, extra_h) = match node.shape {
        Shape::Decision => (64.0, 26.0),
        Shape::Store => (34.0, 34.0),
        Shape::Queue => (52.0, 26.0),
        Shape::Terminal => (42.0, 22.0),
        _ => (34.0, 26.0),
    };
    Sized {
        w: (wide + extra_w).max(96.0),
        h: label.len() as f64 * 19.0 + detail.len() as f64 * 16.0 + extra_h,
        label,
        detail,
    }
}

/// The outline of a kind of box inside `rect`.
fn outline(shape: Shape, rect: &Rect, paint: &str, stroke: &str, line: f64) -> String {
    let (x, y, w, h) = (rect.x - rect.w / 2.0, rect.y - rect.h / 2.0, rect.w, rect.h);
    let plain = |round: f64, more: &str| {
        format!(
            r#"<rect x="{}" y="{}" width="{}" height="{}" rx="{}"{more} {paint}/>"#,
            num(x),
            num(y),
            num(w),
            num(h),
            num(round)
        )
    };
    // How deep the round ends of a cylinder are.
    let end = (h * 0.14).clamp(2.5, 6.0);
    match shape {
        Shape::Process => plain(4.0, ""),
        Shape::External => plain(4.0, r#" stroke-dasharray="5 4""#),
        Shape::Terminal => plain(h / 2.0, ""),
        Shape::Decision => {
            let side = (w * 0.2).min(22.0);
            format!(
                r#"<path d="M{} {}L{} {}L{} {}L{} {}L{} {}L{} {}Z" {paint}/>"#,
                num(x),
                num(rect.y),
                num(x + side),
                num(y),
                num(x + w - side),
                num(y),
                num(x + w),
                num(rect.y),
                num(x + w - side),
                num(y + h),
                num(x + side),
                num(y + h)
            )
        }
        Shape::Store => format!(
            r#"<path d="M{x0} {t}A{rx} {end} 0 0 1 {x1} {t}V{b}A{rx} {end} 0 0 1 {x0} {b}Z" {paint}/><path d="M{x0} {t}A{rx} {end} 0 0 0 {x1} {t}" fill="none" stroke="{stroke}" stroke-width="{line}"/>"#,
            x0 = num(x),
            x1 = num(x + w),
            t = num(y + end),
            b = num(y + h - end),
            rx = num(w / 2.0),
            end = num(end)
        ),
        // A pipe on its side: things go in at one end and come out at the other.
        Shape::Queue => {
            let end = (h * 0.16).clamp(3.0, 9.0);
            format!(
                r#"<path d="M{l} {y0}A{end} {ry} 0 0 0 {l} {y1}H{r}A{end} {ry} 0 0 0 {r} {y0}Z" {paint}/><path d="M{r} {y0}A{end} {ry} 0 0 0 {r} {y1}" fill="none" stroke="{stroke}" stroke-width="{line}"/>"#,
                l = num(x + end),
                r = num(x + w - end),
                y0 = num(y),
                y1 = num(y + h),
                ry = num(h / 2.0),
                end = num(end)
            )
        }
    }
}

pub(super) fn draw_node(
    canvas: &mut Canvas,
    spec: &DiagramSpec,
    at: usize,
    node: &Node,
    size: &Sized,
    rect: &Rect,
    tag: Option<usize>,
) {
    let theme = spec.theme.theme();
    let (stroke, fill) = paint(theme, node.shape);
    let line = if node.emphasis { 3.0 } else { 1.5 };
    canvas.raw(&format!(
        r#"<g data-node="{at}" tabindex="0" role="img" aria-label="{}">"#,
        escape(format!("{} {}", node.label, node.detail).trim())
    ));
    let look = format!(r#"class="edge-of" fill="{fill}" stroke="{stroke}" stroke-width="{line}""#);
    canvas.raw(&outline(node.shape, rect, &look, stroke, line));
    let tall = size.label.len() as f64 * 19.0 + size.detail.len() as f64 * 16.0;
    let drop = if node.shape == Shape::Store { 4.0 } else { 0.0 };
    let middle = rect.x - if node.shape == Shape::Queue { 4.0 } else { 0.0 };
    let mut line_y = rect.y - tall / 2.0 + 14.5 + drop;
    let style = |size, fill, weight| TextStyle {
        size,
        fill,
        weight,
        anchor: "middle",
    };
    for line in &size.label {
        canvas.text(middle, line_y, style(LABEL_SIZE, theme.ink, 600), line);
        line_y += 19.0;
    }
    line_y -= 2.0;
    for line in &size.detail {
        canvas.text(middle, line_y, style(DETAIL_SIZE, theme.muted, 400), line);
        line_y += 16.0;
    }
    if let Some(group) = tag {
        canvas.text(
            rect.x,
            rect.y - rect.h / 2.0 - 5.0,
            style(12.0, theme.muted, 600),
            &spec.groups[group].label,
        );
    }
    canvas.raw("</g>");
}

enum Sign {
    Box(Shape),
    Line(LineStyle),
}

/// What the kinds of boxes and lines mean. It is left out when there is only one kind of box and
/// one of line, and nobody gave words for them.
pub(super) struct Legend {
    /// The sign, its words, and where they stand: from the left, and the row.
    items: Vec<(Sign, String, f64, usize)>,
}

const SIGN: f64 = 26.0;
const ROW: f64 = 24.0;

impl Legend {
    pub(super) fn new(spec: &DiagramSpec, width: f64) -> Self {
        let sequence = spec.kind == DiagramKind::Sequence;
        let word = |key: &str, plain: Option<&str>| {
            spec.legend
                .get(key)
                .map(|text| text.trim().to_string())
                .filter(|text| !text.is_empty())
                .or(plain.map(String::from))
        };
        let mut shapes: Vec<Shape> = spec.nodes.iter().map(|node| node.shape).collect();
        shapes.sort_unstable();
        shapes.dedup();
        // The parties of a sequence stand in a row with their names on; their colours need words
        // only when the caller has some.
        let several = shapes.len() > 1 && !sequence;
        let mut found: Vec<(Sign, String)> = Vec::new();
        for shape in shapes {
            let (key, plain) = match shape {
                Shape::Process => ("process", "Process"),
                Shape::Store => ("store", "Data store"),
                Shape::Queue => ("queue", "Queue or topic"),
                Shape::External => ("external", "Outside this system"),
                Shape::Decision => ("decision", "Decision"),
                Shape::Terminal => ("terminal", "Start or end"),
            };
            if let Some(words) = word(key, several.then_some(plain)) {
                found.push((Sign::Box(shape), words));
            }
        }
        let uses = |style| spec.edges.iter().any(|edge| edge.style == style);
        let both = uses(LineStyle::Solid) && uses(LineStyle::Dashed);
        for (style, key, plain) in [
            (LineStyle::Solid, "solid", "Request"),
            (LineStyle::Dashed, "dashed", "Response"),
        ] {
            if uses(style)
                && let Some(words) = word(key, (both && sequence).then_some(plain))
            {
                found.push((Sign::Line(style), words));
            }
        }
        let (mut x, mut row) = (0.0, 0);
        let mut items = Vec::new();
        for (sign, words) in found {
            let wide = SIGN + 8.0 + text_width(&words, NOTE_SIZE) + 22.0;
            if x > 0.0 && x + wide > width + 22.0 {
                x = 0.0;
                row += 1;
            }
            items.push((sign, words, x, row));
            x += wide;
        }
        Self { items }
    }

    /// How wide the key would be in one row.
    pub(super) fn one_row(spec: &DiagramSpec) -> f64 {
        let key = Self::new(spec, f64::INFINITY);
        key.items.last().map_or(0.0, |(_, words, x, _)| {
            x + SIGN + 8.0 + text_width(words, NOTE_SIZE)
        })
    }

    pub(super) fn height(&self) -> f64 {
        self.items
            .last()
            .map_or(0.0, |last| (last.3 + 1) as f64 * ROW + 8.0)
    }

    /// `y` is the middle of the first row.
    pub(super) fn draw(&self, canvas: &mut Canvas, theme: &Theme, left: f64, y: f64) {
        for (sign, words, x, row) in &self.items {
            let (x, y) = (left + x, y + *row as f64 * ROW);
            match sign {
                Sign::Box(shape) => {
                    let (stroke, fill) = paint(theme, *shape);
                    let rect = Rect {
                        x: x + SIGN / 2.0,
                        y,
                        w: SIGN,
                        h: 16.0,
                    };
                    let look = format!(r#"fill="{fill}" stroke="{stroke}" stroke-width="1.25""#);
                    canvas.raw(&outline(*shape, &rect, &look, stroke, 1.25));
                }
                Sign::Line(style) => {
                    let dash = match style {
                        LineStyle::Dashed => r#" stroke-dasharray="6 5""#,
                        LineStyle::Solid => "",
                    };
                    canvas.raw(&format!(
                        r#"<path d="M{} {}h{}" fill="none" stroke="{}" stroke-width="1.5"{dash} marker-end="url(#tip)"/>"#,
                        num(x),
                        num(y),
                        num(SIGN + 2.0),
                        theme.ink
                    ));
                }
            }
            let style = TextStyle {
                size: NOTE_SIZE,
                fill: theme.muted,
                weight: 400,
                anchor: "start",
            };
            canvas.text(x + SIGN + 8.0, y + 4.5, style, words);
        }
    }
}
